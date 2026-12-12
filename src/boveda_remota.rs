use crate::boveda::{limpiar_memoria_volatil, BufferSecreto, TAM_LLAVE_256};
use crate::luxnet::{self, IdentidadLux, TAM_CLAVE_PUB};
use crate::lxp::{
    CanalLxp, ConfigLxp, EstadoLxp, LxpVersion, ManejadorLxp, PeticionLxp, RespuestaLxp, VerboLxp,
};
use crate::relay::AgenteRelay;
use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

pub const RUTA_BOVEDA_LLAVE: &str = "/boveda/v1/llave";
pub const DEFAULT_TIMEOUT_BOVEDA_REMOTA: Duration = Duration::from_secs(5);
pub const MAX_SESIONES_BOVEDA_CONCURRENTES: usize = 64;
pub const MAX_PETICIONES_POR_CONEXION: usize = 4;
const HUELLA_COMODIN: &str = "*";

pub fn normalizar_huella_sha256(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Huella SHA-256 inválida '{}': debe tener exactamente 64 caracteres hexadecimales",
            trimmed
        ));
    }
    Ok(trimmed.to_ascii_lowercase())
}

struct EntradaLlaveRemota {
    llave: BufferSecreto<[u8; TAM_LLAVE_256]>,
    permitidos: HashSet<[u8; TAM_CLAVE_PUB]>,
}

/// Almacén en memoria (zeroizado en Drop) de llaves indexadas por huella SHA-256 o `"*"`.
#[derive(Default)]
pub struct RegistroBovedaRemota {
    entradas: HashMap<String, EntradaLlaveRemota>,
}

impl RegistroBovedaRemota {
    pub fn nuevo() -> Self {
        Self {
            entradas: HashMap::new(),
        }
    }

    pub fn registrar(
        &mut self,
        huella: Option<&str>,
        llave: BufferSecreto<[u8; TAM_LLAVE_256]>,
        permitidos: HashSet<[u8; TAM_CLAVE_PUB]>,
    ) -> Result<String, String> {
        let clave = match huella {
            Some(h) => normalizar_huella_sha256(h)?,
            None => HUELLA_COMODIN.to_string(),
        };
        self.entradas
            .insert(clave.clone(), EntradaLlaveRemota { llave, permitidos });
        Ok(clave)
    }

    fn evaluar_acceso(
        &self,
        cliente_pub: &[u8; TAM_CLAVE_PUB],
        huella_norm: &str,
    ) -> Result<&[u8], EstadoLxp> {
        let entrada = self
            .entradas
            .get(huella_norm)
            .or_else(|| self.entradas.get(HUELLA_COMODIN))
            .ok_or(EstadoLxp::Prohibido)?;

        // Política explícita deny-by-default: lista vacía o peer ausente -> 403 sin revelar si la huella existe.
        if entrada.permitidos.is_empty() || !entrada.permitidos.contains(cliente_pub) {
            return Err(EstadoLxp::Prohibido);
        }
        Ok(entrada.llave.como_slice())
    }
}

#[derive(Default)]
struct ContadoresBovedaRemota {
    sesiones_activas: AtomicUsize,
    conexiones_aceptadas: AtomicU64,
    rechazos_limite_sesiones: AtomicU64,
    peticiones_ok: AtomicU64,
    peticiones_rechazadas: AtomicU64,
}

#[cfg(test)]
impl ContadoresBovedaRemota {
    fn resumen(&self) -> ResumenBovedaRemota {
        ResumenBovedaRemota {
            sesiones_activas: self.sesiones_activas.load(Ordering::Acquire),
            conexiones_aceptadas: self.conexiones_aceptadas.load(Ordering::Relaxed),
            rechazos_limite_sesiones: self.rechazos_limite_sesiones.load(Ordering::Relaxed),
            peticiones_ok: self.peticiones_ok.load(Ordering::Relaxed),
            peticiones_rechazadas: self.peticiones_rechazadas.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumenBovedaRemota {
    pub sesiones_activas: usize,
    pub conexiones_aceptadas: u64,
    pub rechazos_limite_sesiones: u64,
    pub peticiones_ok: u64,
    pub peticiones_rechazadas: u64,
}

struct GuardiaSesionRemota {
    contadores: Arc<ContadoresBovedaRemota>,
}

impl GuardiaSesionRemota {
    fn intentar_adquirir(contadores: &Arc<ContadoresBovedaRemota>, limite: usize) -> Option<Self> {
        let mut actual = contadores.sesiones_activas.load(Ordering::Acquire);
        loop {
            if actual >= limite {
                contadores
                    .rechazos_limite_sesiones
                    .fetch_add(1, Ordering::Relaxed);
                return None;
            }
            match contadores.sesiones_activas.compare_exchange_weak(
                actual,
                actual + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    contadores
                        .conexiones_aceptadas
                        .fetch_add(1, Ordering::Relaxed);
                    return Some(Self {
                        contadores: Arc::clone(contadores),
                    });
                }
                Err(observado) => actual = observado,
            }
        }
    }
}

impl Drop for GuardiaSesionRemota {
    fn drop(&mut self) {
        self.contadores
            .sesiones_activas
            .fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone)]
pub struct ConfigServidorBovedaLxp {
    pub timeout_conexion: Duration,
    pub max_sesiones_concurrentes: usize,
    pub ranuras_relay: usize,
}

impl Default for ConfigServidorBovedaLxp {
    fn default() -> Self {
        Self {
            timeout_conexion: DEFAULT_TIMEOUT_BOVEDA_REMOTA,
            max_sesiones_concurrentes: MAX_SESIONES_BOVEDA_CONCURRENTES,
            ranuras_relay: 4,
        }
    }
}

pub struct ServidorBovedaLxp {
    direccion_local: Option<SocketAddr>,
    agente_relay: Option<AgenteRelay>,
    detener: Arc<AtomicBool>,
    #[cfg(test)]
    contadores: Arc<ContadoresBovedaRemota>,
}

impl ServidorBovedaLxp {
    #[cfg(test)]
    pub fn iniciar(
        bind_addr: &str,
        identidad: Arc<IdentidadLux>,
        registro: RegistroBovedaRemota,
    ) -> Result<Self, String> {
        Self::iniciar_con_opciones(
            Some(bind_addr),
            None,
            identidad,
            registro,
            ConfigServidorBovedaLxp::default(),
        )
    }

    #[cfg(test)]
    pub fn iniciar_por_relay(
        relay_addr: &str,
        identidad: Arc<IdentidadLux>,
        registro: RegistroBovedaRemota,
        ranuras: usize,
    ) -> Result<Self, String> {
        let cfg = ConfigServidorBovedaLxp {
            ranuras_relay: ranuras,
            ..ConfigServidorBovedaLxp::default()
        };
        Self::iniciar_con_opciones(None, Some(relay_addr), identidad, registro, cfg)
    }

    pub fn iniciar_con_opciones(
        bind_addr: Option<&str>,
        relay_addr: Option<&str>,
        identidad: Arc<IdentidadLux>,
        registro: RegistroBovedaRemota,
        config: ConfigServidorBovedaLxp,
    ) -> Result<Self, String> {
        if bind_addr.is_none() && relay_addr.is_none() {
            return Err(
                "ServidorBovedaLxp requiere --escuchar <host:puerto> y/o --relay <host:puerto>"
                    .to_string(),
            );
        }

        let registro_arc = Arc::new(registro);
        let contadores = Arc::new(ContadoresBovedaRemota::default());
        let detener = Arc::new(AtomicBool::new(false));
        let max_sesiones = config.max_sesiones_concurrentes.max(1);
        let timeout_con = config.timeout_conexion;

        let direccion_local = if let Some(addr) = bind_addr {
            let listener = TcpListener::bind(addr).map_err(|e| {
                format!("No se pudo iniciar ServidorBovedaLxp en '{}': {}", addr, e)
            })?;
            let local = listener.local_addr().map_err(|e| {
                format!(
                    "Error obteniendo dirección local de ServidorBovedaLxp: {}",
                    e
                )
            })?;
            listener.set_nonblocking(true).map_err(|e| {
                format!(
                    "Error configurando listener no bloqueante de bóveda remota: {}",
                    e
                )
            })?;

            let detener_hilo = Arc::clone(&detener);
            let id_srv = Arc::clone(&identidad);
            let reg_srv = Arc::clone(&registro_arc);
            let cnt_srv = Arc::clone(&contadores);

            thread::Builder::new()
                .name("lux-boveda-lxp-srv".to_string())
                .spawn(move || {
                    while !detener_hilo.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let Some(guardia) =
                                    GuardiaSesionRemota::intentar_adquirir(&cnt_srv, max_sesiones)
                                else {
                                    drop(stream);
                                    continue;
                                };
                                let _ = stream.set_nonblocking(false);
                                let id_conn = Arc::clone(&id_srv);
                                let reg_conn = Arc::clone(&reg_srv);
                                let cnt_conn = Arc::clone(&cnt_srv);
                                let _ = thread::Builder::new()
                                    .name("lux-boveda-lxp-conn".to_string())
                                    .spawn(move || {
                                        let _guardia = guardia;
                                        atender_conexion_boveda(
                                            stream,
                                            &id_conn,
                                            &reg_conn,
                                            &cnt_conn,
                                            timeout_con,
                                        );
                                    });
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(_) => break,
                        }
                    }
                })
                .map_err(|e| format!("Error lanzando hilo de ServidorBovedaLxp: {}", e))?;

            Some(local)
        } else {
            None
        };

        let agente_relay = if let Some(r_addr) = relay_addr {
            let manejador = crear_manejador_relay(
                Arc::clone(&registro_arc),
                Arc::clone(&contadores),
                max_sesiones,
            );
            Some(AgenteRelay::iniciar(
                r_addr,
                identidad,
                manejador,
                config.ranuras_relay,
            )?)
        } else {
            None
        };

        Ok(Self {
            direccion_local,
            agente_relay,
            detener,
            #[cfg(test)]
            contadores,
        })
    }

    pub fn direccion_local(&self) -> Option<SocketAddr> {
        self.direccion_local
    }

    #[cfg(test)]
    pub fn estadisticas(&self) -> ResumenBovedaRemota {
        self.contadores.resumen()
    }

    pub fn detener(&self) {
        self.detener.store(true, Ordering::Relaxed);
        if let Some(ref ag) = self.agente_relay {
            ag.detener();
        }
    }
}

impl Drop for ServidorBovedaLxp {
    fn drop(&mut self) {
        self.detener();
    }
}

fn extraer_huella_cuerpo(cuerpo: &[u8]) -> Result<String, EstadoLxp> {
    let txt = std::str::from_utf8(cuerpo)
        .map_err(|_| EstadoLxp::PeticionInvalida)?
        .trim();
    if txt.starts_with('{') {
        // Permite payload simple {"huella":"<64hex>"} sin dependencias JSON externas.
        if let Some(pos_clave) = txt.find("\"huella\"") {
            let resto = &txt[pos_clave + "\"huella\"".len()..];
            if let Some(pos_dospuntos) = resto.find(':') {
                let valor_parte = resto[pos_dospuntos + 1..].trim_start();
                if let Some(despues_comilla) = valor_parte.strip_prefix('"') {
                    if let Some(fin_comilla) = despues_comilla.find('"') {
                        return normalizar_huella_sha256(&despues_comilla[..fin_comilla])
                            .map_err(|_| EstadoLxp::PeticionInvalida);
                    }
                }
            }
        }
        return Err(EstadoLxp::PeticionInvalida);
    }
    normalizar_huella_sha256(txt).map_err(|_| EstadoLxp::PeticionInvalida)
}

fn extraer_huella_peticion(pet: &PeticionLxp) -> Result<String, EstadoLxp> {
    match pet.verbo {
        VerboLxp::Enviar | VerboLxp::Invocar => {
            if pet.ruta != RUTA_BOVEDA_LLAVE {
                return Err(EstadoLxp::NoEncontrado);
            }
            extraer_huella_cuerpo(&pet.cuerpo)
        }
        VerboLxp::Obtener => {
            if pet.ruta == RUTA_BOVEDA_LLAVE {
                extraer_huella_cuerpo(&pet.cuerpo)
            } else if let Some(h) = pet.ruta.strip_prefix("/boveda/v1/llave/") {
                normalizar_huella_sha256(h).map_err(|_| EstadoLxp::PeticionInvalida)
            } else if let Some(h) = pet.ruta.strip_prefix("/boveda/v1/llave?huella=") {
                normalizar_huella_sha256(h).map_err(|_| EstadoLxp::PeticionInvalida)
            } else {
                Err(EstadoLxp::NoEncontrado)
            }
        }
        VerboLxp::Suscribir => Err(EstadoLxp::PeticionInvalida),
    }
}

fn procesar_peticion_boveda(
    registro: &RegistroBovedaRemota,
    contadores: &ContadoresBovedaRemota,
    cliente_pub: &[u8; TAM_CLAVE_PUB],
    pet: &PeticionLxp,
) -> RespuestaLxp {
    let huella = match extraer_huella_peticion(pet) {
        Ok(h) => h,
        Err(estado) => {
            contadores
                .peticiones_rechazadas
                .fetch_add(1, Ordering::Relaxed);
            return RespuestaLxp::error(pet.id_flujo, estado, "Petición de bóveda inválida");
        }
    };

    match registro.evaluar_acceso(cliente_pub, &huella) {
        Ok(llave) => {
            contadores.peticiones_ok.fetch_add(1, Ordering::Relaxed);
            RespuestaLxp::ok(pet.id_flujo, "application/octet-stream", llave.to_vec())
        }
        Err(estado) => {
            contadores
                .peticiones_rechazadas
                .fetch_add(1, Ordering::Relaxed);
            RespuestaLxp::error(
                pet.id_flujo,
                estado,
                "Acceso denegado por política de bóveda",
            )
        }
    }
}

fn atender_conexion_boveda(
    stream: std::net::TcpStream,
    identidad_srv: &IdentidadLux,
    registro: &RegistroBovedaRemota,
    contadores: &ContadoresBovedaRemota,
    timeout: Duration,
) {
    let Ok(canal) =
        CanalLxp::aceptar_con_config(stream, identidad_srv, None, timeout, ConfigLxp::default())
    else {
        return;
    };
    if canal.version() != LxpVersion::V2 {
        return;
    }

    let cliente_pub = *canal.par_remoto();
    let deadline = Instant::now() + timeout;
    let Ok((mut emisor, mut receptor)) = canal.dividir() else {
        return;
    };

    for _ in 0..MAX_PETICIONES_POR_CONEXION {
        let Some(restante) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let timeout_ms = (restante.as_millis() as u64).max(1);
        match receptor.recibir_peticion_timeout(timeout_ms) {
            Ok(Some(pet)) => {
                let mut resp = procesar_peticion_boveda(registro, contadores, &cliente_pub, &pet);
                let res_envio = emisor.enviar_respuesta(&resp);
                limpiar_memoria_volatil(&mut resp.cuerpo);
                if res_envio.is_err() {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
}

fn crear_manejador_relay(
    registro: Arc<RegistroBovedaRemota>,
    contadores: Arc<ContadoresBovedaRemota>,
    max_sesiones: usize,
) -> ManejadorLxp {
    Arc::new(move |par_id: &str, pet: PeticionLxp| {
        let Some(_guardia) = GuardiaSesionRemota::intentar_adquirir(&contadores, max_sesiones)
        else {
            contadores
                .peticiones_rechazadas
                .fetch_add(1, Ordering::Relaxed);
            return vec![RespuestaLxp::error(
                pet.id_flujo,
                EstadoLxp::ErrorInterno,
                "Límite de sesiones concurrentes de bóveda alcanzado",
            )];
        };
        let hex = par_id.trim().strip_prefix('@').unwrap_or(par_id.trim());
        let Ok(cliente_pub) = luxnet::desde_hex_fijo::<TAM_CLAVE_PUB>(hex) else {
            contadores
                .peticiones_rechazadas
                .fetch_add(1, Ordering::Relaxed);
            return vec![RespuestaLxp::error(
                pet.id_flujo,
                EstadoLxp::Prohibido,
                "Identidad de cliente inválida",
            )];
        };
        vec![procesar_peticion_boveda(
            &registro,
            &contadores,
            &cliente_pub,
            &pet,
        )]
    })
}

/// Solicita en RAM la llave de 256 bits para `huella_sha256` a través de un túnel LXP/2 autenticado.
pub fn solicitar_llave_remota_lxp(
    endpoint: &str,
    relay: Option<&str>,
    servidor_pub: &[u8; TAM_CLAVE_PUB],
    identidad_cliente: &IdentidadLux,
    huella_sha256: &str,
    timeout: Duration,
) -> Result<BufferSecreto<[u8; TAM_LLAVE_256]>, String> {
    let huella_norm = normalizar_huella_sha256(huella_sha256)?;
    let destino = if let Some(r) = relay {
        let limpio = r.trim();
        let limpio = limpio.strip_prefix("relay://").unwrap_or(limpio);
        if limpio.is_empty() {
            return Err("La dirección --relay-boveda no puede estar vacía".to_string());
        }
        format!("relay://{}", limpio)
    } else {
        let ep = endpoint.trim();
        if ep.is_empty() {
            return Err("El endpoint remoto --llave-remota no puede estar vacío".to_string());
        }
        ep.to_string()
    };

    let mut canal = CanalLxp::conectar(&destino, identidad_cliente, Some(servidor_pub), timeout)?;
    if canal.version() != LxpVersion::V2 {
        return Err(
            "El servidor remoto de bóveda no negoció LXP/2 (degradación a LXP/1 rechazada)"
                .to_string(),
        );
    }

    let pet = PeticionLxp::enviar(1, RUTA_BOVEDA_LLAVE, "text/plain", huella_norm.into_bytes());
    let mut resp = canal.solicitar(&pet)?;
    let resultado = match resp.estado {
        EstadoLxp::Ok => {
            if resp.cuerpo.len() != TAM_LLAVE_256 {
                Err(format!(
                    "Respuesta remota inválida: se esperaban {} bytes de llave, llegaron {}",
                    TAM_LLAVE_256,
                    resp.cuerpo.len()
                ))
            } else {
                let mut llave = BufferSecreto::<[u8; TAM_LLAVE_256]>::arreglo_ceros();
                llave.como_mut_slice().copy_from_slice(&resp.cuerpo);
                Ok(llave)
            }
        }
        EstadoLxp::Prohibido => Err(
            "Acceso denegado (403 Prohibido) por servidor de bóveda LXP/2: nodo o huella no autorizados"
                .to_string(),
        ),
        otro => {
            let detalle = String::from_utf8_lossy(&resp.cuerpo).to_string();
            Err(format!(
                "Error del servidor de bóveda LXP/2 ({:?}): {}",
                otro, detalle
            ))
        }
    };
    limpiar_memoria_volatil(&mut resp.cuerpo);
    resultado
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boveda::{
        abrir_boveda, generar_llave_256, huella_boveda_sha256, inspeccionar_boveda, sellar_boveda,
        CredencialBoveda, OpcionesBoveda,
    };
    use crate::relay::ServidorRelay;

    fn copiar_llave_a_fijo(bytes: &[u8]) -> BufferSecreto<[u8; TAM_LLAVE_256]> {
        let mut fijo = BufferSecreto::<[u8; TAM_LLAVE_256]>::arreglo_ceros();
        fijo.como_mut_slice().copy_from_slice(bytes);
        fijo
    }

    fn compilar_y_sellar_prueba(
        msg: &str,
    ) -> (Vec<u8>, BufferSecreto<[u8; TAM_LLAVE_256]>, String) {
        let (wasm, _) = crate::compilar_fuente(&format!("pide consola\nmuestra \"{}\"\n", msg))
            .expect("compilar wasm prueba");
        let id = IdentidadLux::generar().expect("identidad sello");
        let ll_dyn = generar_llave_256().expect("generar llave");
        let ll_fijo = copiar_llave_a_fijo(ll_dyn.como_slice());
        let bov = sellar_boveda(
            &wasm,
            &id,
            CredencialBoveda::Llave256(ll_fijo.como_slice()),
            &OpcionesBoveda::default(),
        )
        .expect("sellar bóveda");
        let huella = huella_boveda_sha256(&bov);
        (bov, ll_fijo, huella)
    }

    #[test]
    fn test_v47_remota_exito_ram_y_version_lxp2() {
        let id_srv = Arc::new(IdentidadLux::generar().unwrap());
        let id_cli = IdentidadLux::generar().unwrap();
        let (bov, llave, huella) = compilar_y_sellar_prueba("remota_ok");

        let mut permitidos = HashSet::new();
        permitidos.insert(*id_cli.clave_publica());

        let mut registro = RegistroBovedaRemota::nuevo();
        registro
            .registrar(
                Some(&huella),
                copiar_llave_a_fijo(llave.como_slice()),
                permitidos,
            )
            .unwrap();

        let srv = ServidorBovedaLxp::iniciar("127.0.0.1:0", Arc::clone(&id_srv), registro).unwrap();
        let addr = srv.direccion_local().unwrap().to_string();

        let llave_rx = solicitar_llave_remota_lxp(
            &addr,
            None,
            id_srv.clave_publica(),
            &id_cli,
            &huella,
            Duration::from_secs(3),
        )
        .expect("debe obtener llave remota en RAM vía LXP/2");
        assert_eq!(llave_rx.como_slice(), llave.como_slice());

        let desc = abrir_boveda(
            &bov,
            CredencialBoveda::Llave256(llave_rx.como_slice()),
            None,
        )
        .expect("debe abrir .luxb con llave descargada en RAM");
        assert!(desc.wasm.len() > 8);

        let limite_espera = Instant::now() + Duration::from_secs(2);
        let mut stats = srv.estadisticas();
        while stats.sesiones_activas > 0 && Instant::now() < limite_espera {
            thread::sleep(Duration::from_millis(10));
            stats = srv.estadisticas();
        }
        assert_eq!(stats.peticiones_ok, 1);
        assert_eq!(stats.peticiones_rechazadas, 0);
        assert_eq!(stats.sesiones_activas, 0);
    }

    #[test]
    fn test_v47_remota_rechaza_nodo_no_autorizado_y_lista_vacia_403() {
        let id_srv = Arc::new(IdentidadLux::generar().unwrap());
        let id_autorizado = IdentidadLux::generar().unwrap();
        let id_intruso = IdentidadLux::generar().unwrap();
        let (_, llave, huella) = compilar_y_sellar_prueba("auth_test");

        // 1. Peer fuera de lista blanca explícita -> 403
        let mut permitidos = HashSet::new();
        permitidos.insert(*id_autorizado.clave_publica());
        let mut reg = RegistroBovedaRemota::nuevo();
        reg.registrar(
            Some(&huella),
            copiar_llave_a_fijo(llave.como_slice()),
            permitidos,
        )
        .unwrap();

        let srv = ServidorBovedaLxp::iniciar("127.0.0.1:0", Arc::clone(&id_srv), reg).unwrap();
        let addr = srv.direccion_local().unwrap().to_string();

        let err = solicitar_llave_remota_lxp(
            &addr,
            None,
            id_srv.clave_publica(),
            &id_intruso,
            &huella,
            Duration::from_secs(3),
        )
        .expect_err("nodo no listado debe recibir 403");
        assert!(err.contains("403") || err.contains("Prohibido"), "{}", err);

        // También con verbo GET /boveda/v1/llave/<huella> directo
        let mut canal_get = CanalLxp::conectar(
            &addr,
            &id_intruso,
            Some(id_srv.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();
        let resp_get = canal_get
            .solicitar(&PeticionLxp::obtener(
                1,
                format!("{}/{}", RUTA_BOVEDA_LLAVE, huella),
            ))
            .unwrap();
        assert_eq!(resp_get.estado, EstadoLxp::Prohibido);

        // 2. Política deny-by-default: lista blanca vacía con comodín "*" -> siempre 403
        let mut reg_vacio = RegistroBovedaRemota::nuevo();
        reg_vacio
            .registrar(
                None,
                copiar_llave_a_fijo(llave.como_slice()),
                HashSet::new(),
            )
            .unwrap();
        let srv_vacio =
            ServidorBovedaLxp::iniciar("127.0.0.1:0", Arc::clone(&id_srv), reg_vacio).unwrap();
        let addr_vacio = srv_vacio.direccion_local().unwrap().to_string();
        let err_vacio = solicitar_llave_remota_lxp(
            &addr_vacio,
            None,
            id_srv.clave_publica(),
            &id_autorizado,
            &huella,
            Duration::from_secs(3),
        )
        .expect_err("lista blanca vacía debe denegar por defecto");
        assert!(
            err_vacio.contains("403") || err_vacio.contains("Prohibido"),
            "{}",
            err_vacio
        );
    }

    #[test]
    fn test_v47_remota_anti_mitm_y_huella_distinta() {
        let id_srv = Arc::new(IdentidadLux::generar().unwrap());
        let id_srv_falsa = IdentidadLux::generar().unwrap();
        let id_cli = IdentidadLux::generar().unwrap();

        let (_, llave_a, huella_a) = compilar_y_sellar_prueba("app_a");
        let (_, _, huella_b) = compilar_y_sellar_prueba("app_b");
        assert_ne!(huella_a, huella_b);

        let mut permitidos = HashSet::new();
        permitidos.insert(*id_cli.clave_publica());

        let mut reg = RegistroBovedaRemota::nuevo();
        reg.registrar(Some(&huella_a), llave_a, permitidos).unwrap();
        let srv = ServidorBovedaLxp::iniciar("127.0.0.1:0", Arc::clone(&id_srv), reg).unwrap();
        let addr = srv.direccion_local().unwrap().to_string();

        // 1. Anti-MITM: clave pública del servidor distinta falla en handshake sin procesar petición
        let err_mitm = solicitar_llave_remota_lxp(
            &addr,
            None,
            id_srv_falsa.clave_publica(),
            &id_cli,
            &huella_a,
            Duration::from_secs(3),
        )
        .expect_err("clave de servidor distinta debe abortar handshake");
        assert!(
            err_mitm.contains("Identidad remota no coincide"),
            "debió abortar antes de HTTP/LXP: {}",
            err_mitm
        );
        let stats_tras_mitm = srv.estadisticas();
        assert_eq!(stats_tras_mitm.peticiones_ok, 0);
        assert_eq!(stats_tras_mitm.peticiones_rechazadas, 0);

        // 2. Huella distinta: nodo autorizado para app_a consulta huella_b -> 403 Prohibido
        let err_huella = solicitar_llave_remota_lxp(
            &addr,
            None,
            id_srv.clave_publica(),
            &id_cli,
            &huella_b,
            Duration::from_secs(3),
        )
        .expect_err("huella distinta debe ser rechazada");
        assert!(
            err_huella.contains("403") || err_huella.contains("Prohibido"),
            "{}",
            err_huella
        );
    }

    #[test]
    fn test_v47_remota_relay_por_lxp2() {
        let relay = ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay.direccion_local().to_string();

        let id_srv = Arc::new(IdentidadLux::generar().unwrap());
        let id_cli = IdentidadLux::generar().unwrap();
        let (_, llave, huella) = compilar_y_sellar_prueba("via_relay");

        let mut permitidos = HashSet::new();
        permitidos.insert(*id_cli.clave_publica());
        let mut reg = RegistroBovedaRemota::nuevo();
        reg.registrar(
            Some(&huella),
            copiar_llave_a_fijo(llave.como_slice()),
            permitidos,
        )
        .unwrap();

        let _srv = ServidorBovedaLxp::iniciar_por_relay(&relay_ep, Arc::clone(&id_srv), reg, 2)
            .expect("iniciar servidor bóveda detrás de relay");

        let llave_rx = solicitar_llave_remota_lxp(
            "",
            Some(&relay_ep),
            id_srv.clave_publica(),
            &id_cli,
            &huella,
            Duration::from_secs(4),
        )
        .expect("descargar llave en RAM vía relay ciego + LXP/2");
        assert_eq!(llave_rx.como_slice(), llave.como_slice());
    }

    #[test]
    fn test_v47_remota_validacion_local_evita_red_en_boveda_corrupta() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let conexiones = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let conexiones_c = Arc::clone(&conexiones);
        let stop_c = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((s, _)) => {
                        conexiones_c.fetch_add(1, Ordering::SeqCst);
                        drop(s);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let (mut bov_alterada, _, _) = compilar_y_sellar_prueba("local_guard");
        let idx = bov_alterada.len() - 75;
        bov_alterada[idx] ^= 0x01;

        let id_srv = IdentidadLux::generar().unwrap();
        let id_cli = IdentidadLux::generar().unwrap();
        let ejecutar_flujo = |bytes: &[u8]| -> Result<(), String> {
            let _rep = inspeccionar_boveda(bytes, None)?;
            let huella = huella_boveda_sha256(bytes);
            let _ll = solicitar_llave_remota_lxp(
                &addr,
                None,
                id_srv.clave_publica(),
                &id_cli,
                &huella,
                Duration::from_secs(2),
            )?;
            Ok(())
        };

        let err = ejecutar_flujo(&bov_alterada)
            .expect_err("firma alterada debe fallar localmente sin abrir conexión de red");
        assert!(err.contains("Firma Ed25519"), "{}", err);

        stop.store(true, Ordering::Relaxed);
        let _ = handle.join();
        assert_eq!(
            conexiones.load(Ordering::SeqCst),
            0,
            "no debe abrir ninguna conexión TCP cuando falla la validación local"
        );
    }
}
