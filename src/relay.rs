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
use std::time::Duration;

pub const MAGIA_RELAY: &[u8; 8] = b"LUXRLY01";
pub const ROL_SERVIDOR: u8 = 0x01;
pub const ROL_CLIENTE: u8 = 0x02;

pub const ESTADO_REGISTRADO: u8 = 0x01;
pub const ESTADO_RECHAZADO: u8 = 0x02;
pub const ESTADO_EMPAREJADO: u8 = 0x03;
pub const ESTADO_SIN_DESTINO: u8 = 0x04;

pub const TAM_DESAFIO_RELAY: usize = 16;
const DOMINIO_REGISTRO_RELAY: &[u8] = b"LUXNET-RELAY-REG-V1";
const MAX_RANURAS_POR_NODO: usize = 64;
const MAX_NODOS_RELAY: usize = 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResumenRelay {
    pub registros_ok: u64,
    pub rechazos_firma: u64,
    pub tuneles_emparejados: u64,
    pub destinos_no_encontrados: u64,
    pub bytes_retransmitidos: u64,
}

#[derive(Default)]
struct ContadoresRelay {
    registros_ok: AtomicU64,
    rechazos_firma: AtomicU64,
    tuneles_emparejados: AtomicU64,
    destinos_no_encontrados: AtomicU64,
    bytes_retransmitidos: AtomicU64,
}

impl ContadoresRelay {
    fn resumen(&self) -> ResumenRelay {
        ResumenRelay {
            registros_ok: self.registros_ok.load(Ordering::Relaxed),
            rechazos_firma: self.rechazos_firma.load(Ordering::Relaxed),
            tuneles_emparejados: self.tuneles_emparejados.load(Ordering::Relaxed),
            destinos_no_encontrados: self.destinos_no_encontrados.load(Ordering::Relaxed),
            bytes_retransmitidos: self.bytes_retransmitidos.load(Ordering::Relaxed),
        }
    }
}

type MapaBuzones = Mutex<HashMap<[u8; TAM_CLAVE_PUB], VecDeque<TcpStream>>>;

fn carga_desafio_relay(
    clave_pub: &[u8; TAM_CLAVE_PUB],
    desafio: &[u8; TAM_DESAFIO_RELAY],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(DOMINIO_REGISTRO_RELAY.len() + TAM_CLAVE_PUB + TAM_DESAFIO_RELAY);
    out.extend_from_slice(DOMINIO_REGISTRO_RELAY);
    out.extend_from_slice(clave_pub);
    out.extend_from_slice(desafio);
    out
}

fn conectar_tcp_timeout(direccion: &str, timeout: Duration) -> Result<TcpStream, String> {
    let addr = direccion
        .to_socket_addrs()
        .map_err(|e| format!("No se pudo resolver dirección de relay '{}': {}", direccion, e))?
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

        thread::Builder::new()
            .name("luxnet-relay-srv".to_string())
            .spawn(move || {
                while !detener_hilo.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let buz = Arc::clone(&buzones);
                            let cnt = Arc::clone(&contadores_hilo);
                            let _ = thread::spawn(move || {
                                atender_conexion_relay(stream, buz, cnt);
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
        ROL_CLIENTE => emparejar_cliente_en_relay(stream, clave_pub, buzones, contadores),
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
    if stream.write_all(&desafio).and_then(|_| stream.flush()).is_err() {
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
) {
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
        puente_ciego(cliente, servidor, contadores);
        return;
    }
}

fn puente_ciego(cliente: TcpStream, servidor: TcpStream, contadores: Arc<ContadoresRelay>) {
    let _ = cliente.set_read_timeout(None);
    let _ = cliente.set_write_timeout(None);
    let _ = servidor.set_read_timeout(None);
    let _ = servidor.set_write_timeout(None);

    let (Ok(mut cli_r), Ok(mut srv_w)) = (cliente.try_clone(), servidor.try_clone()) else {
        return;
    };
    let mut srv_r = servidor;
    let mut cli_w = cliente;
    let cnt_a = Arc::clone(&contadores);

    let h = thread::spawn(move || {
        if let Ok(n) = io::copy(&mut cli_r, &mut srv_w) {
            cnt_a.bytes_retransmitidos.fetch_add(n, Ordering::Relaxed);
        }
        let _ = srv_w.shutdown(Shutdown::Write);
    });

    if let Ok(n) = io::copy(&mut srv_r, &mut cli_w) {
        contadores
            .bytes_retransmitidos
            .fetch_add(n, Ordering::Relaxed);
    }
    let _ = cli_w.shutdown(Shutdown::Write);
    let _ = h.join();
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
    stream
        .read_exact(&mut estado)
        .map_err(|e| format!("Error leyendo confirmación del relay '{}': {}", relay_addr, e))?;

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
                    None => match abrir_ranura_servidor(
                        &relay_addr,
                        &identidad,
                        Duration::from_secs(5),
                    ) {
                        Ok(s) => s,
                        Err(_) => {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        }
                    },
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
                        if let Ok(mut canal) = CanalLxp::aceptar(
                            stream_espera,
                            &id_srv,
                            None,
                            Duration::from_secs(10),
                        ) {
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

        let manejador: ManejadorLxp = Arc::new(|par_id, pet| match (pet.verbo, pet.ruta.as_str()) {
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
                let resp = canal.solicitar(&PeticionLxp::obtener(idx + 1, &ruta)).unwrap();
                assert_eq!(resp.estado, EstadoLxp::Ok);
                assert_eq!(String::from_utf8(resp.cuerpo).unwrap(), format!("ok:{}", ruta));
            }));
        }

        for h in hilos {
            h.join().expect("hilo cliente relay no debe entrar en pánico");
        }

        assert_eq!(relay.estadisticas().tuneles_emparejados, 3);
    }
}
