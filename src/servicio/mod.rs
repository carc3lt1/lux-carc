mod logs;
mod salud;

pub use logs::{leer_ultimas_lineas, seguir_logs, EscritorLogRotativo};
pub use salud::{parsear_url_http, proceso_vivo};
use salud::{aislar_grupo_proceso, ejecutar_chequeo_salud};
#[cfg(unix)]
use salud::{enviar_sigkill_proceso, enviar_sigterm_proceso};

use crate::manifiesto::{
    self, LimitesManifiesto, ManifiestoLux, PoliticaReinicioServicio, ServicioManifiesto,
};
use crate::red::escapar_json;
use ring::digest;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
pub const DEFAULT_MAX_RESPALDOS_LOG: usize = 3;
pub const DEFAULT_BACKOFF_INICIAL_MS: u64 = 500;
pub const DEFAULT_MAX_BACKOFF_MS: u64 = 30_000;
pub const DEFAULT_UMBRAL_ESTABLE_MS: u64 = 30_000;
pub const DEFAULT_INTERVALO_SALUD_MS: u64 = 5_000;
pub const DEFAULT_MAX_FALLOS_SALUD: u32 = 3;
pub const DEFAULT_TIMEOUT_SALUD_MS: u64 = 2_000;
pub const DEFAULT_GRACIA_SALUD_MS: u64 = 200;
pub const DEFAULT_GRACIA_APAGADO_MS: u64 = 2_000;
pub const DEFAULT_LINEAS_LOGS: usize = 50;

static CONTADOR_TMP: AtomicU64 = AtomicU64::new(1);

#[cfg(unix)]
static SENAL_TERMINAR: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
static SENAL_RECARGAR: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn manejador_terminar(_sig: libc::c_int) {
    SENAL_TERMINAR.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
extern "C" fn manejador_recargar(_sig: libc::c_int) {
    SENAL_RECARGAR.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
struct GuardiaSenales {
    prev_int: libc::sigaction,
    prev_term: libc::sigaction,
    prev_hup: Option<libc::sigaction>,
}

#[cfg(unix)]
impl GuardiaSenales {
    fn instalar_interno(con_sighup: bool) -> Result<Self, String> {
        SENAL_TERMINAR.store(false, Ordering::SeqCst);
        SENAL_RECARGAR.store(false, Ordering::SeqCst);

        // SAFETY: libc::sigaction es POD (zeroed seguro), manejador_terminar/manejador_recargar solo
        // escriben AtomicBool (async-signal-safe) y prev_* son punteros en stack restaurados en Drop.
        unsafe {
            let mut sa_term: libc::sigaction = std::mem::zeroed();
            sa_term.sa_sigaction = manejador_terminar as *const () as usize;
            libc::sigemptyset(&mut sa_term.sa_mask);
            sa_term.sa_flags = libc::SA_RESTART;

            let mut prev_int: libc::sigaction = std::mem::zeroed();
            let mut prev_term: libc::sigaction = std::mem::zeroed();

            if libc::sigaction(libc::SIGINT, &sa_term, &mut prev_int) != 0 {
                return Err(format!(
                    "No se pudo instalar manejador SIGINT: {}",
                    std::io::Error::last_os_error()
                ));
            }
            if libc::sigaction(libc::SIGTERM, &sa_term, &mut prev_term) != 0 {
                let _ = libc::sigaction(libc::SIGINT, &prev_int, std::ptr::null_mut());
                return Err(format!(
                    "No se pudo instalar manejador SIGTERM: {}",
                    std::io::Error::last_os_error()
                ));
            }

            let prev_hup = if con_sighup {
                let mut sa_hup: libc::sigaction = std::mem::zeroed();
                sa_hup.sa_sigaction = manejador_recargar as *const () as usize;
                libc::sigemptyset(&mut sa_hup.sa_mask);
                sa_hup.sa_flags = libc::SA_RESTART;
                let mut prev: libc::sigaction = std::mem::zeroed();
                if libc::sigaction(libc::SIGHUP, &sa_hup, &mut prev) != 0 {
                    let _ = libc::sigaction(libc::SIGINT, &prev_int, std::ptr::null_mut());
                    let _ = libc::sigaction(libc::SIGTERM, &prev_term, std::ptr::null_mut());
                    return Err(format!(
                        "No se pudo instalar manejador SIGHUP: {}",
                        std::io::Error::last_os_error()
                    ));
                }
                Some(prev)
            } else {
                None
            };

            Ok(Self {
                prev_int,
                prev_term,
                prev_hup,
            })
        }
    }

    fn instalar() -> Result<Self, String> {
        Self::instalar_interno(true)
    }

    fn instalar_solo_terminar() -> Result<Self, String> {
        Self::instalar_interno(false)
    }
}

#[cfg(unix)]
impl Drop for GuardiaSenales {
    fn drop(&mut self) {
        // SAFETY: prev_int, prev_term y prev_hup fueron inicializados por sigaction() en instalar_interno().
        unsafe {
            let _ = libc::sigaction(libc::SIGINT, &self.prev_int, std::ptr::null_mut());
            let _ = libc::sigaction(libc::SIGTERM, &self.prev_term, std::ptr::null_mut());
            if let Some(ref prev_hup) = self.prev_hup {
                let _ = libc::sigaction(libc::SIGHUP, prev_hup, std::ptr::null_mut());
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConfigSupervisor {
    pub dir_estado: Option<PathBuf>,
    pub solo_servicios: Vec<String>,
    pub max_log_bytes: u64,
    pub max_respaldos_log: usize,
    pub backoff_inicial_ms: u64,
    pub max_backoff_ms: u64,
    pub umbral_estable_ms: u64,
    pub max_fallos_salud: u32,
    pub timeout_salud_ms: u64,
    pub gracia_salud_ms: u64,
    pub gracia_apagado_ms: u64,
    pub intervalo_bucle_ms: u64,
    pub ejecutable: Option<PathBuf>,
    pub bandera_parada: Option<Arc<AtomicBool>>,
}

impl Default for ConfigSupervisor {
    fn default() -> Self {
        Self {
            dir_estado: None,
            solo_servicios: Vec::new(),
            max_log_bytes: DEFAULT_MAX_LOG_BYTES,
            max_respaldos_log: DEFAULT_MAX_RESPALDOS_LOG,
            backoff_inicial_ms: DEFAULT_BACKOFF_INICIAL_MS,
            max_backoff_ms: DEFAULT_MAX_BACKOFF_MS,
            umbral_estable_ms: DEFAULT_UMBRAL_ESTABLE_MS,
            max_fallos_salud: DEFAULT_MAX_FALLOS_SALUD,
            timeout_salud_ms: DEFAULT_TIMEOUT_SALUD_MS,
            gracia_salud_ms: DEFAULT_GRACIA_SALUD_MS,
            gracia_apagado_ms: DEFAULT_GRACIA_APAGADO_MS,
            intervalo_bucle_ms: 25,
            ejecutable: None,
            bandera_parada: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChequeoSalud {
    Http(String),
    Tcp(String),
    Latido { ruta: PathBuf, ttl_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicioResuelto {
    pub nombre: String,
    pub entrada: PathBuf,
    pub salida: PathBuf,
    pub es_wasm_directo: bool,
    pub es_luxb_directo: bool,
    pub perfil: Option<String>,
    pub politica_reinicio: PoliticaReinicioServicio,
    pub salud_url: Option<String>,
    pub salud_tcp: Option<String>,
    pub salud_latido: Option<PathBuf>,
    pub latido_ttl_ms: u64,
    pub depende_de: Vec<String>,
    pub espera_dependencia_ms: u64,
    pub intervalo_ms: u64,
    pub gracia_inicio_ms: Option<u64>,
    pub limites: LimitesManifiesto,
    pub permisos_permitidos: Option<Vec<String>>,
    pub permisos_bloqueados: Option<Vec<String>>,
    pub firmar: bool,
    pub clave_firma: Option<PathBuf>,
    pub autor_firma: Option<String>,
    pub requerir_sello: bool,
    pub blindar: bool,
    pub llave_archivo: Option<PathBuf>,
    pub llave_env: Option<String>,
    pub frase_env: Option<String>,
    pub llave_remota: Option<String>,
    pub servidor_boveda_pub: Option<String>,
    pub identidad_nodo: Option<PathBuf>,
    pub relay_boveda: Option<String>,
    pub entorno: BTreeMap<String, String>,
    pub huella: String,
}

impl ServicioResuelto {
    pub fn chequeo_salud(&self) -> Option<ChequeoSalud> {
        if let Some(ref url) = self.salud_url {
            Some(ChequeoSalud::Http(url.clone()))
        } else if let Some(ref tcp) = self.salud_tcp {
            Some(ChequeoSalud::Tcp(tcp.clone()))
        } else {
            self.salud_latido.as_ref().map(|ruta| ChequeoSalud::Latido {
                ruta: ruta.clone(),
                ttl_ms: self.latido_ttl_ms,
            })
        }
    }

    pub fn salud_tipo_str(&self) -> &'static str {
        if self.salud_url.is_some() {
            "http"
        } else if self.salud_tcp.is_some() {
            "tcp"
        } else if self.salud_latido.is_some() {
            "latido"
        } else {
            "ninguno"
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoEstadoServicio {
    pub nombre: String,
    pub pid: Option<u32>,
    pub estado: String,
    pub politica_reinicio: String,
    pub reinicios: u64,
    pub ultimo_codigo_salida: Option<i32>,
    pub ultimo_error: Option<String>,
    pub salud_tipo: String,
    pub salud_estado: String,
    pub ultima_salud_ok: Option<u64>,
    pub iniciado_en: Option<u64>,
    pub ruta_log: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReporteEstadoSupervisor {
    pub supervisor_pid: u32,
    pub supervisor_activo: bool,
    pub manifiesto: String,
    pub actualizado_en: u64,
    pub servicios: Vec<InfoEstadoServicio>,
}

/// Valida que el nombre de servicio no esté vacío y contenga solo `[a-zA-Z0-9_-]`.
pub fn validar_nombre_servicio(nombre: &str) -> Result<(), String> {
    if nombre.is_empty() {
        return Err("El nombre del servicio no puede estar vacío".to_string());
    }
    if !nombre
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "Nombre de servicio inválido '{}': solo se permiten caracteres [a-zA-Z0-9_-]",
            nombre
        ));
    }
    Ok(())
}

/// Valida que todos los servicios tengan nombres seguros, no repetidos,
/// configuración de salud válida y dependencias sin ciclos.
pub fn validar_servicios(servicios: &[ServicioManifiesto]) -> Result<(), String> {
    for srv in servicios {
        validar_nombre_servicio(&srv.nombre)?;
    }
    let _ = manifiesto::orden_arranque_servicios(servicios)?;
    Ok(())
}

fn politica_como_str(p: PoliticaReinicioServicio) -> &'static str {
    match p {
        PoliticaReinicioServicio::Siempre => "siempre",
        PoliticaReinicioServicio::EnFallo => "en_fallo",
        PoliticaReinicioServicio::Nunca => "nunca",
    }
}

fn raiz_desde_manifiesto(ruta_manifiesto: &Path) -> PathBuf {
    ruta_manifiesto
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn a_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn calcular_huella_servicio(srv: &ServicioResuelto) -> String {
    let mut ctx = digest::Context::new(&digest::SHA256);
    if let Ok(bytes_fuente) = fs::read(&srv.entrada) {
        ctx.update(&(bytes_fuente.len() as u64).to_le_bytes());
        ctx.update(&bytes_fuente);
    } else {
        ctx.update(b"<faltante>");
    }
    let meta = format!(
        "|in={}|out={}|perf={}|pol={}|salud_url={}|salud_tcp={}|salud_latido={}|ttl={}|deps={:?}|esp={}|int={}|gracia={:?}|mem={:?}|comb={:?}|perms={:?}|bloq={:?}|firmar={}|req_sello={}|blindar={}|ll_arch={:?}|ll_env={:?}|fr_env={:?}|ll_rem={:?}|rem_pub={:?}|id_nodo={:?}|relay_bov={:?}|",
        srv.entrada.display(),
        srv.salida.display(),
        srv.perfil.as_deref().unwrap_or(""),
        politica_como_str(srv.politica_reinicio),
        srv.salud_url.as_deref().unwrap_or(""),
        srv.salud_tcp.as_deref().unwrap_or(""),
        srv.salud_latido
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
        srv.latido_ttl_ms,
        srv.depende_de,
        srv.espera_dependencia_ms,
        srv.intervalo_ms,
        srv.gracia_inicio_ms,
        srv.limites.max_memoria_mb,
        srv.limites.max_combustible,
        srv.permisos_permitidos,
        srv.permisos_bloqueados,
        srv.firmar,
        srv.requerir_sello,
        srv.blindar,
        srv.llave_archivo,
        srv.llave_env,
        srv.frase_env,
        srv.llave_remota,
        srv.servidor_boveda_pub,
        srv.identidad_nodo,
        srv.relay_boveda
    );
    ctx.update(meta.as_bytes());
    for (k, v) in &srv.entorno {
        ctx.update(k.as_bytes());
        ctx.update(b"=");
        ctx.update(v.as_bytes());
        ctx.update(b"\0");
    }
    a_hex(ctx.finish().as_ref())
}

fn resolver_ruta_latido(raiz_proyecto: &Path, ruta_raw: &str) -> Result<PathBuf, String> {
    let trimmed = ruta_raw.trim();
    if trimmed.is_empty() || ruta_raw.contains('\0') {
        return Err(
            "La ruta 'salud_latido' no puede estar vacía ni contener caracteres nulos".to_string(),
        );
    }
    let p = Path::new(ruta_raw);
    if p.is_absolute() {
        for comp in p.components() {
            if matches!(comp, std::path::Component::ParentDir) {
                return Err(format!(
                    "Ruta insegura en 'servicio.salud_latido': '{}' no puede contener '..'",
                    ruta_raw
                ));
            }
        }
        return Ok(p.to_path_buf());
    }
    manifiesto::resolver_ruta_segura(raiz_proyecto, ruta_raw, "servicio.salud_latido")
}

/// Resuelve todos los servicios del manifiesto en orden topológico determinista
/// (validando nombres, rutas, entorno, salud_url, salud_tcp, salud_latido y depende_de).
pub fn resolver_servicios_manifiesto(
    manifiesto: &ManifiestoLux,
    ruta_manifiesto: &Path,
    solo: &[String],
) -> Result<Vec<ServicioResuelto>, String> {
    validar_servicios(&manifiesto.servicios)?;
    if manifiesto.servicios.is_empty() {
        return Err(format!(
            "El manifiesto '{}' no define ningún bloque [[servicio]]",
            ruta_manifiesto.display()
        ));
    }

    for nombre in solo {
        validar_nombre_servicio(nombre)?;
        if !manifiesto.servicios.iter().any(|s| &s.nombre == nombre) {
            return Err(format!(
                "El servicio '{}' especificado en --solo no existe en '{}'",
                nombre,
                ruta_manifiesto.display()
            ));
        }
    }

    let orden_topologico = manifiesto::orden_arranque_servicios(&manifiesto.servicios)?;
    let raiz_proyecto = raiz_desde_manifiesto(ruta_manifiesto);
    let mut resueltos = Vec::new();

    for nombre_srv in orden_topologico {
        if !solo.is_empty() && !solo.iter().any(|n| n == &nombre_srv) {
            continue;
        }
        let srv = manifiesto
            .servicios
            .iter()
            .find(|s| s.nombre == nombre_srv)
            .ok_or_else(|| format!("Servicio '{}' faltante tras ordenar", nombre_srv))?;

        let cfg_proy =
            manifiesto::resolver_proyecto(manifiesto, ruta_manifiesto, srv.perfil.as_deref())?;

        let entrada =
            manifiesto::resolver_ruta_segura(&raiz_proyecto, &srv.entrada, "servicio.entrada")?;
        let es_wasm_directo = entrada
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("wasm"));
        let es_luxb_directo = entrada
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("luxb"));

        let mut srv_boveda_fusionada = manifiesto::BovedaManifiesto {
            blindar: Some(cfg_proy.blindar),
            llave_archivo: cfg_proy
                .llave_archivo
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            llave_env: cfg_proy.llave_env.clone(),
            frase_env: cfg_proy.frase_env.clone(),
            llave_remota: cfg_proy.llave_remota.clone(),
            servidor_boveda_pub: cfg_proy.servidor_boveda_pub.clone(),
            identidad_nodo: cfg_proy
                .identidad_nodo
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            relay_boveda: cfg_proy.relay_boveda.clone(),
        };
        manifiesto::fusionar_boveda_manifiesto(&mut srv_boveda_fusionada, &srv.boveda);
        let seccion_srv = format!("[[servicio]] ('{}')", srv.nombre);
        manifiesto::validar_boveda_resuelta_remota(&srv_boveda_fusionada, &seccion_srv)?;
        let blindar = srv_boveda_fusionada.blindar.unwrap_or(false);
        let llave_archivo = match srv_boveda_fusionada.llave_archivo.as_deref() {
            Some(raw) => Some(manifiesto::resolver_ruta_llave(
                &raiz_proyecto,
                raw,
                "servicio.llave_archivo",
            )?),
            None => None,
        };
        let servidor_boveda_pub = match srv_boveda_fusionada.servidor_boveda_pub.as_deref() {
            Some(raw) => Some(manifiesto::resolver_spec_pub_servidor(
                &raiz_proyecto,
                raw,
                "servicio.servidor_boveda_pub",
            )?),
            None => None,
        };
        let identidad_nodo = match srv_boveda_fusionada.identidad_nodo.as_deref() {
            Some(raw) => Some(manifiesto::resolver_ruta_llave(
                &raiz_proyecto,
                raw,
                "servicio.identidad_nodo",
            )?),
            None => None,
        };
        let llave_env = srv_boveda_fusionada.llave_env;
        let frase_env = srv_boveda_fusionada.frase_env;
        let llave_remota = srv_boveda_fusionada.llave_remota;
        let relay_boveda = srv_boveda_fusionada.relay_boveda;

        let permisos_permitidos = srv
            .permisos_permitidos
            .clone()
            .or(cfg_proy.permisos_permitidos);
        let permisos_bloqueados = match (cfg_proy.permisos_bloqueados, &srv.permisos_bloqueados) {
            (None, None) => None,
            (Some(mut a), Some(b)) => {
                for p in b {
                    if !a.iter().any(|x| x == p) {
                        a.push(p.clone());
                    }
                }
                Some(a)
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b.clone()),
        };

        let salida_rel = srv.salida.clone().unwrap_or_else(|| {
            let ext = if blindar { "luxb" } else { "wasm" };
            format!(".lux/servicios/bin/{}.{}", srv.nombre, ext)
        });
        let salida =
            manifiesto::resolver_ruta_segura(&raiz_proyecto, &salida_rel, "servicio.salida")?;

        // Precedencia: env_archivo del proyecto/perfil < [entorno] < [perfil.<p>.entorno] < env_archivo del servicio
        let mut entorno = cfg_proy.entorno;
        if let Some(ref env_rel) = srv.env_archivo {
            let ruta_env_srv =
                manifiesto::resolver_ruta_segura(&raiz_proyecto, env_rel, "servicio.env_archivo")?;
            let contenido_env = fs::read_to_string(&ruta_env_srv).map_err(|e| {
                format!(
                    "No se pudo leer env_archivo '{}' del servicio '{}': {}",
                    ruta_env_srv.display(),
                    srv.nombre,
                    e
                )
            })?;
            let vars_srv = manifiesto::parsear_dotenv(&contenido_env)?;
            for (k, v) in vars_srv {
                entorno.insert(k, v);
            }
        }

        if let Some(ref url) = srv.salud_url {
            let _ = parsear_url_http(url).map_err(|e| {
                format!("URL de salud inválida en servicio '{}': {}", srv.nombre, e)
            })?;
        }
        if let Some(ref tcp) = srv.salud_tcp {
            let _ = manifiesto::validar_host_puerto_tcp(tcp).map_err(|e| {
                format!(
                    "Dirección TCP de salud inválida en servicio '{}': {}",
                    srv.nombre, e
                )
            })?;
        }
        let salud_latido = match srv.salud_latido {
            Some(ref raw) => Some(resolver_ruta_latido(&raiz_proyecto, raw)?),
            None => None,
        };
        if srv.latido_ttl_ms == Some(0) {
            return Err(format!(
                "latido_ttl_ms debe ser mayor que 0 en servicio '{}'",
                srv.nombre
            ));
        }

        let mut deps_vistas = BTreeSet::new();
        let mut depende_de = Vec::new();
        for dep in &srv.depende_de {
            if !solo.is_empty() && !solo.iter().any(|n| n == dep) {
                continue;
            }
            if deps_vistas.insert(dep.clone()) {
                depende_de.push(dep.clone());
            }
        }

        let politica_reinicio = srv.reiniciar.unwrap_or(PoliticaReinicioServicio::EnFallo);
        let intervalo_ms = srv
            .intervalo_ms
            .unwrap_or(DEFAULT_INTERVALO_SALUD_MS)
            .max(10);
        let latido_ttl_ms = srv
            .latido_ttl_ms
            .unwrap_or(manifiesto::DEFAULT_LATIDO_TTL_MS);
        let espera_dependencia_ms = srv
            .espera_dependencia_ms
            .unwrap_or(manifiesto::DEFAULT_ESPERA_DEPENDENCIA_MS);

        let mut srv_res = ServicioResuelto {
            nombre: srv.nombre.clone(),
            entrada,
            salida,
            es_wasm_directo,
            es_luxb_directo,
            perfil: srv.perfil.clone(),
            politica_reinicio,
            salud_url: srv.salud_url.clone(),
            salud_tcp: srv.salud_tcp.clone(),
            salud_latido,
            latido_ttl_ms,
            depende_de,
            espera_dependencia_ms,
            intervalo_ms,
            gracia_inicio_ms: srv.gracia_inicio_ms,
            limites: cfg_proy.limites,
            permisos_permitidos,
            permisos_bloqueados,
            firmar: cfg_proy.firmar,
            clave_firma: cfg_proy.clave_firma,
            autor_firma: cfg_proy.autor_firma,
            requerir_sello: cfg_proy.requerir_sello,
            blindar,
            llave_archivo,
            llave_env,
            frase_env,
            llave_remota,
            servidor_boveda_pub,
            identidad_nodo,
            relay_boveda,
            entorno,
            huella: String::new(),
        };
        srv_res.huella = calcular_huella_servicio(&srv_res);
        resueltos.push(srv_res);
    }

    Ok(resueltos)
}

fn necesita_recompilar(entrada: &Path, ruta_manifiesto: &Path, salida: &Path) -> bool {
    if !salida.is_file() {
        return true;
    }
    let Ok(mtime_salida) = fs::metadata(salida).and_then(|m| m.modified()) else {
        return true;
    };
    let mas_reciente = |p: &Path| -> bool {
        match fs::metadata(p).and_then(|m| m.modified()) {
            Ok(t) => t > mtime_salida,
            Err(_) => true,
        }
    };
    mas_reciente(entrada) || mas_reciente(ruta_manifiesto)
}

/// Compila el `.lux` si hace falta y valida las capacidades contra la política de seguridad.
fn validar_sello_servicio(bytes: &[u8], srv: &ServicioResuelto) -> Result<bool, String> {
    match crate::sello::verificar_wasm(bytes, None)? {
        crate::sello::EstadoSello::Valido(_) => Ok(true),
        crate::sello::EstadoSello::SinSello => {
            if srv.requerir_sello {
                Err(format!(
                    "Servicio '{}' bloqueado: el módulo WASM no tiene firma criptográfica Ed25519 ('{}' ausente)",
                    srv.nombre,
                    crate::sello::SECCION_SELLO
                ))
            } else {
                Ok(false)
            }
        }
    }
}

fn validar_artefacto_luxb_sin_descifrar(
    bytes: &[u8],
    srv: &ServicioResuelto,
    ruta_display: &Path,
) -> Result<(), String> {
    if !crate::boveda::es_boveda_lux(bytes) {
        return Err(format!(
            "El archivo '{}' del servicio '{}' no tiene cabecera válida .luxb",
            ruta_display.display(),
            srv.nombre
        ));
    }
    let rep = crate::boveda::inspeccionar_boveda(bytes, None).map_err(|e| {
        format!(
            "Servicio '{}' rechazado al verificar bóveda '{}': {}",
            srv.nombre,
            ruta_display.display(),
            e
        )
    })?;
    let caps = crate::permisos_a_capacidades(Some(&rep.permisos_aad));
    manifiesto::validar_politica_permisos_completa(
        &caps,
        srv.permisos_permitidos.as_deref(),
        srv.permisos_bloqueados.as_deref(),
    )
}

fn fuente_credencial_servicio(
    srv: &ServicioResuelto,
) -> Result<crate::boveda::FuenteCredencial, String> {
    if let Some(ref ruta) = srv.llave_archivo {
        Ok(crate::boveda::FuenteCredencial::LlaveArchivo(ruta.clone()))
    } else if let Some(ref var) = srv.llave_env {
        Ok(crate::boveda::FuenteCredencial::LlaveEnv(var.clone()))
    } else if let Some(ref var) = srv.frase_env {
        Ok(crate::boveda::FuenteCredencial::FraseEnv(var.clone()))
    } else if srv.llave_remota.is_some() || srv.relay_boveda.is_some() {
        Err(format!(
            "El servicio '{}' usa desbloqueo remoto ('llave_remota'/'relay_boveda'), lo cual requiere un archivo .luxb ya sellado en 'entrada'",
            srv.nombre
        ))
    } else {
        Err(format!(
            "El servicio '{}' requiere credenciales de bóveda (configura 'llave_archivo', 'llave_env' o 'frase_env' en lux.toml)",
            srv.nombre
        ))
    }
}

pub fn preparar_artefacto_servicio(
    srv: &ServicioResuelto,
    ruta_manifiesto: &Path,
    forzar_recompilar: bool,
) -> Result<PathBuf, String> {
    if srv.es_luxb_directo {
        let bytes = fs::read(&srv.entrada).map_err(|e| {
            format!(
                "No se pudo leer la bóveda .luxb '{}' del servicio '{}': {}",
                srv.entrada.display(),
                srv.nombre,
                e
            )
        })?;
        validar_artefacto_luxb_sin_descifrar(&bytes, srv, &srv.entrada)?;
        return Ok(srv.entrada.clone());
    }

    if srv.es_wasm_directo {
        let bytes = fs::read(&srv.entrada).map_err(|e| {
            format!(
                "No se pudo leer el módulo WASM '{}' del servicio '{}': {}",
                srv.entrada.display(),
                srv.nombre,
                e
            )
        })?;
        if crate::boveda::es_boveda_lux(&bytes) {
            validar_artefacto_luxb_sin_descifrar(&bytes, srv, &srv.entrada)?;
            return Ok(srv.entrada.clone());
        }
        let rep = crate::inspeccionar_wasm(&bytes)?;
        if !rep.inconsistencias_permisos.is_empty() {
            return Err(format!(
                "Servicio '{}' rechazado por manipulación/inconsistencia de capacidades en '{}': {}",
                srv.nombre,
                srv.entrada.display(),
                rep.inconsistencias_permisos.join("; ")
            ));
        }
        let caps = crate::permisos_a_capacidades(rep.permisos_lux.as_deref());
        manifiesto::validar_politica_permisos_completa(
            &caps,
            srv.permisos_permitidos.as_deref(),
            srv.permisos_bloqueados.as_deref(),
        )?;
        let _ = validar_sello_servicio(&bytes, srv)?;
        return Ok(srv.entrada.clone());
    }

    if !srv.entrada.is_file() {
        return Err(format!(
            "No se encontró el archivo fuente '{}' del servicio '{}'",
            srv.entrada.display(),
            srv.nombre
        ));
    }

    let es_salida_luxb = srv.blindar
        || srv
            .salida
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("luxb"));
    let debe_firmar = crate::env_firmar_activo().unwrap_or(srv.firmar);
    let mut recompilar =
        forzar_recompilar || necesita_recompilar(&srv.entrada, ruta_manifiesto, &srv.salida);

    if !recompilar {
        let bytes = fs::read(&srv.salida).map_err(|e| {
            format!(
                "No se pudo leer '{}' del servicio '{}': {}",
                srv.salida.display(),
                srv.nombre,
                e
            )
        })?;
        if es_salida_luxb || crate::boveda::es_boveda_lux(&bytes) {
            if !crate::boveda::es_boveda_lux(&bytes) {
                recompilar = true;
            } else {
                validar_artefacto_luxb_sin_descifrar(&bytes, srv, &srv.salida)?;
            }
        } else {
            let rep = crate::inspeccionar_wasm(&bytes)?;
            if !rep.inconsistencias_permisos.is_empty() {
                return Err(format!(
                    "Servicio '{}' rechazado por manipulación/inconsistencia de capacidades en '{}': {}",
                    srv.nombre,
                    srv.salida.display(),
                    rep.inconsistencias_permisos.join("; ")
                ));
            }
            let caps = crate::permisos_a_capacidades(rep.permisos_lux.as_deref());
            manifiesto::validar_politica_permisos_completa(
                &caps,
                srv.permisos_permitidos.as_deref(),
                srv.permisos_bloqueados.as_deref(),
            )?;
            let tiene_sello = match crate::sello::verificar_wasm(&bytes, None)? {
                crate::sello::EstadoSello::Valido(_) => true,
                crate::sello::EstadoSello::SinSello => false,
            };
            if !tiene_sello && debe_firmar {
                recompilar = true;
            } else if !tiene_sello && srv.requerir_sello {
                return Err(format!(
                    "Servicio '{}' bloqueado: '{}' no tiene firma criptográfica Ed25519 ('{}' ausente)",
                    srv.nombre,
                    srv.salida.display(),
                    crate::sello::SECCION_SELLO
                ));
            }
        }
    }

    if recompilar {
        let (mut wasm_bytes, caps) = crate::compilar_desde_archivo(&srv.entrada.to_string_lossy())?;
        manifiesto::validar_politica_permisos_completa(
            &caps,
            srv.permisos_permitidos.as_deref(),
            srv.permisos_bloqueados.as_deref(),
        )?;
        if debe_firmar {
            let (firmado, _, _) = crate::firmar_wasm_automatico(
                &wasm_bytes,
                srv.clave_firma.as_deref(),
                srv.autor_firma.as_deref(),
            )?;
            wasm_bytes = firmado;
        }
        if es_salida_luxb {
            let fuente = fuente_credencial_servicio(srv)?;
            let cred = crate::boveda::cargar_credencial_desde_fuente(&fuente, Some(&srv.entorno))?;
            let clave_str = srv
                .clave_firma
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned());
            let identidad = crate::cargar_o_crear_identidad_cli(clave_str)?;
            let autor_env = crate::env_autor_firma();
            let autor_final = srv
                .autor_firma
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .or(autor_env.as_deref())
                .unwrap_or(crate::sello::AUTOR_POR_DEFECTO);
            let opts = crate::boveda::OpcionesBoveda {
                autor: autor_final.to_string(),
                ..crate::boveda::OpcionesBoveda::default()
            };
            let boveda_bytes = crate::boveda::sellar_boveda(
                &wasm_bytes,
                &identidad,
                cred.como_credencial()?,
                &opts,
            )?;
            crate::boveda::limpiar_memoria_volatil(&mut wasm_bytes);
            escribir_atomico(&srv.salida, &boveda_bytes)?;
        } else {
            let _ = validar_sello_servicio(&wasm_bytes, srv)?;
            escribir_atomico(&srv.salida, &wasm_bytes)?;
        }
    }

    Ok(srv.salida.clone())
}

/// Calcula el siguiente backoff exponencial en milisegundos acotado por `max_backoff_ms`.
pub fn calcular_siguiente_backoff(
    backoff_actual_ms: u64,
    backoff_inicial_ms: u64,
    max_backoff_ms: u64,
) -> u64 {
    let inicial = backoff_inicial_ms.max(1);
    let tope = max_backoff_ms.max(inicial);
    let siguiente = if backoff_actual_ms == 0 {
        inicial
    } else {
        backoff_actual_ms.saturating_mul(2)
    };
    siguiente.min(tope)
}

fn ahora_unix_seg() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn civil_desde_dias(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn formatear_timestamp_unix(seg: u64) -> String {
    let dias = (seg / 86_400) as i64;
    let rem = seg % 86_400;
    let hora = rem / 3600;
    let min = (rem % 3600) / 60;
    let s = rem % 60;
    let (anio, mes, dia) = civil_desde_dias(dias);
    format!(
        "[{:04}-{:02}-{:02} {:02}:{:02}:{:02}]",
        anio, mes, dia, hora, min, s
    )
}

fn escribir_atomico(ruta: &Path, datos: &[u8]) -> Result<(), String> {
    if let Some(padre) = ruta.parent() {
        if !padre.as_os_str().is_empty() {
            fs::create_dir_all(padre).map_err(|e| {
                format!(
                    "No se pudo crear el directorio '{}': {}",
                    padre.display(),
                    e
                )
            })?;
        }
    }
    let seq = CONTADOR_TMP.fetch_add(1, Ordering::Relaxed);
    let nombre_base = ruta
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "archivo".to_string());
    let tmp = ruta.with_file_name(format!(
        ".{}.tmp.{}.{}",
        nombre_base,
        std::process::id(),
        seq
    ));
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)
            .map_err(|e| format!("No se pudo crear temporal '{}': {}", tmp.display(), e))?;
        f.write_all(datos)
            .map_err(|e| format!("Error escribiendo '{}': {}", tmp.display(), e))?;
        f.sync_all()
            .map_err(|e| format!("Error sincronizando '{}': {}", tmp.display(), e))?;
        fs::rename(&tmp, ruta)
            .map_err(|e| format!("Error renombrando a '{}': {}", ruta.display(), e))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

struct ProcesoActivo {
    child: Child,
    pid: u32,
    arrancado: Instant,
    hilos_log: Vec<JoinHandle<()>>,
}

struct ServicioSupervisado {
    cfg: ServicioResuelto,
    ruta_log: PathBuf,
    log: Arc<Mutex<EscritorLogRotativo>>,
    proceso: Option<ProcesoActivo>,
    estado: String,
    reinicios: u64,
    ultimo_codigo_salida: Option<i32>,
    ultimo_error: Option<String>,
    salud_tipo: String,
    salud_estado: String,
    ultima_salud_ok: Option<u64>,
    iniciado_en: Option<u64>,
    backoff_actual_ms: u64,
    proximo_reinicio: Option<Instant>,
    detenido_manualmente: bool,
    fallos_salud_consecutivos: u32,
    salud_en_progreso: bool,
    proximo_chequeo_salud: Option<Instant>,
    proximo_sondeo_arranque: Option<Instant>,
    espera_dependencia_desde: Option<Instant>,
    forzar_recompilar_pendiente: bool,
    generacion: u64,
}

impl ServicioSupervisado {
    fn nuevo(
        cfg: ServicioResuelto,
        dir_estado: &Path,
        max_log_bytes: u64,
        max_respaldos: usize,
    ) -> Result<Self, String> {
        let ruta_log = dir_estado.join("logs").join(format!("{}.log", cfg.nombre));
        let log = Arc::new(Mutex::new(EscritorLogRotativo::nuevo(
            ruta_log.clone(),
            max_log_bytes,
            max_respaldos,
        )?));
        let salud_tipo = cfg.salud_tipo_str().to_string();
        let salud_estado = if cfg.chequeo_salud().is_some() {
            "pendiente".to_string()
        } else {
            "sin_configurar".to_string()
        };
        let estado = if cfg.depende_de.is_empty() {
            "arrancando".to_string()
        } else {
            "esperando_dependencia".to_string()
        };
        Ok(Self {
            cfg,
            ruta_log,
            log,
            proceso: None,
            estado,
            reinicios: 0,
            ultimo_codigo_salida: None,
            ultimo_error: None,
            salud_tipo,
            salud_estado,
            ultima_salud_ok: None,
            iniciado_en: None,
            backoff_actual_ms: 0,
            proximo_reinicio: None,
            detenido_manualmente: false,
            fallos_salud_consecutivos: 0,
            salud_en_progreso: false,
            proximo_chequeo_salud: None,
            proximo_sondeo_arranque: None,
            espera_dependencia_desde: None,
            forzar_recompilar_pendiente: false,
            generacion: 0,
        })
    }

    fn registrar_log(&self, msg: &str) {
        if let Ok(mut guard) = self.log.lock() {
            let _ = guard.escribir_linea(msg);
        }
    }

    fn info_estado(&self) -> InfoEstadoServicio {
        InfoEstadoServicio {
            nombre: self.cfg.nombre.clone(),
            pid: self.proceso.as_ref().map(|p| p.pid),
            estado: self.estado.clone(),
            politica_reinicio: politica_como_str(self.cfg.politica_reinicio).to_string(),
            reinicios: self.reinicios,
            ultimo_codigo_salida: self.ultimo_codigo_salida,
            ultimo_error: self.ultimo_error.clone(),
            salud_tipo: self.salud_tipo.clone(),
            salud_estado: self.salud_estado.clone(),
            ultima_salud_ok: self.ultima_salud_ok,
            iniciado_en: self.iniciado_en,
            ruta_log: self.ruta_log.display().to_string(),
        }
    }
}

fn leer_pipe_a_log<R: Read + Send + 'static>(
    reader: R,
    log: Arc<Mutex<EscritorLogRotativo>>,
    prefijo: &'static str,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut br = BufReader::new(reader);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match br.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let linea_cruda = String::from_utf8_lossy(&buf);
                    let linea = linea_cruda.trim_end_matches(&['\r', '\n'][..]);
                    let texto = if prefijo.is_empty() {
                        linea.to_string()
                    } else {
                        format!("{} {}", prefijo, linea)
                    };
                    if let Ok(mut g) = log.lock() {
                        let _ = g.escribir_linea(&texto);
                    }
                }
            }
        }
    })
}

fn detener_proceso_activo(proc: &mut ProcesoActivo, gracia_ms: u64) {
    #[cfg(unix)]
    {
        if matches!(proc.child.try_wait(), Ok(None)) {
            enviar_sigterm_proceso(proc.pid, true);
            let limite = Instant::now() + Duration::from_millis(gracia_ms);
            loop {
                match proc.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if Instant::now() >= limite {
                            enviar_sigkill_proceso(proc.pid, true);
                            let _ = proc.child.wait();
                            break;
                        }
                        thread::sleep(Duration::from_millis(15));
                    }
                    Err(_) => break,
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = gracia_ms;
        if matches!(proc.child.try_wait(), Ok(None)) {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
        }
    }

    for h in proc.hilos_log.drain(..) {
        let _ = h.join();
    }
}

fn lanzar_servicio(
    srv: &mut ServicioSupervisado,
    ruta_manifiesto: &Path,
    raiz_proyecto: &Path,
    ejecutable: &Path,
    gracia_salud_ms: u64,
    forzar_recompilar: bool,
) -> Result<(), String> {
    let ruta_wasm = match preparar_artefacto_servicio(&srv.cfg, ruta_manifiesto, forzar_recompilar)
    {
        Ok(p) => p,
        Err(e) => {
            srv.estado = "rechazado".to_string();
            srv.ultimo_error = Some(e.clone());
            srv.proximo_reinicio = None;
            srv.registrar_log(&format!(
                "[supervisor] Rechazado al preparar '{}': {}",
                srv.cfg.nombre, e
            ));
            return Err(e);
        }
    };

    let mut cmd = Command::new(ejecutable);
    cmd.arg("ejecutar");
    let artefacto_es_luxb = srv.cfg.es_luxb_directo
        || srv.cfg.blindar
        || ruta_wasm
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("luxb"));
    if artefacto_es_luxb {
        if let Some(ref p) = srv.cfg.llave_archivo {
            cmd.arg("--llave-archivo").arg(p);
        } else if let Some(ref var) = srv.cfg.llave_env {
            cmd.arg("--llave-env").arg(var);
        } else if let Some(ref var) = srv.cfg.frase_env {
            cmd.arg("--frase-env").arg(var);
        } else if srv.cfg.llave_remota.is_some() || srv.cfg.relay_boveda.is_some() {
            if let Some(ref ep) = srv.cfg.llave_remota {
                cmd.arg("--llave-remota").arg(ep);
            }
            if let Some(ref pub_k) = srv.cfg.servidor_boveda_pub {
                cmd.arg("--servidor-pub").arg(pub_k);
            }
            if let Some(ref nodo) = srv.cfg.identidad_nodo {
                cmd.arg("--identidad-nodo").arg(nodo);
            }
            if let Some(ref relay) = srv.cfg.relay_boveda {
                cmd.arg("--relay-boveda").arg(relay);
            }
        }
    }
    cmd.arg(&ruta_wasm);
    if let Some(mb) = srv.cfg.limites.max_memoria_mb {
        cmd.arg("--max-memoria").arg(mb.to_string());
    }
    if let Some(comb) = srv.cfg.limites.max_combustible {
        cmd.arg("--max-combustible").arg(comb.to_string());
    }
    cmd.current_dir(raiz_proyecto);
    cmd.envs(&srv.cfg.entorno);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    aislar_grupo_proceso(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| {
        let msg = format!(
            "No se pudo lanzar proceso hijo para '{}': {}",
            srv.cfg.nombre, e
        );
        srv.ultimo_error = Some(msg.clone());
        srv.registrar_log(&format!("[supervisor] {}", msg));
        msg
    })?;

    let pid = child.id();
    let mut hilos_log = Vec::new();
    if let Some(out) = child.stdout.take() {
        hilos_log.push(leer_pipe_a_log(out, Arc::clone(&srv.log), ""));
    }
    if let Some(err) = child.stderr.take() {
        hilos_log.push(leer_pipe_a_log(err, Arc::clone(&srv.log), "[stderr]"));
    }

    srv.generacion = srv.generacion.wrapping_add(1);
    let ahora_inst = Instant::now();
    srv.proceso = Some(ProcesoActivo {
        child,
        pid,
        arrancado: ahora_inst,
        hilos_log,
    });
    srv.estado = "activo".to_string();
    srv.iniciado_en = Some(ahora_unix_seg());
    srv.detenido_manualmente = false;
    srv.proximo_reinicio = None;
    srv.espera_dependencia_desde = None;
    srv.forzar_recompilar_pendiente = false;
    srv.fallos_salud_consecutivos = 0;
    srv.salud_en_progreso = false;
    srv.proximo_sondeo_arranque = None;
    srv.salud_tipo = srv.cfg.salud_tipo_str().to_string();
    if srv.cfg.chequeo_salud().is_some() {
        srv.salud_estado = "pendiente".to_string();
        let espera_inicial = match srv.cfg.gracia_inicio_ms {
            Some(ms) => ms,
            None => gracia_salud_ms.max(srv.cfg.intervalo_ms.min(50)),
        };
        srv.proximo_chequeo_salud = Some(ahora_inst + Duration::from_millis(espera_inicial));
    } else {
        srv.salud_estado = "sin_configurar".to_string();
        srv.proximo_chequeo_salud = None;
    }
    srv.registrar_log(&format!(
        "[supervisor] Servicio '{}' iniciado (PID={}, wasm={})",
        srv.cfg.nombre,
        pid,
        ruta_wasm.display()
    ));
    Ok(())
}

fn serializar_estado_json(rep: &ReporteEstadoSupervisor) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"supervisor_pid\": {},\n", rep.supervisor_pid));
    out.push_str(&format!(
        "  \"supervisor_activo\": {},\n",
        rep.supervisor_activo
    ));
    out.push_str(&format!(
        "  \"manifiesto\": {},\n",
        escapar_json(&rep.manifiesto)
    ));
    out.push_str(&format!("  \"actualizado_en\": {},\n", rep.actualizado_en));
    out.push_str("  \"servicios\": [\n");
    for (idx, s) in rep.servicios.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"nombre\": {},\n", escapar_json(&s.nombre)));
        match s.pid {
            Some(p) => out.push_str(&format!("      \"pid\": {},\n", p)),
            None => out.push_str("      \"pid\": null,\n"),
        }
        out.push_str(&format!("      \"estado\": {},\n", escapar_json(&s.estado)));
        out.push_str(&format!(
            "      \"politica_reinicio\": {},\n",
            escapar_json(&s.politica_reinicio)
        ));
        out.push_str(&format!("      \"reinicios\": {},\n", s.reinicios));
        match s.ultimo_codigo_salida {
            Some(c) => out.push_str(&format!("      \"ultimo_codigo_salida\": {},\n", c)),
            None => out.push_str("      \"ultimo_codigo_salida\": null,\n"),
        }
        match &s.ultimo_error {
            Some(err) => out.push_str(&format!("      \"ultimo_error\": {},\n", escapar_json(err))),
            None => out.push_str("      \"ultimo_error\": null,\n"),
        }
        out.push_str(&format!(
            "      \"salud_tipo\": {},\n",
            escapar_json(&s.salud_tipo)
        ));
        out.push_str(&format!(
            "      \"salud_estado\": {},\n",
            escapar_json(&s.salud_estado)
        ));
        match s.ultima_salud_ok {
            Some(t) => out.push_str(&format!("      \"ultima_salud_ok\": {},\n", t)),
            None => out.push_str("      \"ultima_salud_ok\": null,\n"),
        }
        match s.iniciado_en {
            Some(t) => out.push_str(&format!("      \"iniciado_en\": {},\n", t)),
            None => out.push_str("      \"iniciado_en\": null,\n"),
        }
        out.push_str(&format!(
            "      \"ruta_log\": {}\n",
            escapar_json(&s.ruta_log)
        ));
        if idx + 1 < rep.servicios.len() {
            out.push_str("    },\n");
        } else {
            out.push_str("    }\n");
        }
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

impl JsonVal {
    fn as_obj(&self) -> Option<&BTreeMap<String, JsonVal>> {
        match self {
            JsonVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_i64(&self) -> Option<i64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(a) => Some(a),
            _ => None,
        }
    }
}

struct ParserJson<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ParserJson<'a> {
    fn nuevo(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn saltar_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parsear(&mut self) -> Result<JsonVal, String> {
        self.saltar_ws();
        let val = self.parsear_valor()?;
        self.saltar_ws();
        if self.pos < self.bytes.len() {
            return Err("Contenido inesperado al final de JSON".to_string());
        }
        Ok(val)
    }

    fn parsear_valor(&mut self) -> Result<JsonVal, String> {
        self.saltar_ws();
        let &b = self.bytes.get(self.pos).ok_or("Fin inesperado en JSON")?;
        match b {
            b'{' => self.parsear_obj(),
            b'[' => self.parsear_arr(),
            b'"' => Ok(JsonVal::Str(self.parsear_str()?)),
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(JsonVal::Bool(true))
                } else {
                    Err("Token JSON inválido".to_string())
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(JsonVal::Bool(false))
                } else {
                    Err("Token JSON inválido".to_string())
                }
            }
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(JsonVal::Null)
                } else {
                    Err("Token JSON inválido".to_string())
                }
            }
            b'-' | b'0'..=b'9' => self.parsear_num(),
            _ => Err(format!("Carácter JSON inesperado '{}'", b as char)),
        }
    }

    fn parsear_str(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("Se esperaba '\"'".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or("Escape JSON incompleto")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("Escape \\u incompleto en JSON".to_string());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| "Escape \\u inválido".to_string())?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| "Escape \\u inválido".to_string())?;
                        self.pos += 4;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    otro => return Err(format!("Escape JSON inválido '\\{}'", otro as char)),
                }
            } else {
                let resto = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "UTF-8 inválido en JSON".to_string())?;
                let ch = resto.chars().next().ok_or("Cadena JSON sin cerrar")?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Cadena JSON sin cerrar".to_string())
    }

    fn parsear_num(&mut self) -> Result<JsonVal, String> {
        let inicio = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[inicio..self.pos])
            .map_err(|_| "Número JSON inválido".to_string())?;
        let n: i64 = s
            .parse()
            .map_err(|_| format!("Entero JSON inválido '{}'", s))?;
        Ok(JsonVal::Num(n))
    }

    fn parsear_arr(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.saltar_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            items.push(self.parsear_valor()?);
            self.saltar_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err("Se esperaba ',' o ']' en arreglo JSON".to_string()),
            }
        }
    }

    fn parsear_obj(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.saltar_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.saltar_ws();
            let clave = self.parsear_str()?;
            self.saltar_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("Se esperaba ':' en objeto JSON".to_string());
            }
            self.pos += 1;
            let val = self.parsear_valor()?;
            map.insert(clave, val);
            self.saltar_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err("Se esperaba ',' o '}' en objeto JSON".to_string()),
            }
        }
    }
}

fn deserializar_estado_json(contenido: &str) -> Result<ReporteEstadoSupervisor, String> {
    let raiz = ParserJson::nuevo(contenido).parsear()?;
    let obj = raiz.as_obj().ok_or("estado.json debe ser un objeto JSON")?;

    let supervisor_pid = obj
        .get("supervisor_pid")
        .and_then(|v| v.as_i64())
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let supervisor_activo = obj
        .get("supervisor_activo")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let manifiesto = obj
        .get("manifiesto")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let actualizado_en = obj
        .get("actualizado_en")
        .and_then(|v| v.as_i64())
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0);

    let arr = obj
        .get("servicios")
        .and_then(|v| v.as_arr())
        .ok_or("estado.json carece del arreglo 'servicios'")?;

    let mut servicios = Vec::with_capacity(arr.len());
    for item in arr {
        let m = item
            .as_obj()
            .ok_or("Elemento de 'servicios' en estado.json debe ser un objeto")?;
        let nombre = m
            .get("nombre")
            .and_then(|v| v.as_str())
            .ok_or("Falta 'nombre' en servicio de estado.json")?
            .to_string();
        let pid = m
            .get("pid")
            .and_then(|v| v.as_i64())
            .and_then(|n| u32::try_from(n).ok());
        let estado = m
            .get("estado")
            .and_then(|v| v.as_str())
            .unwrap_or("desconocido")
            .to_string();
        let politica_reinicio = m
            .get("politica_reinicio")
            .and_then(|v| v.as_str())
            .unwrap_or("en_fallo")
            .to_string();
        let reinicios = m
            .get("reinicios")
            .and_then(|v| v.as_i64())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);
        let ultimo_codigo_salida = m
            .get("ultimo_codigo_salida")
            .and_then(|v| v.as_i64())
            .and_then(|n| i32::try_from(n).ok());
        let ultimo_error = m
            .get("ultimo_error")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let salud_tipo = m
            .get("salud_tipo")
            .and_then(|v| v.as_str())
            .unwrap_or("ninguno")
            .to_string();
        let salud_estado = m
            .get("salud_estado")
            .and_then(|v| v.as_str())
            .unwrap_or("sin_configurar")
            .to_string();
        let ultima_salud_ok = m
            .get("ultima_salud_ok")
            .and_then(|v| v.as_i64())
            .and_then(|n| u64::try_from(n).ok());
        let iniciado_en = m
            .get("iniciado_en")
            .and_then(|v| v.as_i64())
            .and_then(|n| u64::try_from(n).ok());
        let ruta_log = m
            .get("ruta_log")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        servicios.push(InfoEstadoServicio {
            nombre,
            pid,
            estado,
            politica_reinicio,
            reinicios,
            ultimo_codigo_salida,
            ultimo_error,
            salud_tipo,
            salud_estado,
            ultima_salud_ok,
            iniciado_en,
            ruta_log,
        });
    }

    Ok(ReporteEstadoSupervisor {
        supervisor_pid,
        supervisor_activo,
        manifiesto,
        actualizado_en,
        servicios,
    })
}

fn escribir_estado_atomico(
    dir_estado: &Path,
    ruta_manifiesto: &Path,
    supervisor_activo: bool,
    servicios: &[ServicioSupervisado],
) -> Result<(), String> {
    let rep = ReporteEstadoSupervisor {
        supervisor_pid: std::process::id(),
        supervisor_activo,
        manifiesto: ruta_manifiesto.display().to_string(),
        actualizado_en: ahora_unix_seg(),
        servicios: servicios.iter().map(|s| s.info_estado()).collect(),
    };
    let json = serializar_estado_json(&rep);
    escribir_atomico(&dir_estado.join("estado.json"), json.as_bytes())
}

fn leer_pid_supervisor(dir_estado: &Path) -> Option<u32> {
    let ruta = dir_estado.join("supervisor.pid");
    let txt = fs::read_to_string(ruta).ok()?;
    txt.trim().parse::<u32>().ok()
}

/// Lee `estado.json` y verifica en vivo los PIDs del supervisor y de cada hijo.
pub fn leer_estado(dir_estado: &Path) -> Result<ReporteEstadoSupervisor, String> {
    let ruta_estado = dir_estado.join("estado.json");
    if !ruta_estado.is_file() {
        return Err(format!(
            "No existe '{}' (el supervisor no ha sido iniciado en este directorio)",
            ruta_estado.display()
        ));
    }
    let contenido = fs::read_to_string(&ruta_estado)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta_estado.display(), e))?;
    let mut rep = deserializar_estado_json(&contenido)?;

    let pid_archivo = leer_pid_supervisor(dir_estado);
    let sup_pid_real = pid_archivo.unwrap_or(rep.supervisor_pid);
    rep.supervisor_pid = sup_pid_real;
    rep.supervisor_activo = pid_archivo.is_some() && proceso_vivo(sup_pid_real);

    for srv in &mut rep.servicios {
        if let Some(p) = srv.pid {
            if !proceso_vivo(p)
                && matches!(
                    srv.estado.as_str(),
                    "activo" | "arrancando" | "esperando_dependencia"
                )
            {
                srv.estado = "caido".to_string();
                srv.pid = None;
            }
        } else if !rep.supervisor_activo
            && matches!(srv.estado.as_str(), "activo" | "esperando_dependencia")
        {
            srv.estado = "caido".to_string();
        }
    }

    Ok(rep)
}

/// Envía un comando atómico al buzón `control.cmd` del supervisor activo.
pub fn enviar_comando_control(dir_estado: &Path, comando: &str) -> Result<(), String> {
    let sup_pid = leer_pid_supervisor(dir_estado).ok_or_else(|| {
        format!(
            "No hay supervisor activo (falta '{}/supervisor.pid')",
            dir_estado.display()
        )
    })?;
    if !proceso_vivo(sup_pid) {
        return Err(format!(
            "El supervisor (PID {}) ya no está activo en '{}'",
            sup_pid,
            dir_estado.display()
        ));
    }

    let ruta_cmd = dir_estado.join("control.cmd");
    // Esperar brevemente si el supervisor aún no ha recogido el comando anterior
    let limite = Instant::now() + Duration::from_millis(250);
    while ruta_cmd.exists() && Instant::now() < limite {
        thread::sleep(Duration::from_millis(10));
    }

    let mut payload = if ruta_cmd.exists() {
        fs::read_to_string(&ruta_cmd).unwrap_or_default()
    } else {
        String::new()
    };
    if !payload.is_empty() && !payload.ends_with('\n') {
        payload.push('\n');
    }
    payload.push_str(comando.trim());
    payload.push('\n');

    escribir_atomico(&ruta_cmd, payload.as_bytes())
}

fn recoger_comandos_control(dir_estado: &Path) -> Vec<String> {
    let ruta_cmd = dir_estado.join("control.cmd");
    if !ruta_cmd.exists() {
        return Vec::new();
    }
    let seq = CONTADOR_TMP.fetch_add(1, Ordering::Relaxed);
    let procesando = dir_estado.join(format!(".control.cmd.proc.{}.{}", std::process::id(), seq));
    if fs::rename(&ruta_cmd, &procesando).is_err() {
        return Vec::new();
    }
    let contenido = fs::read_to_string(&procesando).unwrap_or_default();
    let _ = fs::remove_file(&procesando);
    contenido
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

pub fn dir_estado_desde_raiz(raiz_proyecto: &Path, override_dir: Option<&Path>) -> PathBuf {
    match override_dir {
        Some(p) => p.to_path_buf(),
        None => raiz_proyecto.join(".lux").join("servicios"),
    }
}

struct EstadoDepSnapshot {
    estado: String,
    salud_estado: String,
    tiene_proceso: bool,
    tiene_chequeo: bool,
    arrancado: Option<Instant>,
}

fn capturar_snapshots_servicios(
    servicios: &[ServicioSupervisado],
) -> BTreeMap<String, EstadoDepSnapshot> {
    servicios
        .iter()
        .map(|s| {
            (
                s.cfg.nombre.clone(),
                EstadoDepSnapshot {
                    estado: s.estado.clone(),
                    salud_estado: s.salud_estado.clone(),
                    tiene_proceso: s.proceso.is_some(),
                    tiene_chequeo: s.cfg.chequeo_salud().is_some(),
                    arrancado: s.proceso.as_ref().map(|p| p.arrancado),
                },
            )
        })
        .collect()
}

fn iniciar_o_esperar_dependencias(
    srv: &mut ServicioSupervisado,
    ruta_manifiesto: &Path,
    raiz_proyecto: &Path,
    ejecutable: &Path,
    gracia_salud_ms: u64,
    forzar_recompilar: bool,
) {
    if srv.cfg.depende_de.is_empty() {
        let _ = lanzar_servicio(
            srv,
            ruta_manifiesto,
            raiz_proyecto,
            ejecutable,
            gracia_salud_ms,
            forzar_recompilar,
        );
    } else {
        srv.estado = "esperando_dependencia".to_string();
        srv.espera_dependencia_desde = None;
        srv.proximo_reinicio = None;
        srv.proximo_sondeo_arranque = None;
        srv.forzar_recompilar_pendiente = forzar_recompilar;
        srv.registrar_log(&format!(
            "[supervisor] Servicio '{}' esperando dependencias: {}",
            srv.cfg.nombre,
            srv.cfg.depende_de.join(", ")
        ));
    }
}

fn evaluar_dependencias_pendientes(
    servicios: &mut [ServicioSupervisado],
    ruta_man_abs: &Path,
    raiz_proyecto: &Path,
    ejecutable: &Path,
    gracia_salud_ms: u64,
    ahora: Instant,
) -> (bool, BTreeSet<String>) {
    let snapshots = capturar_snapshots_servicios(servicios);
    let mut estado_cambiado = false;
    let mut dependencias_esperadas = BTreeSet::new();

    for srv in servicios.iter_mut() {
        if srv.estado != "esperando_dependencia" || srv.detenido_manualmente {
            continue;
        }
        let mut fallo_dep: Option<String> = None;
        let mut pendientes: Vec<String> = Vec::new();
        let mut alguna_esperando_su_propia_dep = false;

        for dep_nombre in &srv.cfg.depende_de {
            let Some(snap) = snapshots.get(dep_nombre) else {
                fallo_dep = Some(format!(
                    "La dependencia '{}' no está supervisada",
                    dep_nombre
                ));
                break;
            };
            if matches!(snap.estado.as_str(), "rechazado" | "fallido" | "detenido") {
                fallo_dep = Some(format!(
                    "La dependencia '{}' terminó en estado '{}'",
                    dep_nombre, snap.estado
                ));
                break;
            }
            if snap.estado == "esperando_dependencia" {
                alguna_esperando_su_propia_dep = true;
                pendientes.push(dep_nombre.clone());
                continue;
            }
            let listo = if snap.tiene_chequeo {
                snap.tiene_proceso && snap.salud_estado == "saludable"
            } else {
                snap.tiene_proceso
                    && snap.estado == "activo"
                    && snap.arrancado.is_some_and(|t| {
                        ahora.saturating_duration_since(t) >= Duration::from_millis(gracia_salud_ms)
                    })
            };
            if !listo {
                pendientes.push(dep_nombre.clone());
            }
        }

        if let Some(motivo) = fallo_dep {
            srv.estado = "fallido".to_string();
            srv.espera_dependencia_desde = None;
            srv.ultimo_error = Some(motivo.clone());
            srv.registrar_log(&format!(
                "[supervisor] No se pudo iniciar '{}': {}",
                srv.cfg.nombre, motivo
            ));
            estado_cambiado = true;
            continue;
        }

        if pendientes.is_empty() {
            let recomp = srv.forzar_recompilar_pendiente;
            srv.registrar_log(&format!(
                "[supervisor] Dependencias listas para '{}', iniciando...",
                srv.cfg.nombre
            ));
            let _ = lanzar_servicio(
                srv,
                ruta_man_abs,
                raiz_proyecto,
                ejecutable,
                gracia_salud_ms,
                recomp,
            );
            estado_cambiado = true;
            continue;
        }

        if !alguna_esperando_su_propia_dep {
            let desde = *srv.espera_dependencia_desde.get_or_insert(ahora);
            if ahora.saturating_duration_since(desde)
                >= Duration::from_millis(srv.cfg.espera_dependencia_ms)
            {
                let detalle: Vec<String> = pendientes
                    .iter()
                    .map(|d| match snapshots.get(d) {
                        Some(s) => format!("{}(estado={}, salud={})", d, s.estado, s.salud_estado),
                        None => d.clone(),
                    })
                    .collect();
                let msg = format!(
                    "Tiempo agotado ({}ms) esperando dependencias de '{}': {}",
                    srv.cfg.espera_dependencia_ms,
                    srv.cfg.nombre,
                    detalle.join(", ")
                );
                srv.estado = "fallido".to_string();
                srv.espera_dependencia_desde = None;
                srv.ultimo_error = Some(msg.clone());
                srv.registrar_log(&format!("[supervisor] {}", msg));
                estado_cambiado = true;
                continue;
            }
        }

        for p in pendientes {
            dependencias_esperadas.insert(p);
        }
    }

    (estado_cambiado, dependencias_esperadas)
}

/// Ejecuta el bucle principal del supervisor nativo en primer plano.
pub fn ejecutar_supervisor(ruta_manifiesto: &Path, cfg: &ConfigSupervisor) -> Result<(), String> {
    let (manifiesto_inicial, ruta_man_abs) =
        manifiesto::cargar_manifiesto_desde_archivo(ruta_manifiesto)?;
    let raiz_proyecto = raiz_desde_manifiesto(&ruta_man_abs);
    let dir_estado = dir_estado_desde_raiz(&raiz_proyecto, cfg.dir_estado.as_deref());
    fs::create_dir_all(dir_estado.join("logs")).map_err(|e| {
        format!(
            "No se pudo crear directorio de estado '{}': {}",
            dir_estado.display(),
            e
        )
    })?;

    if let Some(pid_existente) = leer_pid_supervisor(&dir_estado) {
        if pid_existente != std::process::id() && proceso_vivo(pid_existente) {
            return Err(format!(
                "Ya existe un supervisor activo (PID {}) en '{}'",
                pid_existente,
                dir_estado.display()
            ));
        }
    }

    let ejecutable = match &cfg.ejecutable {
        Some(p) => p.clone(),
        None => std::env::current_exe()
            .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?,
    };

    let servicios_resueltos =
        resolver_servicios_manifiesto(&manifiesto_inicial, &ruta_man_abs, &cfg.solo_servicios)?;

    let mut servicios: Vec<ServicioSupervisado> = Vec::with_capacity(servicios_resueltos.len());
    for srv_res in servicios_resueltos {
        servicios.push(ServicioSupervisado::nuevo(
            srv_res,
            &dir_estado,
            cfg.max_log_bytes,
            cfg.max_respaldos_log,
        )?);
    }

    #[cfg(unix)]
    let _guardia_senales = GuardiaSenales::instalar()?;

    let ruta_pid = dir_estado.join("supervisor.pid");
    escribir_atomico(&ruta_pid, format!("{}\n", std::process::id()).as_bytes())?;

    // Limpiar control.cmd residual de una ejecución previa muerta
    let _ = fs::remove_file(dir_estado.join("control.cmd"));

    for srv in &mut servicios {
        iniciar_o_esperar_dependencias(
            srv,
            &ruta_man_abs,
            &raiz_proyecto,
            &ejecutable,
            cfg.gracia_salud_ms,
            false,
        );
    }
    escribir_estado_atomico(&dir_estado, &ruta_man_abs, true, &servicios)?;

    type RespuestaSalud = (String, u64, bool, Result<(), String>);
    let (tx_salud, rx_salud): (Sender<RespuestaSalud>, Receiver<RespuestaSalud>) = mpsc::channel();

    let mut terminar = false;
    while !terminar {
        if let Some(ref flag) = cfg.bandera_parada {
            if flag.load(Ordering::SeqCst) {
                terminar = true;
            }
        }
        #[cfg(unix)]
        if SENAL_TERMINAR.load(Ordering::SeqCst) {
            terminar = true;
        }
        if terminar {
            break;
        }

        let mut estado_cambiado = false;
        let mut solicitar_recarga = false;

        #[cfg(unix)]
        if SENAL_RECARGAR.swap(false, Ordering::SeqCst) {
            solicitar_recarga = true;
        }

        // 1. Procesar buzón control.cmd
        let comandos = recoger_comandos_control(&dir_estado);
        for cmd in comandos {
            if cmd == "detener" {
                terminar = true;
                break;
            } else if let Some(nombre) = cmd.strip_prefix("detener:") {
                if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                    srv.detenido_manualmente = true;
                    srv.proximo_reinicio = None;
                    srv.espera_dependencia_desde = None;
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Deteniendo servicio '{}' por comando",
                            nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                    srv.estado = "detenido".to_string();
                    estado_cambiado = true;
                }
            } else if cmd == "reiniciar" {
                for srv in servicios.iter_mut().rev() {
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Reiniciando servicio '{}' por comando",
                            srv.cfg.nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                }
                for srv in &mut servicios {
                    srv.backoff_actual_ms = 0;
                    srv.ultimo_error = None;
                    srv.detenido_manualmente = false;
                    srv.reinicios = srv.reinicios.saturating_add(1);
                    iniciar_o_esperar_dependencias(
                        srv,
                        &ruta_man_abs,
                        &raiz_proyecto,
                        &ejecutable,
                        cfg.gracia_salud_ms,
                        false,
                    );
                    estado_cambiado = true;
                }
            } else if let Some(nombre) = cmd.strip_prefix("reiniciar:") {
                if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Reiniciando servicio '{}' por comando",
                            nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                    srv.backoff_actual_ms = 0;
                    srv.ultimo_error = None;
                    srv.detenido_manualmente = false;
                    srv.reinicios = srv.reinicios.saturating_add(1);
                    iniciar_o_esperar_dependencias(
                        srv,
                        &ruta_man_abs,
                        &raiz_proyecto,
                        &ejecutable,
                        cfg.gracia_salud_ms,
                        false,
                    );
                    estado_cambiado = true;
                }
            } else if cmd == "recargar" {
                solicitar_recarga = true;
            }
        }

        if terminar {
            break;
        }

        // 2. Recarga en caliente (SIGHUP o control.cmd recargar)
        if solicitar_recarga {
            match manifiesto::cargar_manifiesto_desde_archivo(&ruta_man_abs).and_then(|(m, r)| {
                resolver_servicios_manifiesto(&m, &r, &cfg.solo_servicios).map(|lista| (r, lista))
            }) {
                Ok((nueva_ruta_abs, nuevos)) => {
                    let nombres_nuevos: BTreeSet<String> =
                        nuevos.iter().map(|s| s.nombre.clone()).collect();

                    // Detener y eliminar servicios que ya no están (en orden inverso al topológico)
                    for i in (0..servicios.len()).rev() {
                        if !nombres_nuevos.contains(&servicios[i].cfg.nombre) {
                            let mut eliminado = servicios.remove(i);
                            if let Some(mut proc) = eliminado.proceso.take() {
                                eliminado.registrar_log(&format!(
                                    "[supervisor] Servicio '{}' eliminado en recarga, deteniendo...",
                                    eliminado.cfg.nombre
                                ));
                                detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                            }
                            estado_cambiado = true;
                        }
                    }

                    // Reconstruir lista en el nuevo orden topológico, preservando intactos los sin cambios
                    let mut existentes_por_nombre: BTreeMap<String, ServicioSupervisado> =
                        servicios
                            .drain(..)
                            .map(|s| (s.cfg.nombre.clone(), s))
                            .collect();

                    for nuevo_cfg in nuevos {
                        if let Some(mut existente) = existentes_por_nombre.remove(&nuevo_cfg.nombre)
                        {
                            if existente.cfg.huella == nuevo_cfg.huella {
                                servicios.push(existente);
                                continue;
                            }
                            existente.registrar_log(&format!(
                                "[supervisor] Configuración/código de '{}' modificado, recargando...",
                                nuevo_cfg.nombre
                            ));
                            if let Some(mut proc) = existente.proceso.take() {
                                detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                            }
                            existente.cfg = nuevo_cfg;
                            existente.salud_tipo = existente.cfg.salud_tipo_str().to_string();
                            existente.backoff_actual_ms = 0;
                            existente.ultimo_error = None;
                            existente.detenido_manualmente = false;
                            iniciar_o_esperar_dependencias(
                                &mut existente,
                                &nueva_ruta_abs,
                                &raiz_proyecto,
                                &ejecutable,
                                cfg.gracia_salud_ms,
                                true,
                            );
                            servicios.push(existente);
                            estado_cambiado = true;
                        } else {
                            let mut nuevo_srv = ServicioSupervisado::nuevo(
                                nuevo_cfg,
                                &dir_estado,
                                cfg.max_log_bytes,
                                cfg.max_respaldos_log,
                            )?;
                            iniciar_o_esperar_dependencias(
                                &mut nuevo_srv,
                                &nueva_ruta_abs,
                                &raiz_proyecto,
                                &ejecutable,
                                cfg.gracia_salud_ms,
                                false,
                            );
                            servicios.push(nuevo_srv);
                            estado_cambiado = true;
                        }
                    }
                }
                Err(err_recarga) => {
                    for srv in &servicios {
                        srv.registrar_log(&format!(
                            "[supervisor] Error al recargar manifiesto (se mantiene configuración actual): {}",
                            err_recarga
                        ));
                    }
                }
            }
        }

        // 3. Procesar resultados de healthchecks (HTTP, TCP, latido)
        while let Ok((nombre, gen, es_sondeo_arranque, res_salud)) = rx_salud.try_recv() {
            if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                if srv.generacion != gen {
                    continue;
                }
                srv.salud_en_progreso = false;
                match res_salud {
                    Ok(()) => {
                        srv.fallos_salud_consecutivos = 0;
                        srv.proximo_sondeo_arranque = None;
                        srv.proximo_chequeo_salud =
                            Some(Instant::now() + Duration::from_millis(srv.cfg.intervalo_ms));
                        if srv.salud_estado != "saludable" {
                            srv.salud_estado = "saludable".to_string();
                            estado_cambiado = true;
                        }
                        if srv.ultimo_error.is_some() {
                            srv.ultimo_error = None;
                            estado_cambiado = true;
                        }
                        srv.ultima_salud_ok = Some(ahora_unix_seg());
                    }
                    Err(motivo) => {
                        if es_sondeo_arranque {
                            srv.proximo_sondeo_arranque =
                                Some(Instant::now() + Duration::from_millis(40));
                            continue;
                        }
                        srv.proximo_chequeo_salud =
                            Some(Instant::now() + Duration::from_millis(srv.cfg.intervalo_ms));
                        srv.fallos_salud_consecutivos =
                            srv.fallos_salud_consecutivos.saturating_add(1);
                        srv.ultimo_error = Some(format!(
                            "Healthcheck fallido ({}/{}): {}",
                            srv.fallos_salud_consecutivos, cfg.max_fallos_salud, motivo
                        ));
                        srv.registrar_log(&format!(
                            "[supervisor] Healthcheck ({}) de '{}' falló ({}/{}): {}",
                            srv.salud_tipo,
                            srv.cfg.nombre,
                            srv.fallos_salud_consecutivos,
                            cfg.max_fallos_salud,
                            motivo
                        ));
                        if srv.fallos_salud_consecutivos >= cfg.max_fallos_salud {
                            srv.salud_estado = "no_saludable".to_string();
                            srv.registrar_log(&format!(
                                "[supervisor] Máximo de fallos de salud alcanzado en '{}', reiniciando...",
                                srv.cfg.nombre
                            ));
                            if let Some(mut proc) = srv.proceso.take() {
                                detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                            }
                            let espera = calcular_siguiente_backoff(
                                srv.backoff_actual_ms,
                                cfg.backoff_inicial_ms,
                                cfg.max_backoff_ms,
                            );
                            srv.backoff_actual_ms = espera;
                            srv.estado = "esperando_reinicio".to_string();
                            srv.proximo_reinicio =
                                Some(Instant::now() + Duration::from_millis(espera));
                        } else {
                            srv.salud_estado = "degradado".to_string();
                        }
                        estado_cambiado = true;
                    }
                }
            }
        }

        // 4. Evaluar servicios en espera de dependencias (depende_de)
        let ahora = Instant::now();
        let (cambio_deps, dependencias_esperadas) = evaluar_dependencias_pendientes(
            &mut servicios,
            &ruta_man_abs,
            &raiz_proyecto,
            &ejecutable,
            cfg.gracia_salud_ms,
            ahora,
        );
        if cambio_deps {
            estado_cambiado = true;
        }

        // 5. Supervisar hijos activos, salud y reinicios con backoff
        let ahora = Instant::now();
        for srv in &mut servicios {
            if let Some(mut proc) = srv.proceso.take() {
                match proc.child.try_wait() {
                    Ok(Some(status)) => {
                        for h in proc.hilos_log.drain(..) {
                            let _ = h.join();
                        }
                        let duracion_vida = ahora.saturating_duration_since(proc.arrancado);
                        let codigo = status.code();
                        let exito = status.success();
                        srv.ultimo_codigo_salida = codigo;

                        if duracion_vida >= Duration::from_millis(cfg.umbral_estable_ms) {
                            srv.backoff_actual_ms = 0;
                        }

                        if !exito {
                            srv.ultimo_error = Some(match codigo {
                                Some(c) => format!("Proceso finalizó con código {}", c),
                                None => "Proceso terminado por señal".to_string(),
                            });
                        }

                        srv.registrar_log(&format!(
                            "[supervisor] Servicio '{}' terminó (PID={}, código={:?})",
                            srv.cfg.nombre, proc.pid, codigo
                        ));

                        let debe_reiniciar = if srv.detenido_manualmente {
                            false
                        } else {
                            match srv.cfg.politica_reinicio {
                                PoliticaReinicioServicio::Siempre => true,
                                PoliticaReinicioServicio::EnFallo => !exito,
                                PoliticaReinicioServicio::Nunca => false,
                            }
                        };

                        if debe_reiniciar {
                            let espera = calcular_siguiente_backoff(
                                srv.backoff_actual_ms,
                                cfg.backoff_inicial_ms,
                                cfg.max_backoff_ms,
                            );
                            srv.backoff_actual_ms = espera;
                            srv.estado = "esperando_reinicio".to_string();
                            srv.proximo_reinicio = Some(ahora + Duration::from_millis(espera));
                            srv.registrar_log(&format!(
                                "[supervisor] Programado reinicio #{} de '{}' en {}ms",
                                srv.reinicios + 1,
                                srv.cfg.nombre,
                                espera
                            ));
                        } else if exito || srv.detenido_manualmente {
                            srv.estado = "detenido".to_string();
                            srv.proximo_reinicio = None;
                        } else {
                            srv.estado = "fallido".to_string();
                            srv.proximo_reinicio = None;
                        }
                        estado_cambiado = true;
                    }
                    Ok(None) => {
                        // Sigue vivo
                        if srv.backoff_actual_ms > 0
                            && ahora.saturating_duration_since(proc.arrancado)
                                >= Duration::from_millis(cfg.umbral_estable_ms)
                        {
                            srv.backoff_actual_ms = 0;
                        }

                        if let Some(chequeo) = srv.cfg.chequeo_salud() {
                            let esperando_dep = dependencias_esperadas.contains(&srv.cfg.nombre)
                                && srv.salud_estado != "saludable";
                            let gracia_efectiva =
                                srv.cfg.gracia_inicio_ms.unwrap_or(cfg.gracia_salud_ms);
                            let toca_liveness =
                                srv.proximo_chequeo_salud.is_some_and(|p| ahora >= p)
                                    && ahora.saturating_duration_since(proc.arrancado)
                                        >= Duration::from_millis(gracia_efectiva);
                            let toca_sondeo_arranque = esperando_dep
                                && srv.proximo_sondeo_arranque.is_none_or(|p| ahora >= p);

                            if !srv.salud_en_progreso && (toca_liveness || toca_sondeo_arranque) {
                                let es_liveness = toca_liveness;
                                srv.salud_en_progreso = true;
                                if !es_liveness {
                                    srv.proximo_sondeo_arranque =
                                        Some(ahora + Duration::from_millis(40));
                                }
                                let nombre_clon = srv.cfg.nombre.clone();
                                let gen = srv.generacion;
                                let tx = tx_salud.clone();
                                let timeout = Duration::from_millis(cfg.timeout_salud_ms);
                                thread::spawn(move || {
                                    let res = ejecutar_chequeo_salud(&chequeo, timeout);
                                    let _ = tx.send((nombre_clon, gen, !es_liveness, res));
                                });
                            }
                        }

                        srv.proceso = Some(proc);
                    }
                    Err(e) => {
                        srv.ultimo_error = Some(format!("Error esperando proceso: {}", e));
                        srv.estado = "fallido".to_string();
                        estado_cambiado = true;
                    }
                }
            } else if let Some(prox) = srv.proximo_reinicio {
                if ahora >= prox && !srv.detenido_manualmente {
                    srv.proximo_reinicio = None;
                    srv.reinicios = srv.reinicios.saturating_add(1);
                    let _ = lanzar_servicio(
                        srv,
                        &ruta_man_abs,
                        &raiz_proyecto,
                        &ejecutable,
                        cfg.gracia_salud_ms,
                        false,
                    );
                    estado_cambiado = true;
                }
            }
        }

        if estado_cambiado {
            escribir_estado_atomico(&dir_estado, &ruta_man_abs, true, &servicios)?;
        }

        thread::sleep(Duration::from_millis(cfg.intervalo_bucle_ms.max(5)));
    }

    // Apagado ordenado de todos los hijos en orden inverso al topológico
    for srv in servicios.iter_mut().rev() {
        if let Some(mut proc) = srv.proceso.take() {
            srv.registrar_log(&format!(
                "[supervisor] Apagado ordenado de '{}'",
                srv.cfg.nombre
            ));
            detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
        }
        if srv.estado != "fallido" && srv.estado != "rechazado" {
            srv.estado = "detenido".to_string();
        }
    }
    escribir_estado_atomico(&dir_estado, &ruta_man_abs, false, &servicios)?;
    let _ = fs::remove_file(&ruta_pid);
    Ok(())
}

/// Relanza el supervisor en segundo plano (`setsid`), espera a que `supervisor.pid` esté activo e imprime info.
pub fn iniciar_segundo_plano(
    ruta_manifiesto: &Path,
    cfg: &ConfigSupervisor,
) -> Result<u32, String> {
    let (manifiesto, ruta_man_abs) = manifiesto::cargar_manifiesto_desde_archivo(ruta_manifiesto)?;
    let _ = resolver_servicios_manifiesto(&manifiesto, &ruta_man_abs, &cfg.solo_servicios)?;

    let raiz_proyecto = raiz_desde_manifiesto(&ruta_man_abs);
    let dir_estado = dir_estado_desde_raiz(&raiz_proyecto, cfg.dir_estado.as_deref());
    if let Some(pid_existente) = leer_pid_supervisor(&dir_estado) {
        if proceso_vivo(pid_existente) {
            return Err(format!(
                "Ya existe un supervisor activo (PID {}) en '{}'",
                pid_existente,
                dir_estado.display()
            ));
        }
    }

    let logs_dir = dir_estado.join("logs");
    fs::create_dir_all(&logs_dir).map_err(|e| {
        format!(
            "No se pudo crear directorio de logs '{}': {}",
            logs_dir.display(),
            e
        )
    })?;
    let ruta_sup_log = logs_dir.join("supervisor.log");
    let archivo_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ruta_sup_log)
        .map_err(|e| {
            format!(
                "No se pudo abrir log del supervisor '{}': {}",
                ruta_sup_log.display(),
                e
            )
        })?;
    let archivo_err = archivo_log
        .try_clone()
        .map_err(|e| format!("No se pudo duplicar descriptor de log: {}", e))?;

    let ejecutable = match &cfg.ejecutable {
        Some(p) => p.clone(),
        None => std::env::current_exe()
            .map_err(|e| format!("No se pudo resolver std::env::current_exe(): {}", e))?,
    };

    let mut cmd = Command::new(&ejecutable);
    cmd.arg("servicio")
        .arg("iniciar")
        .arg("--manifiesto")
        .arg(&ruta_man_abs)
        .arg("--dir-estado")
        .arg(&dir_estado)
        .arg("--max-log-bytes")
        .arg(cfg.max_log_bytes.to_string());
    if !cfg.solo_servicios.is_empty() {
        cmd.arg("--solo").arg(cfg.solo_servicios.join(","));
    }
    cmd.current_dir(&raiz_proyecto)
        .stdin(Stdio::null())
        .stdout(Stdio::from(archivo_log))
        .stderr(Stdio::from(archivo_err));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: el closure no captura estado y solo invoca libc::setsid() y last_os_error() (async-signal-safe).
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("No se pudo iniciar supervisor en segundo plano: {}", e))?;
    let pid_esperado = child.id();

    let limite = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(pid_archivo) = leer_pid_supervisor(&dir_estado) {
            if pid_archivo == pid_esperado && proceso_vivo(pid_archivo) {
                return Ok(pid_archivo);
            }
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                return Err(format!(
                    "El supervisor en segundo plano finalizó prematuramente ({}). Revisa '{}'",
                    st,
                    ruta_sup_log.display()
                ));
            }
            Ok(None) => {}
            Err(e) => {
                return Err(format!("Error esperando arranque en segundo plano: {}", e));
            }
        }
        if Instant::now() >= limite {
            return Err(format!(
                "Tiempo agotado esperando '{}'/supervisor.pid. Revisa '{}'",
                dir_estado.display(),
                ruta_sup_log.display()
            ));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

/// Detiene globalmente el supervisor o un servicio concreto y espera confirmación.
pub fn detener_control(
    dir_estado: &Path,
    servicio: Option<&str>,
    timeout_ms: u64,
) -> Result<(), String> {
    if let Some(nombre) = servicio {
        validar_nombre_servicio(nombre)?;
        enviar_comando_control(dir_estado, &format!("detener:{}", nombre))?;
        let limite = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if let Ok(rep) = leer_estado(dir_estado) {
                if let Some(srv) = rep.servicios.iter().find(|s| s.nombre == nombre) {
                    if !matches!(
                        srv.estado.as_str(),
                        "activo" | "arrancando" | "esperando_dependencia" | "esperando_reinicio"
                    ) {
                        return Ok(());
                    }
                } else {
                    return Err(format!(
                        "El servicio '{}' no está gestionado por el supervisor",
                        nombre
                    ));
                }
            }
            if Instant::now() >= limite {
                return Err(format!(
                    "Tiempo agotado esperando detención del servicio '{}'",
                    nombre
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    } else {
        let Some(sup_pid) = leer_pid_supervisor(dir_estado) else {
            return Err(format!(
                "No hay supervisor activo (falta '{}/supervisor.pid')",
                dir_estado.display()
            ));
        };
        if !proceso_vivo(sup_pid) {
            let _ = fs::remove_file(dir_estado.join("supervisor.pid"));
            return Ok(());
        }

        let _ = enviar_comando_control(dir_estado, "detener");
        #[cfg(unix)]
        enviar_sigterm_proceso(sup_pid, false);

        let limite = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let pid_existe = leer_pid_supervisor(dir_estado).is_some();
            if !pid_existe && !proceso_vivo(sup_pid) {
                return Ok(());
            }
            if !proceso_vivo(sup_pid) {
                let _ = fs::remove_file(dir_estado.join("supervisor.pid"));
                return Ok(());
            }
            if Instant::now() >= limite {
                return Err(format!(
                    "Tiempo agotado esperando detención limpia del supervisor (PID {})",
                    sup_pid
                ));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

fn resolver_manifiesto_cli(manifiesto_cli: Option<&str>) -> Result<PathBuf, String> {
    match manifiesto_cli {
        Some(r) => {
            let p = PathBuf::from(r);
            if p.is_file() {
                Ok(p)
            } else {
                Err(format!("No se encontró el archivo de manifiesto '{}'", r))
            }
        }
        None => manifiesto::buscar_manifiesto(Path::new(".")).ok_or_else(|| {
            "No se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)"
                .to_string()
        }),
    }
}

fn resolver_dir_estado_cli(
    manifiesto_cli: Option<&str>,
    dir_estado_cli: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(d) = dir_estado_cli {
        return Ok(PathBuf::from(d));
    }
    if let Some(m) = manifiesto_cli {
        let p = PathBuf::from(m);
        let abs = fs::canonicalize(&p).unwrap_or(p);
        return Ok(dir_estado_desde_raiz(&raiz_desde_manifiesto(&abs), None));
    }
    if let Some(m) = manifiesto::buscar_manifiesto(Path::new(".")) {
        let abs = fs::canonicalize(&m).unwrap_or(m);
        return Ok(dir_estado_desde_raiz(&raiz_desde_manifiesto(&abs), None));
    }
    let local = PathBuf::from(".lux").join("servicios");
    if local.exists() {
        return Ok(local);
    }
    Err(
        "No se encontró 'lux.toml' ni '.lux/servicios' (usa --manifiesto <ruta> o --dir-estado <ruta>)"
            .to_string(),
    )
}

fn imprimir_tabla_estado(rep: &ReporteEstadoSupervisor) {
    let estado_sup = if rep.supervisor_activo {
        "activo"
    } else {
        "inactivo"
    };
    println!(
        "Supervisor PID: {} ({}) | Manifiesto: {}",
        rep.supervisor_pid, estado_sup, rep.manifiesto
    );
    if rep.servicios.is_empty() {
        println!("(sin servicios registrados)");
        return;
    }
    println!(
        "{:<18} {:<8} {:<19} {:<10} {:<9} {:<8} {:<14} ERROR",
        "SERVICIO", "PID", "ESTADO", "POLÍTICA", "REINICIOS", "CHEQUEO", "SALUD"
    );
    for s in &rep.servicios {
        let pid_txt = s
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());
        let err_txt = s.ultimo_error.as_deref().unwrap_or("-");
        println!(
            "{:<18} {:<8} {:<19} {:<10} {:<9} {:<8} {:<14} {}",
            s.nombre,
            pid_txt,
            s.estado,
            s.politica_reinicio,
            s.reinicios,
            s.salud_tipo,
            s.salud_estado,
            err_txt
        );
    }
}

fn mostrar_ayuda_servicio() {
    println!(
        "Uso: lux servicio <subcomando> [opciones]\n\n\
         Subcomandos:\n\
           iniciar   [--manifiesto <ruta>] [--dir-estado <ruta>] [--solo <s1,s2>] [--segundo-plano] [--max-log-bytes N]\n\
           estado    [--manifiesto <ruta>] [--dir-estado <ruta>] [--json]\n\
           detener   [--manifiesto <ruta>] [--dir-estado <ruta>] [--servicio <nombre>]\n\
           reiniciar [--manifiesto <ruta>] [--dir-estado <ruta>] [--servicio <nombre>]\n\
           recargar  [--manifiesto <ruta>] [--dir-estado <ruta>]\n\
           logs      <nombre> [--lineas N] [--seguir | -f] [--manifiesto <ruta>] [--dir-estado <ruta>]"
    );
}

/// Punto de entrada CLI para `lux servicio ...`.
pub fn ejecutar_cli_servicio(args: &[String]) -> Result<(), String> {
    let Some(subcmd) = args.first().map(|s| s.as_str()) else {
        mostrar_ayuda_servicio();
        return Err("Falta el subcomando de 'lux servicio' (iniciar, estado, detener, reiniciar, recargar, logs)".to_string());
    };
    if matches!(subcmd, "--ayuda" | "-h" | "ayuda") {
        mostrar_ayuda_servicio();
        return Ok(());
    }

    let mut manifiesto_cli: Option<String> = None;
    let mut dir_estado_cli: Option<String> = None;
    let mut solo_servicios: Vec<String> = Vec::new();
    let mut segundo_plano = false;
    let mut servicio_obj: Option<String> = None;
    let mut en_json = false;
    let mut seguir = false;
    let mut lineas = DEFAULT_LINEAS_LOGS;
    let mut max_log_bytes = DEFAULT_MAX_LOG_BYTES;
    let mut posicionales: Vec<String> = Vec::new();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--manifiesto" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta tras --manifiesto")?;
                manifiesto_cli = Some(val);
                i += 2;
            }
            "--dir-estado" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta tras --dir-estado")?;
                dir_estado_cli = Some(val);
                i += 2;
            }
            "--solo" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el nombre de servicio tras --solo")?;
                for parte in val.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    solo_servicios.push(parte.to_string());
                }
                i += 2;
            }
            "--segundo-plano" => {
                segundo_plano = true;
                i += 1;
            }
            "--servicio" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el nombre tras --servicio")?;
                servicio_obj = Some(val);
                i += 2;
            }
            "--json" => {
                en_json = true;
                i += 1;
            }
            "--seguir" | "-f" => {
                seguir = true;
                i += 1;
            }
            "--lineas" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el número de líneas tras --lineas")?;
                lineas = val
                    .parse()
                    .map_err(|_| format!("Valor inválido para --lineas: '{}'", val))?;
                i += 2;
            }
            "--max-log-bytes" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el tamaño en bytes tras --max-log-bytes")?;
                let bytes: u64 = val
                    .parse()
                    .map_err(|_| format!("Valor inválido para --max-log-bytes: '{}'", val))?;
                if bytes == 0 {
                    return Err("--max-log-bytes debe ser mayor que 0".to_string());
                }
                max_log_bytes = bytes;
                i += 2;
            }
            "--ayuda" | "-h" => {
                mostrar_ayuda_servicio();
                return Ok(());
            }
            arg if arg.starts_with('-') => {
                return Err(format!(
                    "Opción desconocida para 'lux servicio {}': '{}'",
                    subcmd, arg
                ));
            }
            arg => {
                posicionales.push(arg.to_string());
                i += 1;
            }
        }
    }

    match subcmd {
        "iniciar" => {
            if !posicionales.is_empty() {
                return Err(format!(
                    "Argumento inesperado en 'lux servicio iniciar': '{}'",
                    posicionales[0]
                ));
            }
            let ruta_man = resolver_manifiesto_cli(manifiesto_cli.as_deref())?;
            let cfg = ConfigSupervisor {
                dir_estado: dir_estado_cli.map(PathBuf::from),
                solo_servicios,
                max_log_bytes,
                ..ConfigSupervisor::default()
            };
            if segundo_plano {
                let pid = iniciar_segundo_plano(&ruta_man, &cfg)?;
                let ruta_abs = fs::canonicalize(&ruta_man).unwrap_or(ruta_man);
                let dir_est =
                    dir_estado_desde_raiz(&raiz_desde_manifiesto(&ruta_abs), cfg.dir_estado.as_deref());
                println!("Supervisor Lux iniciado en segundo plano (PID: {})", pid);
                println!("Estado : lux servicio estado --dir-estado {}", dir_est.display());
                println!("Logs   : lux servicio logs <nombre> --dir-estado {}", dir_est.display());
                println!("Recarga: lux servicio recargar --dir-estado {}", dir_est.display());
                println!("Parada : lux servicio detener --dir-estado {}", dir_est.display());
                Ok(())
            } else {
                ejecutar_supervisor(&ruta_man, &cfg)
            }
        }
        "estado" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let rep = leer_estado(&dir_est)?;
            if en_json {
                print!("{}", serializar_estado_json(&rep));
            } else {
                imprimir_tabla_estado(&rep);
            }
            Ok(())
        }
        "detener" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let objetivo = servicio_obj
                .as_deref()
                .or_else(|| posicionales.first().map(|s| s.as_str()));
            detener_control(&dir_est, objetivo, 5_000)?;
            if let Some(n) = objetivo {
                println!("Servicio '{}' detenido correctamente.", n);
            } else {
                println!("Supervisor detenido correctamente.");
            }
            Ok(())
        }
        "reiniciar" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let objetivo = servicio_obj
                .as_deref()
                .or_else(|| posicionales.first().map(|s| s.as_str()));
            let cmd = if let Some(n) = objetivo {
                validar_nombre_servicio(n)?;
                format!("reiniciar:{}", n)
            } else {
                "reiniciar".to_string()
            };
            enviar_comando_control(&dir_est, &cmd)?;
            println!("Comando '{}' enviado al supervisor.", cmd);
            Ok(())
        }
        "recargar" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            enviar_comando_control(&dir_est, "recargar")?;
            println!("Comando 'recargar' enviado al supervisor.");
            Ok(())
        }
        "logs" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let nombre = servicio_obj
                .as_deref()
                .or_else(|| posicionales.first().map(|s| s.as_str()))
                .ok_or("Uso: lux servicio logs <nombre> [--lineas N] [--seguir | -f]")?;
            validar_nombre_servicio(nombre)?;
            let ruta_log = dir_est.join("logs").join(format!("{}.log", nombre));
            if seguir {
                #[cfg(unix)]
                let _guardia = GuardiaSenales::instalar_solo_terminar()?;
                let stdout = std::io::stdout();
                let mut out = stdout.lock();
                #[cfg(unix)]
                let bandera = Some(&SENAL_TERMINAR);
                #[cfg(not(unix))]
                let bandera: Option<&AtomicBool> = None;
                seguir_logs(&ruta_log, lineas, &mut out, bandera)?;
            } else {
                let ultimas = leer_ultimas_lineas(&ruta_log, lineas)?;
                for l in ultimas {
                    println!("{}", l);
                }
            }
            Ok(())
        }
        otro => Err(format!(
            "Subcomando desconocido 'lux servicio {}' (válidos: iniciar, estado, detener, reiniciar, recargar, logs)",
            otro
        )),
    }
}

#[cfg(test)]
mod tests;
