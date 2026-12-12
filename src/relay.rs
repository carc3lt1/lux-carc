#![allow(dead_code)]

use crate::luxnet::{IdentidadLux, TAM_CLAVE_PUB, TAM_FIRMA};
use crate::lxp::{CanalLxp, ManejadorLxp};
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

pub const MAGIA_RELAY: &[u8; 8] = b"LUXRLY01";
pub const ROL_SERVIDOR: u8 = 0x01;
pub const ROL_CLIENTE: u8 = 0x02;

pub const ESTADO_REGISTRADO: u8 = 0x01;
pub const ESTADO_RECHAZADO: u8 = 0x02;
pub const ESTADO_EMPAREJADO: u8 = 0x03;
pub const ESTADO_SIN_DESTINO: u8 = 0x04;

pub const TAM_DESAFIO_RELAY: usize = 16;
pub const MAX_TUNELES_ACTIVOS: usize = 512;
const TAM_BUFFER_TUNEL_RELAY: usize = 16 * 1024;
const DEFAULT_IDLE_TIMEOUT_MS: u64 = 60_000;
const DEFAULT_WRITE_TIMEOUT_MS: u64 = 5_000;
const DOMINIO_REGISTRO_RELAY: &[u8] = b"LUXNET-RELAY-REG-V1";
const MAX_RANURAS_POR_NODO: usize = 64;
const MAX_NODOS_RELAY: usize = 1024;

#[derive(Debug, Clone)]
pub struct ConfigRelay {
    pub max_tuneles_activos: usize,
    pub idle_timeout: Duration,
    pub write_timeout: Duration,
    pub tam_buffer_bytes: usize,
    pub max_bytes_por_seg_direccion: Option<u64>,
}

impl Default for ConfigRelay {
    fn default() -> Self {
        Self {
            max_tuneles_activos: MAX_TUNELES_ACTIVOS,
            idle_timeout: Duration::from_millis(DEFAULT_IDLE_TIMEOUT_MS),
            write_timeout: Duration::from_millis(DEFAULT_WRITE_TIMEOUT_MS),
            tam_buffer_bytes: TAM_BUFFER_TUNEL_RELAY,
            max_bytes_por_seg_direccion: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResumenRelay {
    pub registros_ok: u64,
    pub rechazos_firma: u64,
    pub tuneles_emparejados: u64,
    pub tuneles_activos: u64,
    pub rechazos_limite_tuneles: u64,
    pub destinos_no_encontrados: u64,
    pub bytes_retransmitidos: u64,
    pub cierres_backpressure: u64,
    pub cierres_inactividad: u64,
}

#[derive(Default)]
struct ContadoresRelay {
    registros_ok: AtomicU64,
    rechazos_firma: AtomicU64,
    tuneles_emparejados: AtomicU64,
    tuneles_activos: AtomicU64,
    rechazos_limite_tuneles: AtomicU64,
    destinos_no_encontrados: AtomicU64,
    bytes_retransmitidos: AtomicU64,
    cierres_backpressure: AtomicU64,
    cierres_inactividad: AtomicU64,
}

impl ContadoresRelay {
    fn resumen(&self) -> ResumenRelay {
        ResumenRelay {
            registros_ok: self.registros_ok.load(Ordering::Relaxed),
            rechazos_firma: self.rechazos_firma.load(Ordering::Relaxed),
            tuneles_emparejados: self.tuneles_emparejados.load(Ordering::Relaxed),
            tuneles_activos: self.tuneles_activos.load(Ordering::Relaxed),
            rechazos_limite_tuneles: self.rechazos_limite_tuneles.load(Ordering::Relaxed),
            destinos_no_encontrados: self.destinos_no_encontrados.load(Ordering::Relaxed),
            bytes_retransmitidos: self.bytes_retransmitidos.load(Ordering::Relaxed),
            cierres_backpressure: self.cierres_backpressure.load(Ordering::Relaxed),
            cierres_inactividad: self.cierres_inactividad.load(Ordering::Relaxed),
        }
    }
}

struct GuardiaTunel {
    contadores: Arc<ContadoresRelay>,
}

impl GuardiaTunel {
    fn intentar_adquirir(contadores: &Arc<ContadoresRelay>, limite: usize) -> Option<Self> {
        let max_val = limite.max(1) as u64;
        let mut actual = contadores.tuneles_activos.load(Ordering::Acquire);
        loop {
            if actual >= max_val {
                return None;
            }
            match contadores.tuneles_activos.compare_exchange_weak(
                actual,
                actual + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Self {
                        contadores: Arc::clone(contadores),
                    });
                }
                Err(nuevo) => actual = nuevo,
            }
        }
    }
}

impl Drop for GuardiaTunel {
    fn drop(&mut self) {
        self.contadores
            .tuneles_activos
            .fetch_sub(1, Ordering::AcqRel);
    }
}

type MapaBuzones = Mutex<HashMap<[u8; TAM_CLAVE_PUB], VecDeque<TcpStream>>>;

fn carga_desafio_relay(
    clave_pub: &[u8; TAM_CLAVE_PUB],
    desafio: &[u8; TAM_DESAFIO_RELAY],
) -> Vec<u8> {
    let mut out =
        Vec::with_capacity(DOMINIO_REGISTRO_RELAY.len() + TAM_CLAVE_PUB + TAM_DESAFIO_RELAY);
    out.extend_from_slice(DOMINIO_REGISTRO_RELAY);
    out.extend_from_slice(clave_pub);
    out.extend_from_slice(desafio);
    out
}

fn conectar_tcp_timeout(direccion: &str, timeout: Duration) -> Result<TcpStream, String> {
    let addr = direccion
        .to_socket_addrs()
        .map_err(|e| {
            format!(
                "No se pudo resolver dirección de relay '{}': {}",
                direccion, e
            )
        })?
        .next()
        .ok_or_else(|| format!("Dirección de relay '{}' sin IPs resolubles", direccion))?;
    let stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("Error conectando al relay '{}': {}", direccion, e))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    Ok(stream)
}

// ==================== 1. SERVIDOR RELAY CIEGO ====================

pub struct ServidorRelay {
    direccion_local: SocketAddr,
    detener: Arc<AtomicBool>,
    contadores: Arc<ContadoresRelay>,
}

impl ServidorRelay {
    pub fn iniciar(bind_addr: &str) -> Result<Self, String> {
        Self::iniciar_con_config(bind_addr, ConfigRelay::default())
    }

    pub fn iniciar_con_config(bind_addr: &str, config: ConfigRelay) -> Result<Self, String> {
        let listener = TcpListener::bind(bind_addr)
            .map_err(|e| format!("No se pudo iniciar relay ciego en '{}': {}", bind_addr, e))?;
        let direccion_local = listener
            .local_addr()
            .map_err(|e| format!("Error obteniendo dirección local del relay: {}", e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Error configurando listener del relay no bloqueante: {}", e))?;

        let detener = Arc::new(AtomicBool::new(false));
        let detener_hilo = Arc::clone(&detener);
        let buzones: Arc<MapaBuzones> = Arc::new(Mutex::new(HashMap::new()));
        let contadores = Arc::new(ContadoresRelay::default());
        let contadores_hilo = Arc::clone(&contadores);
        let config_arc = Arc::new(config);

        thread::Builder::new()
            .name("luxnet-relay-srv".to_string())
            .spawn(move || {
                while !detener_hilo.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let buz = Arc::clone(&buzones);
                            let cnt = Arc::clone(&contadores_hilo);
                            let cfg = Arc::clone(&config_arc);
                            let _ = thread::spawn(move || {
                                atender_conexion_relay(stream, buz, cnt, cfg);
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("Error lanzando hilo principal del relay: {}", e))?;

        Ok(Self {
            direccion_local,
            detener,
            contadores,
        })
    }

    pub fn direccion_local(&self) -> SocketAddr {
        self.direccion_local
    }

    pub fn estadisticas(&self) -> ResumenRelay {
        self.contadores.resumen()
    }

    pub fn detener(&self) {
        self.detener.store(true, Ordering::Relaxed);
    }
}

impl Drop for ServidorRelay {
    fn drop(&mut self) {
        self.detener();
    }
}

fn atender_conexion_relay(
    mut stream: TcpStream,
    buzones: Arc<MapaBuzones>,
    contadores: Arc<ContadoresRelay>,
    config: Arc<ConfigRelay>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut cabecera = [0u8; 8 + 1 + TAM_CLAVE_PUB];
    if stream.read_exact(&mut cabecera).is_err() {
        return;
    }
    if &cabecera[0..8] != MAGIA_RELAY {
        return;
    }
    let rol = cabecera[8];
    let mut clave_pub = [0u8; TAM_CLAVE_PUB];
    clave_pub.copy_from_slice(&cabecera[9..41]);

    match rol {
        ROL_SERVIDOR => registrar_servidor_en_relay(stream, clave_pub, buzones, contadores),
        ROL_CLIENTE => emparejar_cliente_en_relay(stream, clave_pub, buzones, contadores, config),
        _ => {}
    }
}

fn registrar_servidor_en_relay(
    mut stream: TcpStream,
    clave_pub: [u8; TAM_CLAVE_PUB],
    buzones: Arc<MapaBuzones>,
    contadores: Arc<ContadoresRelay>,
) {
    let rng = SystemRandom::new();
    let mut desafio = [0u8; TAM_DESAFIO_RELAY];
    if rng.fill(&mut desafio).is_err() {
        return;
    }
    if stream
        .write_all(&desafio)
        .and_then(|_| stream.flush())
        .is_err()
    {
        return;
    }

    let mut firma = [0u8; TAM_FIRMA];
    if stream.read_exact(&mut firma).is_err() {
        return;
    }

    let carga = carga_desafio_relay(&clave_pub, &desafio);
    if IdentidadLux::verificar_firma(&clave_pub, &carga, &firma).is_err() {
        contadores.rechazos_firma.fetch_add(1, Ordering::Relaxed);
        let _ = stream.write_all(&[ESTADO_RECHAZADO]);
        let _ = stream.flush();
        return;
    }

    let ok_capacidad = {
        let Ok(mut mapa) = buzones.lock() else {
            return;
        };
        if !mapa.contains_key(&clave_pub) && mapa.len() >= MAX_NODOS_RELAY {
            false
        } else {
            let cola = mapa.entry(clave_pub).or_default();
            if cola.len() >= MAX_RANURAS_POR_NODO {
                false
            } else {
                if stream
                    .write_all(&[ESTADO_REGISTRADO])
                    .and_then(|_| stream.flush())
                    .is_err()
                {
                    return;
                }
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_write_timeout(None);
                cola.push_back(stream);
                true
            }
        }
    };

    if ok_capacidad {
        contadores.registros_ok.fetch_add(1, Ordering::Relaxed);
    }
}

fn emparejar_cliente_en_relay(
    mut cliente: TcpStream,
    destino: [u8; TAM_CLAVE_PUB],
    buzones: Arc<MapaBuzones>,
    contadores: Arc<ContadoresRelay>,
    config: Arc<ConfigRelay>,
) {
    let Some(guardia_tunel) =
        GuardiaTunel::intentar_adquirir(&contadores, config.max_tuneles_activos)
    else {
        contadores
            .rechazos_limite_tuneles
            .fetch_add(1, Ordering::Relaxed);
        let _ = cliente.write_all(&[ESTADO_RECHAZADO]);
        let _ = cliente.flush();
        return;
    };

    loop {
        let candidato = {
            let Ok(mut mapa) = buzones.lock() else {
                return;
            };
            let sacado = mapa.get_mut(&destino).and_then(VecDeque::pop_front);
            if mapa.get(&destino).is_some_and(VecDeque::is_empty) {
                mapa.remove(&destino);
            }
            sacado
        };

        let Some(mut servidor) = candidato else {
            contadores
                .destinos_no_encontrados
                .fetch_add(1, Ordering::Relaxed);
            let _ = cliente.write_all(&[ESTADO_SIN_DESTINO]);
            let _ = cliente.flush();
            return;
        };

        // Notificar al servidor que su ranura fue emparejada; si estaba muerta, probar la siguiente.
        if servidor
            .write_all(&[ESTADO_EMPAREJADO])
            .and_then(|_| servidor.flush())
            .is_err()
        {
            continue;
        }

        if cliente
            .write_all(&[ESTADO_EMPAREJADO])
            .and_then(|_| cliente.flush())
            .is_err()
        {
            let _ = servidor.shutdown(Shutdown::Both);
            return;
        }

        contadores
            .tuneles_emparejados
            .fetch_add(1, Ordering::Relaxed);
        puente_ciego(cliente, servidor, contadores, config, guardia_tunel);
        return;
    }
}

fn copiar_direccion_blindada(
    src: &mut TcpStream,
    dst: &mut TcpStream,
    inicio: Instant,
    ultima_actividad_ms: &AtomicU64,
    cerrar_tunel: &AtomicBool,
    contadores: &ContadoresRelay,
    config: &ConfigRelay,
) {
    let tam_buf = config.tam_buffer_bytes.clamp(1024, 64 * 1024);
    let mut buf = vec![0u8; tam_buf];
    let idle_ms = config.idle_timeout.as_millis().max(1) as u64;
    let mut ventana_inicio = Instant::now();
    let mut bytes_ventana: u64 = 0;

    while !cerrar_tunel.load(Ordering::Relaxed) {
        match src.read(&mut buf) {
            Ok(0) => {
                let _ = dst.shutdown(Shutdown::Write);
                break;
            }
            Ok(n) => {
                let ahora_ms = inicio.elapsed().as_millis() as u64;
                ultima_actividad_ms.store(ahora_ms, Ordering::Relaxed);

                if let Some(limite_bps) = config.max_bytes_por_seg_direccion {
                    if limite_bps > 0 {
                        if ventana_inicio.elapsed() >= Duration::from_secs(1) {
                            ventana_inicio = Instant::now();
                            bytes_ventana = 0;
                        }
                        bytes_ventana = bytes_ventana.saturating_add(n as u64);
                        if bytes_ventana > limite_bps {
                            let restante = Duration::from_secs(1)
                                .saturating_sub(ventana_inicio.elapsed())
                                .min(Duration::from_millis(50));
                            if !restante.is_zero() {
                                thread::sleep(restante);
                            }
                            if cerrar_tunel.load(Ordering::Relaxed) {
                                break;
                            }
                        }
                    }
                }

                let mut pos = 0;
                while pos < n {
                    if cerrar_tunel.load(Ordering::Relaxed) {
                        return;
                    }
                    match dst.write(&buf[pos..n]) {
                        Ok(0) => {
                            let _ = dst.shutdown(Shutdown::Both);
                            let _ = src.shutdown(Shutdown::Both);
                            return;
                        }
                        Ok(escrito) => {
                            pos += escrito;
                            contadores
                                .bytes_retransmitidos
                                .fetch_add(escrito as u64, Ordering::Relaxed);
                            let act_ms = inicio.elapsed().as_millis() as u64;
                            ultima_actividad_ms.store(act_ms, Ordering::Relaxed);
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) =>
                        {
                            if cerrar_tunel
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_ok()
                            {
                                contadores
                                    .cierres_backpressure
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            let _ = dst.shutdown(Shutdown::Both);
                            let _ = src.shutdown(Shutdown::Both);
                            return;
                        }
                        Err(_) => {
                            let _ = dst.shutdown(Shutdown::Both);
                            return;
                        }
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                let ahora_ms = inicio.elapsed().as_millis() as u64;
                let ult_ms = ultima_actividad_ms.load(Ordering::Relaxed);
                if ahora_ms.saturating_sub(ult_ms) >= idle_ms {
                    if cerrar_tunel
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        contadores
                            .cierres_inactividad
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = dst.shutdown(Shutdown::Both);
                    let _ = src.shutdown(Shutdown::Both);
                    break;
                }
            }
            Err(_) => {
                let _ = dst.shutdown(Shutdown::Write);
                break;
            }
        }
    }
}

fn puente_ciego(
    cliente: TcpStream,
    servidor: TcpStream,
    contadores: Arc<ContadoresRelay>,
    config: Arc<ConfigRelay>,
    guardia_tunel: GuardiaTunel,
) {
    let poll_read = config
        .idle_timeout
        .min(Duration::from_millis(100))
        .max(Duration::from_millis(5));
    let write_to = config.write_timeout.max(Duration::from_millis(10));

    let _ = cliente.set_read_timeout(Some(poll_read));
    let _ = cliente.set_write_timeout(Some(write_to));
    let _ = servidor.set_read_timeout(Some(poll_read));
    let _ = servidor.set_write_timeout(Some(write_to));

    let (Ok(mut cli_r), Ok(mut srv_w)) = (cliente.try_clone(), servidor.try_clone()) else {
        drop(guardia_tunel);
        return;
    };
    let mut srv_r = servidor;
    let mut cli_w = cliente;
    let inicio = Instant::now();
    let ultima_actividad_ms = Arc::new(AtomicU64::new(0));
    let cerrar_tunel = Arc::new(AtomicBool::new(false));

    let ult_a = Arc::clone(&ultima_actividad_ms);
    let cerrar_a = Arc::clone(&cerrar_tunel);
    let cnt_a = Arc::clone(&contadores);
    let cfg_a = Arc::clone(&config);

    let h = thread::spawn(move || {
        copiar_direccion_blindada(
            &mut cli_r, &mut srv_w, inicio, &ult_a, &cerrar_a, &cnt_a, &cfg_a,
        );
    });

    copiar_direccion_blindada(
        &mut srv_r,
        &mut cli_w,
        inicio,
        &ultima_actividad_ms,
        &cerrar_tunel,
        &contadores,
        &config,
    );
    let _ = h.join();
    drop(guardia_tunel);
}

// ==================== 2. CLIENTE Y AGENTE NAT PARA RELAY ====================

/// Solicita al relay un túnel TCP ciego hacia `destino` (clave pública Ed25519).
pub fn conectar_por_relay(
    relay_addr: &str,
    destino: &[u8; TAM_CLAVE_PUB],
    timeout: Duration,
) -> Result<TcpStream, String> {
    let mut stream = conectar_tcp_timeout(relay_addr, timeout)?;
    let mut solicitud = Vec::with_capacity(8 + 1 + TAM_CLAVE_PUB);
    solicitud.extend_from_slice(MAGIA_RELAY);
    solicitud.push(ROL_CLIENTE);
    solicitud.extend_from_slice(destino);
    stream
        .write_all(&solicitud)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Error enviando solicitud al relay '{}': {}", relay_addr, e))?;

    let mut estado = [0u8; 1];
    stream
        .read_exact(&mut estado)
        .map_err(|e| format!("Error leyendo estado del relay '{}': {}", relay_addr, e))?;

    match estado[0] {
        ESTADO_EMPAREJADO => Ok(stream),
        ESTADO_SIN_DESTINO => Err(format!(
            "Nodo destino no conectado en el relay '{}'",
            relay_addr
        )),
        ESTADO_RECHAZADO => Err(format!(
            "Relay '{}' rechazó el túnel (capacidad agotada o no autorizado)",
            relay_addr
        )),
        otro => Err(format!(
            "Respuesta inesperada del relay '{}': código {}",
            relay_addr, otro
        )),
    }
}

/// Abre una ranura saliente autenticada con Ed25519 en el relay.
pub fn abrir_ranura_servidor(
    relay_addr: &str,
    identidad: &IdentidadLux,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let mut stream = conectar_tcp_timeout(relay_addr, timeout)?;
    let mut registro = Vec::with_capacity(8 + 1 + TAM_CLAVE_PUB);
    registro.extend_from_slice(MAGIA_RELAY);
    registro.push(ROL_SERVIDOR);
    registro.extend_from_slice(identidad.clave_publica());
    stream
        .write_all(&registro)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Error registrando nodo en relay '{}': {}", relay_addr, e))?;

    let mut desafio = [0u8; TAM_DESAFIO_RELAY];
    stream
        .read_exact(&mut desafio)
        .map_err(|e| format!("Error leyendo desafío del relay '{}': {}", relay_addr, e))?;

    let carga = carga_desafio_relay(identidad.clave_publica(), &desafio);
    let firma = identidad.firmar(&carga);
    stream
        .write_all(&firma)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Error enviando firma al relay '{}': {}", relay_addr, e))?;

    let mut estado = [0u8; 1];
    stream.read_exact(&mut estado).map_err(|e| {
        format!(
            "Error leyendo confirmación del relay '{}': {}",
            relay_addr, e
        )
    })?;

    match estado[0] {
        ESTADO_REGISTRADO => Ok(stream),
        ESTADO_RECHAZADO => Err(format!(
            "Relay '{}' rechazó la autenticación del nodo",
            relay_addr
        )),
        otro => Err(format!(
            "Código de registro inesperado desde relay '{}': {}",
            relay_addr, otro
        )),
    }
}

/// Agente que mantiene ranuras salientes hacia un relay ciego para servir LXP/1 detrás de NAT.
pub struct AgenteRelay {
    detener: Arc<AtomicBool>,
}

impl AgenteRelay {
    pub fn iniciar(
        relay_addr: &str,
        identidad: Arc<IdentidadLux>,
        manejador: ManejadorLxp,
        ranuras: usize,
    ) -> Result<Self, String> {
        let total_ranuras = ranuras.clamp(1, MAX_RANURAS_POR_NODO);
        let primera = abrir_ranura_servidor(relay_addr, &identidad, Duration::from_secs(5))?;
        let detener = Arc::new(AtomicBool::new(false));

        lanzar_hilo_ranura(
            relay_addr.to_string(),
            Arc::clone(&identidad),
            Arc::clone(&manejador),
            Arc::clone(&detener),
            Some(primera),
        )?;

        for _ in 1..total_ranuras {
            lanzar_hilo_ranura(
                relay_addr.to_string(),
                Arc::clone(&identidad),
                Arc::clone(&manejador),
                Arc::clone(&detener),
                None,
            )?;
        }

        Ok(Self { detener })
    }

    pub fn detener(&self) {
        self.detener.store(true, Ordering::Relaxed);
    }
}

impl Drop for AgenteRelay {
    fn drop(&mut self) {
        self.detener();
    }
}

fn lanzar_hilo_ranura(
    relay_addr: String,
    identidad: Arc<IdentidadLux>,
    manejador: ManejadorLxp,
    detener: Arc<AtomicBool>,
    mut inicial: Option<TcpStream>,
) -> Result<(), String> {
    thread::Builder::new()
        .name("luxnet-relay-agente".to_string())
        .spawn(move || {
            while !detener.load(Ordering::Relaxed) {
                let stream = match inicial.take() {
                    Some(s) => s,
                    None => {
                        match abrir_ranura_servidor(&relay_addr, &identidad, Duration::from_secs(5))
                        {
                            Ok(s) => s,
                            Err(_) => {
                                thread::sleep(Duration::from_millis(50));
                                continue;
                            }
                        }
                    }
                };

                let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                let mut stream_espera = stream;
                let mut emparejado = false;

                while !detener.load(Ordering::Relaxed) {
                    let mut aviso = [0u8; 1];
                    match stream_espera.read_exact(&mut aviso) {
                        Ok(()) if aviso[0] == ESTADO_EMPAREJADO => {
                            emparejado = true;
                            break;
                        }
                        Ok(()) => break,
                        Err(e)
                            if e.kind() == io::ErrorKind::WouldBlock
                                || e.kind() == io::ErrorKind::TimedOut =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }

                if emparejado {
                    let id_srv = Arc::clone(&identidad);
                    let handler = Arc::clone(&manejador);
                    let _ = thread::spawn(move || {
                        if let Ok(mut canal) =
                            CanalLxp::aceptar(stream_espera, &id_srv, None, Duration::from_secs(10))
                        {
                            let par_id = canal.par_remoto_id();
                            while let Ok(pet) = canal.recibir_peticion() {
                                let respuestas = handler(&par_id, pet);
                                for resp in respuestas {
                                    if canal.enviar_respuesta(&resp).is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                    });
                } else {
                    let _ = stream_espera.shutdown(Shutdown::Both);
                }
            }
        })
        .map_err(|e| format!("Error lanzando hilo de ranura relay: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::luxnet::{DireccionLuxNet, LibretaLux};
    use crate::lxp::{EstadoLxp, PeticionLxp, RespuestaLxp, VerboLxp};

    #[test]
    fn test_v36_relay_tunel_e2e_transparente_con_libreta() {
        let relay = ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay.direccion_local().to_string();

        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();

        let manejador: ManejadorLxp =
            Arc::new(|par_id, pet| match (pet.verbo, pet.ruta.as_str()) {
                (VerboLxp::Obtener, "/saludo") => vec![RespuestaLxp::ok(
                    pet.id_flujo,
                    "text/plain",
                    format!("hola-via-relay:{}", par_id).into_bytes(),
                )],
                (VerboLxp::Invocar, "/eco") => vec![RespuestaLxp::ok(
                    pet.id_flujo,
                    pet.tipo_contenido,
                    pet.cuerpo,
                )],
                _ => vec![RespuestaLxp::error(
                    pet.id_flujo,
                    EstadoLxp::NoEncontrado,
                    "no encontrado",
                )],
            });

        let _agente = AgenteRelay::iniciar(&relay_ep, Arc::clone(&srv_id), manejador, 2).unwrap();

        // Registrar el nodo detrás de NAT en la libreta usando relay://
        let mut libreta = LibretaLux::nueva();
        let reg = srv_id
            .firmar_registro("celular.lux", &format!("relay://{}", relay_ep), 60_000)
            .unwrap();
        libreta.registrar(reg).unwrap();

        let dir = DireccionLuxNet::parsear("lux://celular.lux/saludo").unwrap();
        let resuelto = dir.resolver(&libreta).unwrap();

        let mut canal = CanalLxp::conectar(
            resuelto.endpoint.as_deref().unwrap(),
            &cli_id,
            Some(&resuelto.clave_publica),
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(canal.par_remoto_id(), srv_id.id());

        let r1 = canal
            .solicitar(&PeticionLxp::obtener(1, &resuelto.ruta))
            .unwrap();
        assert_eq!(r1.estado, EstadoLxp::Ok);
        assert_eq!(
            String::from_utf8(r1.cuerpo).unwrap(),
            format!("hola-via-relay:{}", cli_id.id())
        );

        let r2 = canal
            .solicitar(&PeticionLxp::invocar(
                2,
                "/eco",
                "application/octet-stream",
                vec![1, 2, 3, 4, 5],
            ))
            .unwrap();
        assert_eq!(r2.cuerpo, vec![1, 2, 3, 4, 5]);

        drop(canal);
        thread::sleep(Duration::from_millis(30));

        let stats = relay.estadisticas();
        assert!(stats.registros_ok >= 1);
        assert_eq!(stats.tuneles_emparejados, 1);
        assert!(stats.bytes_retransmitidos > 0);
    }

    #[test]
    fn test_v36_relay_rechaza_suplantacion_de_identidad() {
        let relay = ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay.direccion_local().to_string();

        let victima = IdentidadLux::generar().unwrap();
        let atacante = IdentidadLux::generar().unwrap();

        // El atacante intenta registrar la clave pública de la víctima firmando con su propia clave
        let mut stream = conectar_tcp_timeout(&relay_ep, Duration::from_secs(3)).unwrap();
        let mut reg = Vec::with_capacity(41);
        reg.extend_from_slice(MAGIA_RELAY);
        reg.push(ROL_SERVIDOR);
        reg.extend_from_slice(victima.clave_publica());
        stream.write_all(&reg).unwrap();

        let mut desafio = [0u8; TAM_DESAFIO_RELAY];
        stream.read_exact(&mut desafio).unwrap();

        let carga = carga_desafio_relay(victima.clave_publica(), &desafio);
        let firma_falsa = atacante.firmar(&carga);
        stream.write_all(&firma_falsa).unwrap();

        let mut resp = [0u8; 1];
        stream.read_exact(&mut resp).unwrap();
        assert_eq!(resp[0], ESTADO_RECHAZADO);

        let stats = relay.estadisticas();
        assert_eq!(stats.rechazos_firma, 1);
        assert_eq!(stats.registros_ok, 0);

        // Un cliente no debe encontrar el buzón secuestrado
        let err = conectar_por_relay(&relay_ep, victima.clave_publica(), Duration::from_secs(2))
            .unwrap_err();
        assert!(err.contains("no conectado"));
    }

    #[test]
    fn test_v36_relay_destino_desconectado_devuelve_error() {
        let relay = ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay.direccion_local().to_string();

        let cli_id = IdentidadLux::generar().unwrap();
        let ausente = IdentidadLux::generar().unwrap();

        let err = CanalLxp::conectar(
            &format!("relay://{}", relay_ep),
            &cli_id,
            Some(ausente.clave_publica()),
            Duration::from_secs(2),
        )
        .err()
        .expect("debe fallar cuando el nodo destino no está conectado");

        assert!(err.contains("no conectado"));
        assert_eq!(relay.estadisticas().destinos_no_encontrados, 1);
    }

    #[test]
    fn test_v36_relay_multiples_clientes_concurrentes() {
        let relay = ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay.direccion_local().to_string();
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());

        let manejador: ManejadorLxp = Arc::new(|_, pet| {
            vec![RespuestaLxp::ok(
                pet.id_flujo,
                "text/plain",
                format!("ok:{}", pet.ruta).into_bytes(),
            )]
        });

        let _agente = AgenteRelay::iniciar(&relay_ep, Arc::clone(&srv_id), manejador, 4).unwrap();
        thread::sleep(Duration::from_millis(40));

        let mut hilos = Vec::new();
        for idx in 0..3u32 {
            let ep = format!("relay://{}", relay_ep);
            let srv_pub = *srv_id.clave_publica();
            hilos.push(thread::spawn(move || {
                let cli = IdentidadLux::generar().unwrap();
                let mut canal =
                    CanalLxp::conectar(&ep, &cli, Some(&srv_pub), Duration::from_secs(3)).unwrap();
                let ruta = format!("/cliente/{}", idx);
                let resp = canal
                    .solicitar(&PeticionLxp::obtener(idx + 1, &ruta))
                    .unwrap();
                assert_eq!(resp.estado, EstadoLxp::Ok);
                assert_eq!(
                    String::from_utf8(resp.cuerpo).unwrap(),
                    format!("ok:{}", ruta)
                );
            }));
        }

        for h in hilos {
            h.join()
                .expect("hilo cliente relay no debe entrar en pánico");
        }

        assert_eq!(relay.estadisticas().tuneles_emparejados, 3);
    }

    fn esperar_ranura_servidor_emparejada(srv_stream: &mut TcpStream) {
        let mut estado = [0u8; 1];
        srv_stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        srv_stream.read_exact(&mut estado).unwrap();
        assert_eq!(estado[0], ESTADO_EMPAREJADO);
    }

    #[test]
    fn test_v46_relay_limite_tuneles_y_liberacion_raii() {
        let cfg = ConfigRelay {
            max_tuneles_activos: 2,
            idle_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(2),
            ..Default::default()
        };
        let relay = ServidorRelay::iniciar_con_config("127.0.0.1:0", cfg).unwrap();
        let relay_ep = relay.direccion_local().to_string();
        let srv_id = IdentidadLux::generar().unwrap();

        let mut s1 = abrir_ranura_servidor(&relay_ep, &srv_id, Duration::from_secs(2)).unwrap();
        let mut s2 = abrir_ranura_servidor(&relay_ep, &srv_id, Duration::from_secs(2)).unwrap();
        let mut s3 = abrir_ranura_servidor(&relay_ep, &srv_id, Duration::from_secs(2)).unwrap();

        let c1 =
            conectar_por_relay(&relay_ep, srv_id.clave_publica(), Duration::from_secs(2)).unwrap();
        esperar_ranura_servidor_emparejada(&mut s1);
        let c2 =
            conectar_por_relay(&relay_ep, srv_id.clave_publica(), Duration::from_secs(2)).unwrap();
        esperar_ranura_servidor_emparejada(&mut s2);

        assert_eq!(relay.estadisticas().tuneles_activos, 2);

        // 3er túnel simultáneo debe ser rechazado por límite de capacidad
        let err = conectar_por_relay(&relay_ep, srv_id.clave_publica(), Duration::from_secs(2))
            .unwrap_err();
        assert!(
            err.contains("capacidad") || err.contains("rechazó"),
            "{}",
            err
        );
        assert_eq!(relay.estadisticas().rechazos_limite_tuneles, 1);

        // Cerrar el 1er túnel debe liberar el slot mediante Drop RAII
        let _ = c1.shutdown(Shutdown::Both);
        let _ = s1.shutdown(Shutdown::Both);
        drop(c1);
        drop(s1);

        let limite = Instant::now() + Duration::from_secs(2);
        while relay.estadisticas().tuneles_activos > 1 && Instant::now() < limite {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(relay.estadisticas().tuneles_activos, 1);

        // Con el slot liberado, el 3er túnel ahora sí conecta
        let c3 =
            conectar_por_relay(&relay_ep, srv_id.clave_publica(), Duration::from_secs(2)).unwrap();
        esperar_ranura_servidor_emparejada(&mut s3);
        assert_eq!(relay.estadisticas().tuneles_activos, 2);

        let _ = c2.shutdown(Shutdown::Both);
        let _ = s2.shutdown(Shutdown::Both);
        let _ = c3.shutdown(Shutdown::Both);
        let _ = s3.shutdown(Shutdown::Both);
    }

    #[test]
    fn test_v46_relay_corte_por_inactividad_sin_colgar_hilos() {
        let cfg = ConfigRelay {
            max_tuneles_activos: 16,
            idle_timeout: Duration::from_millis(120),
            write_timeout: Duration::from_millis(120),
            ..Default::default()
        };
        let relay = ServidorRelay::iniciar_con_config("127.0.0.1:0", cfg).unwrap();
        let relay_ep = relay.direccion_local().to_string();
        let srv_id = IdentidadLux::generar().unwrap();

        let mut s = abrir_ranura_servidor(&relay_ep, &srv_id, Duration::from_secs(2)).unwrap();
        let mut c =
            conectar_por_relay(&relay_ep, srv_id.clave_publica(), Duration::from_secs(2)).unwrap();
        esperar_ranura_servidor_emparejada(&mut s);

        // Enviar 1 paquete válido para confirmar el paso ciego
        c.write_all(b"ping").unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");

        // Silencio total -> debe cerrar por inactividad en ~120ms
        let limite = Instant::now() + Duration::from_secs(2);
        while relay.estadisticas().tuneles_activos > 0 && Instant::now() < limite {
            thread::sleep(Duration::from_millis(10));
        }
        let stats = relay.estadisticas();
        assert_eq!(stats.tuneles_activos, 0);
        assert!(stats.cierres_inactividad >= 1, "{:?}", stats);

        let mut tmp = [0u8; 8];
        c.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        assert!(matches!(c.read(&mut tmp), Ok(0) | Err(_)));
    }

    #[test]
    fn test_v46_relay_corte_por_backpressure_consumidor_bloqueado() {
        let cfg = ConfigRelay {
            max_tuneles_activos: 16,
            idle_timeout: Duration::from_secs(10),
            write_timeout: Duration::from_millis(100),
            tam_buffer_bytes: 16 * 1024,
            ..Default::default()
        };
        let relay = ServidorRelay::iniciar_con_config("127.0.0.1:0", cfg).unwrap();
        let relay_ep = relay.direccion_local().to_string();
        let srv_id = IdentidadLux::generar().unwrap();

        let mut s = abrir_ranura_servidor(&relay_ep, &srv_id, Duration::from_secs(2)).unwrap();
        let mut c =
            conectar_por_relay(&relay_ep, srv_id.clave_publica(), Duration::from_secs(2)).unwrap();
        esperar_ranura_servidor_emparejada(&mut s);

        // El servidor deja de leer por completo; el cliente inunda tráfico hasta saturar buffers TCP
        let _ = c.set_write_timeout(Some(Duration::from_millis(500)));
        let bloque = vec![0xABu8; 32 * 1024];
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(3) {
            if c.write_all(&bloque).is_err() {
                break;
            }
            if relay.estadisticas().cierres_backpressure >= 1 {
                break;
            }
        }

        let limite = Instant::now() + Duration::from_secs(2);
        while relay.estadisticas().tuneles_activos > 0 && Instant::now() < limite {
            thread::sleep(Duration::from_millis(10));
        }
        let stats = relay.estadisticas();
        assert_eq!(stats.tuneles_activos, 0);
        assert!(
            stats.cierres_backpressure >= 1,
            "se esperaba cierre por backpressure, stats={:?}",
            stats
        );
    }
}
