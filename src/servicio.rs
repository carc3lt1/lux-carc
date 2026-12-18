use crate::manifiesto::{
    self, LimitesManifiesto, ManifiestoLux, PoliticaReinicioServicio, ServicioManifiesto,
};
use crate::red::escapar_json;
use ring::digest;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::io::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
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

#[cfg(unix)]
fn os_str_a_cstring(s: &OsStr, contexto: &Path) -> Result<CString, String> {
    CString::new(s.as_bytes()).map_err(|_| {
        format!(
            "Ruta de log inválida con byte nulo en '{}'",
            contexto.display()
        )
    })
}

#[cfg(unix)]
struct GuardiaFlock<'a> {
    fd: BorrowedFd<'a>,
}

#[cfg(unix)]
impl<'a> GuardiaFlock<'a> {
    fn adquirir(fd: &'a OwnedFd) -> Result<Self, String> {
        let bfd = fd.as_fd();
        loop {
            // SAFETY: bfd es un BorrowedFd válido derivado de un OwnedFd abierto.
            let rc = unsafe { libc::flock(bfd.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                return Ok(Self { fd: bfd });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!(
                "Error adquiriendo flock para rotación de log: {}",
                err
            ));
        }
    }
}

#[cfg(unix)]
impl Drop for GuardiaFlock<'_> {
    fn drop(&mut self) {
        // SAFETY: self.fd sigue abierto durante toda la vida de GuardiaFlock.
        unsafe {
            let _ = libc::flock(self.fd.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(unix)]
fn abrir_dir_contenedor(dir: &Path) -> Result<OwnedFd, String> {
    let c_dir = os_str_a_cstring(dir.as_os_str(), dir)?;
    // SAFETY: c_dir es un CString terminado en NUL vivo durante open(); sin O_CREAT la forma de 2 args es válida.
    let raw = unsafe {
        libc::open(
            c_dir.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(format!(
            "No se pudo abrir directorio de logs '{}': {}",
            dir.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: raw >= 0 recién devuelto por libc::open con propiedad exclusiva.
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

#[cfg(unix)]
fn verificar_archivo_regular_fd(file: &File, ruta: &Path) -> Result<u64, String> {
    // SAFETY: libc::stat es POD; inicializar a ceros es válido.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: file posee un fd abierto válido y &mut st es un puntero alineado en stack.
    if unsafe { libc::fstat(file.as_raw_fd(), &mut st) } != 0 {
        return Err(format!(
            "No se pudo inspeccionar log '{}': {}",
            ruta.display(),
            std::io::Error::last_os_error()
        ));
    }
    let tipo = st.st_mode & libc::S_IFMT;
    if tipo != libc::S_IFREG {
        return Err(format!(
            "Rechazado log '{}': no es un archivo regular (posible FIFO o tipo especial)",
            ruta.display()
        ));
    }
    Ok(u64::try_from(st.st_size).unwrap_or(0))
}

#[cfg(unix)]
fn abrir_archivo_log_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
) -> Result<(File, u64), String> {
    let c_nombre = os_str_a_cstring(nombre, ruta_display)?;
    let flags = libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | libc::O_CREAT
        | libc::O_APPEND
        | libc::O_WRONLY;
    // SAFETY: dir_fd es un OwnedFd de directorio válido y c_nombre es un CString terminado en NUL.
    let raw = unsafe {
        libc::openat(
            dir_fd.as_raw_fd(),
            c_nombre.as_ptr(),
            flags,
            0o644 as libc::c_uint,
        )
    };
    if raw < 0 {
        let err = std::io::Error::last_os_error();
        return Err(match err.raw_os_error() {
            Some(libc::ELOOP) => format!(
                "Rechazado log '{}': es un enlace simbólico (O_NOFOLLOW)",
                ruta_display.display()
            ),
            Some(libc::ENXIO) => format!(
                "Rechazado log '{}': FIFO o dispositivo especial no permitido",
                ruta_display.display()
            ),
            _ => format!("No se pudo abrir log '{}': {}", ruta_display.display(), err),
        });
    }
    // SAFETY: raw >= 0 recién devuelto por libc::openat con propiedad exclusiva.
    let file = unsafe { File::from_raw_fd(raw) };
    let tamano = verificar_archivo_regular_fd(&file, ruta_display)?;
    Ok((file, tamano))
}

#[cfg(unix)]
fn validar_entrada_regular_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
) -> Result<bool, String> {
    let c_nombre = os_str_a_cstring(nombre, ruta_display)?;
    // SAFETY: libc::stat es POD; inicializar a ceros es válido.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: dir_fd es un directorio abierto válido, c_nombre es NUL-terminated y &mut st está alineado.
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            c_nombre.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(false);
        }
        return Err(format!(
            "Error inspeccionando '{}' en '{}': {}",
            nombre.to_string_lossy(),
            ruta_display.display(),
            err
        ));
    }
    let tipo = st.st_mode & libc::S_IFMT;
    if tipo == libc::S_IFLNK {
        return Err(format!(
            "Rechazado '{}': enlace simbólico detectado durante rotación",
            nombre.to_string_lossy()
        ));
    }
    if tipo == libc::S_IFIFO {
        return Err(format!(
            "Rechazado '{}': FIFO detectado durante rotación",
            nombre.to_string_lossy()
        ));
    }
    if tipo != libc::S_IFREG {
        return Err(format!(
            "Rechazado '{}': entrada no es archivo regular",
            nombre.to_string_lossy()
        ));
    }
    Ok(true)
}

#[cfg(unix)]
fn nombre_respaldo_os(base: &OsStr, indice: usize) -> OsString {
    let mut s = base.to_os_string();
    s.push(format!(".{}", indice));
    s
}

#[cfg(unix)]
fn unlink_en_dir(dir_fd: &OwnedFd, nombre: &OsStr, ruta_display: &Path) -> Result<(), String> {
    let c_nombre = os_str_a_cstring(nombre, ruta_display)?;
    // SAFETY: dir_fd es un directorio abierto válido y c_nombre es un CString terminado en NUL.
    let rc = unsafe { libc::unlinkat(dir_fd.as_raw_fd(), c_nombre.as_ptr(), 0) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOENT) {
            return Err(format!(
                "Error eliminando respaldo '{}' en '{}': {}",
                nombre.to_string_lossy(),
                ruta_display.display(),
                err
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn rename_en_dir(
    dir_fd: &OwnedFd,
    origen: &OsStr,
    destino: &OsStr,
    ruta_display: &Path,
) -> Result<(), String> {
    let c_origen = os_str_a_cstring(origen, ruta_display)?;
    let c_destino = os_str_a_cstring(destino, ruta_display)?;
    // SAFETY: dir_fd es válido y c_origen/c_destino son CString terminados en NUL vivos durante renameat().
    let rc = unsafe {
        libc::renameat(
            dir_fd.as_raw_fd(),
            c_origen.as_ptr(),
            dir_fd.as_raw_fd(),
            c_destino.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(format!(
            "Error rotando log '{}' -> '{}': {}",
            origen.to_string_lossy(),
            destino.to_string_lossy(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn rotar_en_dir(
    dir_fd: &OwnedFd,
    nombre: &OsStr,
    ruta_display: &Path,
    max_respaldos: usize,
) -> Result<(), String> {
    // Validar todos los archivos implicados antes de ejecutar unlinkat/renameat.
    let _ = validar_entrada_regular_en_dir(dir_fd, nombre, ruta_display)?;
    for idx in 1..=max_respaldos {
        let resp = nombre_respaldo_os(nombre, idx);
        let _ = validar_entrada_regular_en_dir(dir_fd, &resp, ruta_display)?;
    }

    if max_respaldos == 0 {
        if validar_entrada_regular_en_dir(dir_fd, nombre, ruta_display)? {
            unlink_en_dir(dir_fd, nombre, ruta_display)?;
        }
        return Ok(());
    }

    let ultimo = nombre_respaldo_os(nombre, max_respaldos);
    if validar_entrada_regular_en_dir(dir_fd, &ultimo, ruta_display)? {
        unlink_en_dir(dir_fd, &ultimo, ruta_display)?;
    }

    for idx in (1..max_respaldos).rev() {
        let origen = nombre_respaldo_os(nombre, idx);
        let destino = nombre_respaldo_os(nombre, idx + 1);
        let _ = validar_entrada_regular_en_dir(dir_fd, &destino, ruta_display)?;
        if validar_entrada_regular_en_dir(dir_fd, &origen, ruta_display)? {
            rename_en_dir(dir_fd, &origen, &destino, ruta_display)?;
        }
    }

    let primero = nombre_respaldo_os(nombre, 1);
    let _ = validar_entrada_regular_en_dir(dir_fd, &primero, ruta_display)?;
    if validar_entrada_regular_en_dir(dir_fd, nombre, ruta_display)? {
        rename_en_dir(dir_fd, nombre, &primero, ruta_display)?;
    }
    Ok(())
}

/// Escritor de logs con rotación automática por tamaño (`ruta`, `.1`, `.2`, ...).
pub struct EscritorLogRotativo {
    ruta: PathBuf,
    max_bytes: u64,
    max_respaldos: usize,
    tamano_actual: u64,
    archivo: Option<File>,
    #[cfg(unix)]
    dir_fd: OwnedFd,
    #[cfg(unix)]
    nombre_archivo: OsString,
}

impl EscritorLogRotativo {
    pub fn nuevo(ruta: PathBuf, max_bytes: u64, max_respaldos: usize) -> Result<Self, String> {
        let nombre_archivo = ruta
            .file_name()
            .filter(|n| !n.is_empty())
            .ok_or_else(|| format!("Ruta de log inválida '{}'", ruta.display()))?
            .to_os_string();

        if let Some(padre) = ruta.parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre).map_err(|e| {
                    format!(
                        "No se pudo crear directorio de logs '{}': {}",
                        padre.display(),
                        e
                    )
                })?;
            }
        }

        #[cfg(unix)]
        {
            let dir_padre = match ruta.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            let dir_fd = abrir_dir_contenedor(dir_padre)?;
            let (archivo, tamano_actual) =
                abrir_archivo_log_en_dir(&dir_fd, &nombre_archivo, &ruta)?;
            Ok(Self {
                ruta,
                max_bytes: max_bytes.max(1),
                max_respaldos,
                tamano_actual,
                archivo: Some(archivo),
                dir_fd,
                nombre_archivo,
            })
        }

        #[cfg(not(unix))]
        {
            let _ = nombre_archivo;
            let tamano_actual = fs::metadata(&ruta).map(|m| m.len()).unwrap_or(0);
            let archivo = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&ruta)
                .map_err(|e| format!("No se pudo abrir log '{}': {}", ruta.display(), e))?;
            Ok(Self {
                ruta,
                max_bytes: max_bytes.max(1),
                max_respaldos,
                tamano_actual,
                archivo: Some(archivo),
            })
        }
    }

    #[cfg(not(unix))]
    fn ruta_respaldo(&self, indice: usize) -> PathBuf {
        PathBuf::from(format!("{}.{}", self.ruta.display(), indice))
    }

    fn rotar(&mut self) -> Result<(), String> {
        #[cfg(unix)]
        {
            let _guard = GuardiaFlock::adquirir(&self.dir_fd)?;
            if let Some(mut f) = self.archivo.take() {
                let _ = f.flush();
            }
            rotar_en_dir(
                &self.dir_fd,
                &self.nombre_archivo,
                &self.ruta,
                self.max_respaldos,
            )?;
            let (nuevo, tamano) =
                abrir_archivo_log_en_dir(&self.dir_fd, &self.nombre_archivo, &self.ruta)?;
            self.archivo = Some(nuevo);
            self.tamano_actual = tamano;
            Ok(())
        }

        #[cfg(not(unix))]
        {
            if let Some(mut f) = self.archivo.take() {
                let _ = f.flush();
            }
            if self.max_respaldos == 0 {
                let _ = fs::remove_file(&self.ruta);
            } else {
                let ultimo = self.ruta_respaldo(self.max_respaldos);
                if ultimo.exists() {
                    let _ = fs::remove_file(&ultimo);
                }
                for idx in (1..self.max_respaldos).rev() {
                    let origen = self.ruta_respaldo(idx);
                    let destino = self.ruta_respaldo(idx + 1);
                    if origen.exists() {
                        fs::rename(&origen, &destino).map_err(|e| {
                            format!(
                                "Error rotando log '{}' -> '{}': {}",
                                origen.display(),
                                destino.display(),
                                e
                            )
                        })?;
                    }
                }
                if self.ruta.exists() {
                    let primero = self.ruta_respaldo(1);
                    fs::rename(&self.ruta, &primero).map_err(|e| {
                        format!(
                            "Error rotando log '{}' -> '{}': {}",
                            self.ruta.display(),
                            primero.display(),
                            e
                        )
                    })?;
                }
            }

            let nuevo = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.ruta)
                .map_err(|e| format!("No se pudo reabrir log '{}': {}", self.ruta.display(), e))?;
            self.archivo = Some(nuevo);
            self.tamano_actual = 0;
            Ok(())
        }
    }

    pub fn escribir_linea(&mut self, linea: &str) -> Result<(), String> {
        let limpia = linea.trim_end_matches(&['\r', '\n'][..]);
        let ts = formatear_timestamp_unix(ahora_unix_seg());
        let formateada = format!("{} {}\n", ts, limpia);
        let bytes = formateada.as_bytes();

        if self.tamano_actual > 0 && self.tamano_actual + (bytes.len() as u64) > self.max_bytes {
            self.rotar()?;
        }

        if self.archivo.is_none() {
            #[cfg(unix)]
            {
                let (f, tamano) =
                    abrir_archivo_log_en_dir(&self.dir_fd, &self.nombre_archivo, &self.ruta)?;
                self.archivo = Some(f);
                self.tamano_actual = tamano;
            }
            #[cfg(not(unix))]
            {
                let f = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.ruta)
                    .map_err(|e| {
                        format!("No se pudo abrir log '{}': {}", self.ruta.display(), e)
                    })?;
                self.archivo = Some(f);
            }
        }

        if let Some(ref mut f) = self.archivo {
            f.write_all(bytes)
                .map_err(|e| format!("Error escribiendo log '{}': {}", self.ruta.display(), e))?;
            f.flush()
                .map_err(|e| format!("Error vaciando log '{}': {}", self.ruta.display(), e))?;
            self.tamano_actual = self.tamano_actual.saturating_add(bytes.len() as u64);
        }
        Ok(())
    }
}

fn leer_ultimas_lineas_desde_archivo(
    file: &mut File,
    tamano: u64,
    ruta: &Path,
    n: usize,
) -> Result<Vec<String>, String> {
    if n == 0 || tamano == 0 {
        return Ok(Vec::new());
    }

    const CHUNK: u64 = 8192;
    let mut pos = tamano;
    let mut saltos_vistos: usize = 0;
    let mut inicio_corte: u64 = 0;
    let mut buf = vec![0u8; CHUNK as usize];

    while pos > 0 {
        let leer = pos.min(CHUNK) as usize;
        pos -= leer as u64;
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| format!("Error posicionando en log '{}': {}", ruta.display(), e))?;
        file.read_exact(&mut buf[..leer])
            .map_err(|e| format!("Error leyendo log '{}': {}", ruta.display(), e))?;

        let mut encontrado = false;
        for idx in (0..leer).rev() {
            if buf[idx] == b'\n' {
                let offset_abs = pos + idx as u64;
                // Ignorar un salto final al mero final del archivo para no contar línea vacía
                if offset_abs + 1 < tamano {
                    saltos_vistos += 1;
                    if saltos_vistos >= n {
                        inicio_corte = offset_abs + 1;
                        encontrado = true;
                        break;
                    }
                }
            }
        }
        if encontrado {
            break;
        }
    }

    file.seek(SeekFrom::Start(inicio_corte))
        .map_err(|e| format!("Error posicionando en log '{}': {}", ruta.display(), e))?;
    let mut cola = Vec::with_capacity(tamano.saturating_sub(inicio_corte) as usize);
    let restante = tamano.saturating_sub(inicio_corte);
    let mut tomado = file.take(restante);
    tomado
        .read_to_end(&mut cola)
        .map_err(|e| format!("Error leyendo cola de log '{}': {}", ruta.display(), e))?;

    let texto = String::from_utf8_lossy(&cola);
    let mut lineas: Vec<String> = texto.lines().map(|l| l.to_string()).collect();
    if lineas.len() > n {
        let sobrantes = lineas.len() - n;
        lineas.drain(0..sobrantes);
    }
    Ok(lineas)
}

/// Lee eficientemente las últimas `n` líneas de un archivo de log leyendo desde el final.
pub fn leer_ultimas_lineas(ruta: &Path, n: usize) -> Result<Vec<String>, String> {
    if !ruta.is_file() {
        return Err(format!("No existe el archivo de log '{}'", ruta.display()));
    }
    if n == 0 {
        return Ok(Vec::new());
    }

    let mut file = File::open(ruta)
        .map_err(|e| format!("No se pudo abrir log '{}': {}", ruta.display(), e))?;
    let tamano = file
        .metadata()
        .map_err(|e| format!("No se pudo inspeccionar log '{}': {}", ruta.display(), e))?
        .len();
    leer_ultimas_lineas_desde_archivo(&mut file, tamano, ruta, n)
}

#[cfg(unix)]
fn identidad_archivo(meta: &fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(not(unix))]
fn identidad_archivo(_meta: &fs::Metadata) -> (u64, u64) {
    (0, 0)
}

fn escribir_linea_stream(salida: &mut dyn Write, linea: &str) -> Result<bool, String> {
    match writeln!(salida, "{}", linea) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(format!("Error escribiendo logs en streaming: {}", e)),
    }
}

fn vaciar_salida_stream(salida: &mut dyn Write) -> Result<bool, String> {
    match salida.flush() {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(false),
        Err(e) => Err(format!("Error vaciando salida de logs: {}", e)),
    }
}

fn leer_y_emitir_incremental(
    file: &mut File,
    offset: &mut u64,
    pendiente: &mut Vec<u8>,
    ruta_log: &Path,
    salida: &mut dyn Write,
) -> Result<(bool, bool), String> {
    let mut chunk = [0u8; 4096];
    let mut leyo_algo = false;
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|e| format!("Error leyendo log '{}': {}", ruta_log.display(), e))?;
        if n == 0 {
            break;
        }
        leyo_algo = true;
        *offset = offset.saturating_add(n as u64);
        pendiente.extend_from_slice(&chunk[..n]);
        if let Some(pos_ultimo_nl) = pendiente.iter().rposition(|&b| b == b'\n') {
            let bloque: Vec<u8> = pendiente.drain(..=pos_ultimo_nl).collect();
            let sin_salto_final = &bloque[..bloque.len() - 1];
            let texto = String::from_utf8_lossy(sin_salto_final);
            for linea in texto.split('\n') {
                let limpia = linea.trim_end_matches('\r');
                if !escribir_linea_stream(salida, limpia)? {
                    return Ok((leyo_algo, false));
                }
            }
            if !vaciar_salida_stream(salida)? {
                return Ok((leyo_algo, false));
            }
        }
    }
    Ok((leyo_algo, true))
}

fn emitir_pendiente_parcial(
    pendiente: &mut Vec<u8>,
    salida: &mut dyn Write,
) -> Result<bool, String> {
    if pendiente.is_empty() {
        return Ok(true);
    }
    let texto = String::from_utf8_lossy(pendiente);
    let limpia = texto.trim_end_matches(&['\r', '\n'][..]);
    let seguir = escribir_linea_stream(salida, limpia)? && vaciar_salida_stream(salida)?;
    pendiente.clear();
    Ok(seguir)
}

/// Emite las últimas `lineas_iniciales` líneas de `ruta_log` y continúa leyendo
/// incrementalmente nuevas escrituras, soportando truncado y rotación de archivo.
pub fn seguir_logs(
    ruta_log: &Path,
    lineas_iniciales: usize,
    salida: &mut dyn Write,
    bandera_parada: Option<&AtomicBool>,
) -> Result<(), String> {
    if !ruta_log.is_file() {
        return Err(format!(
            "No existe el archivo de log '{}'",
            ruta_log.display()
        ));
    }

    let mut file = File::open(ruta_log)
        .map_err(|e| format!("No se pudo abrir log '{}': {}", ruta_log.display(), e))?;
    let meta = file.metadata().map_err(|e| {
        format!(
            "No se pudo inspeccionar log '{}': {}",
            ruta_log.display(),
            e
        )
    })?;
    let mut offset = meta.len();
    let mut id_actual = identidad_archivo(&meta);

    let iniciales =
        leer_ultimas_lineas_desde_archivo(&mut file, offset, ruta_log, lineas_iniciales)?;
    for l in iniciales {
        if !escribir_linea_stream(salida, &l)? {
            return Ok(());
        }
    }
    if !vaciar_salida_stream(salida)? {
        return Ok(());
    }

    file.seek(SeekFrom::Start(offset)).map_err(|e| {
        format!(
            "Error posicionando al final de '{}': {}",
            ruta_log.display(),
            e
        )
    })?;

    let mut pendiente: Vec<u8> = Vec::new();
    let mut faltaba_en_ruta = false;

    loop {
        if bandera_parada.is_some_and(|b| b.load(Ordering::SeqCst)) {
            break;
        }

        let (leyo_algo, continuar) =
            leer_y_emitir_incremental(&mut file, &mut offset, &mut pendiente, ruta_log, salida)?;
        if !continuar {
            break;
        }

        match fs::metadata(ruta_log) {
            Ok(meta_ruta) => {
                let id_ruta = identidad_archivo(&meta_ruta);
                let cambio_inodo = cfg!(unix) && id_ruta != id_actual;
                let truncado = meta_ruta.len() < offset;

                if cambio_inodo || faltaba_en_ruta {
                    // Drenar cualquier byte remanente del descriptor viejo antes de reabrir el nuevo
                    let (_, cont_drenado) = leer_y_emitir_incremental(
                        &mut file,
                        &mut offset,
                        &mut pendiente,
                        ruta_log,
                        salida,
                    )?;
                    if !cont_drenado || !emitir_pendiente_parcial(&mut pendiente, salida)? {
                        break;
                    }
                    let nuevo_file = File::open(ruta_log).map_err(|e| {
                        format!("No se pudo reabrir log '{}': {}", ruta_log.display(), e)
                    })?;
                    let nueva_meta = nuevo_file.metadata().map_err(|e| {
                        format!(
                            "No se pudo inspeccionar log '{}': {}",
                            ruta_log.display(),
                            e
                        )
                    })?;
                    file = nuevo_file;
                    id_actual = identidad_archivo(&nueva_meta);
                    offset = 0;
                    faltaba_en_ruta = false;
                    continue;
                } else if truncado {
                    if !emitir_pendiente_parcial(&mut pendiente, salida)? {
                        break;
                    }
                    file.seek(SeekFrom::Start(0)).map_err(|e| {
                        format!("Error reposicionando log '{}': {}", ruta_log.display(), e)
                    })?;
                    offset = 0;
                    continue;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (_, cont_drenado) = leer_y_emitir_incremental(
                    &mut file,
                    &mut offset,
                    &mut pendiente,
                    ruta_log,
                    salida,
                )?;
                if !cont_drenado {
                    break;
                }
                faltaba_en_ruta = true;
            }
            Err(_) => {}
        }

        if !leyo_algo {
            thread::sleep(Duration::from_millis(50));
        }
    }

    let _ = emitir_pendiente_parcial(&mut pendiente, salida);
    Ok(())
}

/// Parsea una URL HTTP ligera `http://host[:puerto][/ruta]`.
pub fn parsear_url_http(url: &str) -> Result<(String, u16, String), String> {
    let trimmed = url.trim();
    let resto = if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else {
        return Err(format!(
            "Solo se soporta esquema 'http://' en salud_url (recibido '{}')",
            url
        ));
    };
    if resto.contains('\r') || resto.contains('\n') || resto.contains('\0') {
        return Err("URL contiene caracteres de control inválidos".to_string());
    }
    let (autoridad, ruta) = match resto.find('/') {
        Some(idx) => (&resto[..idx], &resto[idx..]),
        None => (resto, "/"),
    };
    if autoridad.is_empty() {
        return Err(format!("Falta host en salud_url '{}'", url));
    }

    let (host, puerto) = if let Some(sin_corchete) = autoridad.strip_prefix('[') {
        let Some((h, cola)) = sin_corchete.split_once(']') else {
            return Err(format!("Host IPv6 malformado en '{}'", url));
        };
        if h.is_empty() {
            return Err(format!("Host vacío en '{}'", url));
        }
        if cola.is_empty() {
            (h.to_string(), 80u16)
        } else if let Some(p_str) = cola.strip_prefix(':') {
            let p: u16 = p_str
                .parse()
                .map_err(|_| format!("Puerto inválido '{}' en '{}'", p_str, url))?;
            if p == 0 {
                return Err(format!("Puerto inválido 0 en '{}'", url));
            }
            (h.to_string(), p)
        } else {
            return Err(format!("Autoridad inválida en '{}'", url));
        }
    } else if let Some((h, p_str)) = autoridad.rsplit_once(':') {
        if h.is_empty() {
            return Err(format!("Host vacío en '{}'", url));
        }
        let p: u16 = p_str
            .parse()
            .map_err(|_| format!("Puerto inválido '{}' en '{}'", p_str, url))?;
        if p == 0 {
            return Err(format!("Puerto inválido 0 en '{}'", url));
        }
        (h.to_string(), p)
    } else {
        (autoridad.to_string(), 80u16)
    };

    Ok((host, puerto, ruta.to_string()))
}

fn conectar_tcp_con_timeout(
    host: &str,
    puerto: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let destino = if host.contains(':') {
        format!("[{}]:{}", host, puerto)
    } else {
        format!("{}:{}", host, puerto)
    };
    let addrs: Vec<_> = destino
        .to_socket_addrs()
        .map_err(|e| format!("No se pudo resolver '{}': {}", destino, e))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("Sin direcciones para '{}'", destino));
    }

    let inicio = Instant::now();
    let mut ultimo_err = String::new();
    for addr in addrs {
        let restante = timeout.saturating_sub(inicio.elapsed());
        if restante.is_zero() && !ultimo_err.is_empty() {
            break;
        }
        let t = if restante.is_zero() {
            Duration::from_millis(1)
        } else {
            restante
        };
        match TcpStream::connect_timeout(&addr, t) {
            Ok(s) => return Ok(s),
            Err(e) => ultimo_err = e.to_string(),
        }
    }
    Err(format!("Error conectando a '{}': {}", destino, ultimo_err))
}

/// Realiza un GET HTTP/1.1 ligero sobre `TcpStream` con timeout corto y valida código 2xx.
pub fn verificar_salud_http(url: &str, timeout: Duration) -> Result<u16, String> {
    let (host, puerto, ruta) = parsear_url_http(url)?;
    let mut stream = conectar_tcp_con_timeout(&host, puerto, timeout)?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let host_cab = if puerto == 80 {
        host.clone()
    } else if host.contains(':') {
        format!("[{}]:{}", host, puerto)
    } else {
        format!("{}:{}", host, puerto)
    };
    let req = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: lux-servicio/1.0\r\n\r\n",
        ruta, host_cab
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("Error enviando GET a '{}': {}", url, e))?;
    let _ = stream.flush();

    let mut resp = [0u8; 1024];
    let mut leido = 0usize;
    loop {
        match stream.read(&mut resp[leido..]) {
            Ok(0) => break,
            Ok(n) => {
                leido += n;
                if resp[..leido].contains(&b'\n') || leido >= resp.len() {
                    break;
                }
            }
            Err(e) => {
                if leido > 0 {
                    break;
                }
                return Err(format!("Error leyendo respuesta HTTP de '{}': {}", url, e));
            }
        }
    }

    if leido == 0 {
        return Err(format!(
            "Conexión cerrada sin respuesta HTTP desde '{}'",
            url
        ));
    }
    let cabecera = String::from_utf8_lossy(&resp[..leido]);
    let primera_linea = cabecera.lines().next().unwrap_or("").trim();
    let mut partes = primera_linea.split_whitespace();
    let proto = partes.next().unwrap_or("");
    let codigo_str = partes.next().unwrap_or("");
    if !proto.starts_with("HTTP/1.") {
        return Err(format!(
            "Respuesta no HTTP desde '{}': '{}'",
            url, primera_linea
        ));
    }
    let codigo: u16 = codigo_str
        .parse()
        .map_err(|_| format!("Código HTTP inválido en '{}': '{}'", url, primera_linea))?;
    if (200..300).contains(&codigo) {
        Ok(codigo)
    } else {
        Err(format!("Estado HTTP no saludable {} en '{}'", codigo, url))
    }
}

/// Realiza un chequeo de salud TCP conectando a `host:puerto` con timeout corto.
pub fn verificar_salud_tcp(dir: &str, timeout: Duration) -> Result<(), String> {
    let (host, puerto) = manifiesto::validar_host_puerto_tcp(dir)?;
    let stream = conectar_tcp_con_timeout(&host, puerto, timeout)?;
    drop(stream);
    Ok(())
}

/// Verifica que el archivo de latido exista y que su `mtime` no sea más antiguo que `ttl_ms`.
pub fn verificar_salud_latido(ruta: &Path, ttl_ms: u64) -> Result<(), String> {
    if ttl_ms == 0 {
        return Err("latido_ttl_ms debe ser mayor que 0".to_string());
    }
    let meta = fs::metadata(ruta).map_err(|e| {
        format!(
            "No se encontró archivo de latido '{}': {}",
            ruta.display(),
            e
        )
    })?;
    if !meta.is_file() {
        return Err(format!(
            "La ruta de latido '{}' no es un archivo regular",
            ruta.display()
        ));
    }
    let mtime = meta.modified().map_err(|e| {
        format!(
            "No se pudo leer fecha de modificación del latido '{}': {}",
            ruta.display(),
            e
        )
    })?;
    let edad = SystemTime::now()
        .duration_since(mtime)
        .unwrap_or(Duration::ZERO);
    let limite = Duration::from_millis(ttl_ms);
    if edad > limite {
        return Err(format!(
            "Latido expirado en '{}': antigüedad {}ms supera TTL de {}ms",
            ruta.display(),
            edad.as_millis(),
            ttl_ms
        ));
    }
    Ok(())
}

fn ejecutar_chequeo_salud(chequeo: &ChequeoSalud, timeout: Duration) -> Result<(), String> {
    match chequeo {
        ChequeoSalud::Http(url) => verificar_salud_http(url, timeout).map(|_| ()),
        ChequeoSalud::Tcp(dir) => verificar_salud_tcp(dir, timeout),
        ChequeoSalud::Latido { ruta, ttl_ms } => verificar_salud_latido(ruta, *ttl_ms),
    }
}

/// Comprueba si un proceso del sistema operativo sigue activo (no zombie).
#[cfg(unix)]
pub fn proceso_vivo(pid: u32) -> bool {
    let Ok(pid_t) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid_t <= 0 {
        return false;
    }
    // SAFETY: pid_t > 0 validado; la señal 0 solo consulta existencia del proceso sin entregar señal.
    let rc = unsafe { libc::kill(pid_t, 0) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
        return false;
    }
    if let Ok(stat) = fs::read_to_string(format!("/proc/{}/stat", pid)) {
        if let Some(pos_fin_comm) = stat.rfind(')') {
            let resto = stat[pos_fin_comm + 1..].trim_start();
            if resto.starts_with('Z') {
                return false;
            }
        }
    }
    true
}

#[cfg(not(unix))]
pub fn proceso_vivo(pid: u32) -> bool {
    pid > 0
}

#[cfg(unix)]
fn enviar_sigterm_proceso(pid: u32, grupo: bool) {
    if let Ok(pid_t) = libc::pid_t::try_from(pid) {
        if pid_t > 0 {
            // SAFETY: pid_t > 0 evita kill(0) y kill(-1); POSIX define kill(-pid_t, SIGTERM) para el grupo.
            unsafe {
                if grupo {
                    let rc = libc::kill(-pid_t, libc::SIGTERM);
                    if rc != 0 {
                        let _ = libc::kill(pid_t, libc::SIGTERM);
                    }
                } else {
                    let _ = libc::kill(pid_t, libc::SIGTERM);
                }
            }
        }
    }
}

#[cfg(unix)]
fn enviar_sigkill_proceso(pid: u32, grupo: bool) {
    if let Ok(pid_t) = libc::pid_t::try_from(pid) {
        if pid_t > 0 {
            // SAFETY: pid_t > 0 evita kill(0) y kill(-1); POSIX define kill(-pid_t, SIGKILL) para el grupo.
            unsafe {
                if grupo {
                    let _ = libc::kill(-pid_t, libc::SIGKILL);
                }
                let _ = libc::kill(pid_t, libc::SIGKILL);
            }
        }
    }
}

#[cfg(unix)]
fn aislar_grupo_proceso(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn aislar_grupo_proceso(_cmd: &mut Command) {}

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
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn unit_backoff_exponencial_tope_y_reseteo() {
        let inicial = 500;
        let max = 30_000;

        let b1 = calcular_siguiente_backoff(0, inicial, max);
        let b2 = calcular_siguiente_backoff(b1, inicial, max);
        let b3 = calcular_siguiente_backoff(b2, inicial, max);
        let b4 = calcular_siguiente_backoff(b3, inicial, max);
        let b5 = calcular_siguiente_backoff(b4, inicial, max);
        let b6 = calcular_siguiente_backoff(b5, inicial, max);
        let b7 = calcular_siguiente_backoff(b6, inicial, max);
        let b8 = calcular_siguiente_backoff(b7, inicial, max);

        assert_eq!(b1, 500);
        assert_eq!(b2, 1_000);
        assert_eq!(b3, 2_000);
        assert_eq!(b4, 4_000);
        assert_eq!(b5, 8_000);
        assert_eq!(b6, 16_000);
        assert_eq!(b7, 30_000);
        assert_eq!(b8, 30_000);

        // Reseteo por estabilidad: volver a pasar 0 reinicia al inicial
        let tras_estable = calcular_siguiente_backoff(0, inicial, max);
        assert_eq!(tras_estable, inicial);
    }

    #[test]
    fn unit_validacion_nombres_servicio() {
        assert!(validar_nombre_servicio("api_v1-prod").is_ok());
        assert!(validar_nombre_servicio("worker01").is_ok());

        assert!(validar_nombre_servicio("").is_err());
        assert!(validar_nombre_servicio("../malo").is_err());
        assert!(validar_nombre_servicio("a/b").is_err());
        assert!(validar_nombre_servicio("a\\b").is_err());
        assert!(validar_nombre_servicio("mi servicio").is_err());
        assert!(validar_nombre_servicio("api.prod").is_err());

        let mk = |nombre: &str| ServicioManifiesto {
            nombre: nombre.to_string(),
            entrada: "main.lux".to_string(),
            salida: None,
            perfil: None,
            reiniciar: None,
            salud_url: None,
            salud_tcp: None,
            salud_latido: None,
            latido_ttl_ms: None,
            depende_de: Vec::new(),
            espera_dependencia_ms: None,
            intervalo_ms: None,
            gracia_inicio_ms: None,
            env_archivo: None,
            boveda: manifiesto::BovedaManifiesto::default(),
            permisos_permitidos: None,
            permisos_bloqueados: None,
        };
        assert!(validar_servicios(&[mk("api"), mk("worker")]).is_ok());
        let err_dup = validar_servicios(&[mk("api"), mk("api")]).unwrap_err();
        assert!(err_dup.contains("duplicado"), "err: {}", err_dup);
    }

    #[test]
    fn unit_rotacion_logs_y_leer_ultimas_lineas() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_rot_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ruta_log = tmp.join("api.log");
        let mut escritor = EscritorLogRotativo::nuevo(ruta_log.clone(), 256, 3).unwrap();

        for i in 1..=18 {
            escritor
                .escribir_linea(&format!("evento_servicio_numero_{:02}_abcdef0123456789", i))
                .unwrap();
        }

        assert!(ruta_log.is_file(), "debe existir api.log");
        assert!(
            tmp.join("api.log.1").is_file(),
            "debe existir respaldo api.log.1"
        );
        assert!(
            tmp.join("api.log.2").is_file(),
            "debe existir respaldo api.log.2"
        );

        let ultimas_2 = leer_ultimas_lineas(&ruta_log, 2).unwrap();
        assert_eq!(ultimas_2.len(), 2);
        assert!(ultimas_2[0].contains("numero_17"));
        assert!(ultimas_2[1].contains("numero_18"));

        // Verificar leer_ultimas_lineas con archivo grande (> 8KB)
        let ruta_grande = tmp.join("grande.log");
        let mut contenido = String::new();
        for i in 1..=400 {
            contenido.push_str(&format!(
                "linea_{:04}_contenido_de_relleno_para_superar_8kb\n",
                i
            ));
        }
        fs::write(&ruta_grande, contenido).unwrap();
        let ultimas_5 = leer_ultimas_lineas(&ruta_grande, 5).unwrap();
        assert_eq!(ultimas_5.len(), 5);
        assert!(ultimas_5[0].starts_with("linea_0396_"));
        assert!(ultimas_5[4].starts_with("linea_0400_"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_cliente_healthcheck_http() {
        // 1. 200 OK -> saludable
        let listener_ok = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let h_ok = thread::spawn(move || {
            if let Ok((mut s, _)) = listener_ok.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK");
            }
        });
        let res_ok = verificar_salud_http(
            &format!("http://{}/salud", addr_ok),
            Duration::from_millis(1000),
        );
        assert_eq!(res_ok, Ok(200));
        h_ok.join().unwrap();

        // 2. 500 Internal Server Error -> fallo
        let listener_500 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_500 = listener_500.local_addr().unwrap();
        let h_500 = thread::spawn(move || {
            if let Ok((mut s, _)) = listener_500.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ =
                    s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let res_500 = verificar_salud_http(
            &format!("http://{}/salud", addr_500),
            Duration::from_millis(1000),
        );
        assert!(res_500.is_err());
        h_500.join().unwrap();

        // 3. Cierre inmediato sin respuesta -> fallo
        let listener_cierre = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_cierre = listener_cierre.local_addr().unwrap();
        let h_cierre = thread::spawn(move || {
            if let Ok((s, _)) = listener_cierre.accept() {
                drop(s);
            }
        });
        let res_cierre = verificar_salud_http(
            &format!("http://{}/salud", addr_cierre),
            Duration::from_millis(1000),
        );
        assert!(res_cierre.is_err());
        h_cierre.join().unwrap();
    }

    #[test]
    fn unit_precedencia_entorno_y_rutas_seguras_servicio() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_env_srv_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(
            tmp.join(".env.base"),
            "V_BASE=base\nV_ENT=base\nV_PERF=base\nV_SRV=base\n",
        )
        .unwrap();
        fs::write(tmp.join(".env.srv"), "V_SRV=servicio\n").unwrap();
        fs::write(tmp.join("api.lux"), "pide consola\nmuestra \"ok\"\n").unwrap();

        let toml = r#"
[proyecto]
nombre = "srv_env"
entrada = "api.lux"
salida = "dist/app.wasm"
env_archivo = ".env.base"

[entorno]
V_ENT = "entorno"
V_PERF = "entorno"
V_SRV = "entorno"

[perfil.prod.entorno]
V_PERF = "perfil"
V_SRV = "perfil"

[[servicio]]
nombre = "api"
entrada = "api.lux"
perfil = "prod"
env_archivo = ".env.srv"
"#;
        let ruta_man = tmp.join("lux.toml");
        fs::write(&ruta_man, toml).unwrap();

        let (man, ruta_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man).unwrap();
        let lista = resolver_servicios_manifiesto(&man, &ruta_abs, &[]).unwrap();
        assert_eq!(lista.len(), 1);
        let s = &lista[0];
        assert_eq!(s.entorno.get("V_BASE").map(String::as_str), Some("base"));
        assert_eq!(s.entorno.get("V_ENT").map(String::as_str), Some("entorno"));
        assert_eq!(s.entorno.get("V_PERF").map(String::as_str), Some("perfil"));
        assert_eq!(s.entorno.get("V_SRV").map(String::as_str), Some("servicio"));
        assert!(s.salida.ends_with(".lux/servicios/bin/api.wasm"));
        assert_eq!(s.politica_reinicio, PoliticaReinicioServicio::EnFallo);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_estado_json_roundtrip() {
        let rep = ReporteEstadoSupervisor {
            supervisor_pid: 4242,
            supervisor_activo: true,
            manifiesto: "/tmp/proj/lux.toml".to_string(),
            actualizado_en: 1_700_000_000,
            servicios: vec![InfoEstadoServicio {
                nombre: "api".to_string(),
                pid: Some(9001),
                estado: "activo".to_string(),
                politica_reinicio: "en_fallo".to_string(),
                reinicios: 2,
                ultimo_codigo_salida: Some(1),
                ultimo_error: Some("fallo \"previo\"\nlinea2".to_string()),
                salud_tipo: "http".to_string(),
                salud_estado: "saludable".to_string(),
                ultima_salud_ok: Some(1_700_000_010),
                iniciado_en: Some(1_700_000_000),
                ruta_log: "/tmp/proj/.lux/servicios/logs/api.log".to_string(),
            }],
        };

        let json = serializar_estado_json(&rep);
        let parsed = deserializar_estado_json(&json).unwrap();
        assert_eq!(parsed, rep);
    }

    #[test]
    fn unit_cliente_healthcheck_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let addr_str = addr.to_string();

        assert!(verificar_salud_tcp(&addr_str, Duration::from_millis(500)).is_ok());

        drop(listener);
        assert!(verificar_salud_tcp(&addr_str, Duration::from_millis(300)).is_err());
        assert!(verificar_salud_tcp("sin_puerto", Duration::from_millis(100)).is_err());
    }

    #[test]
    fn unit_chequeo_salud_latido_ttl() {
        let tmp = std::env::temp_dir().join(format!("lux_v44_latido_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ruta_hb = tmp.join("worker.ts");
        assert!(verificar_salud_latido(&ruta_hb, 200).is_err());

        fs::write(&ruta_hb, "1").unwrap();
        assert!(verificar_salud_latido(&ruta_hb, 2000).is_ok());
        assert!(verificar_salud_latido(&ruta_hb, 0).is_err());
        assert!(verificar_salud_latido(&tmp, 2000).is_err());

        thread::sleep(Duration::from_millis(45));
        let err = verificar_salud_latido(&ruta_hb, 15).expect_err("latido antiguo debe fallar");
        assert!(err.contains("expirado"), "err: {}", err);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_resolver_servicios_orden_topologico_y_ruta_latido() {
        let tmp = std::env::temp_dir().join(format!("lux_v44_topo_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(tmp.join("a.lux"), "pide consola\nmuestra \"a\"\n").unwrap();
        fs::write(tmp.join("b.lux"), "pide consola\nmuestra \"b\"\n").unwrap();

        let abs_hb = tmp.join("abs.hb");
        let toml = format!(
            r#"
[proyecto]
nombre = "topo"
entrada = "a.lux"

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]
espera_dependencia_ms = 4500
salud_latido = "{}"

[[servicio]]
nombre = "a"
entrada = "a.lux"
salud_latido = ".lux/latidos/a.ts"
latido_ttl_ms = 9000
"#,
            abs_hb.display()
        );
        let ruta_man = tmp.join("lux.toml");
        fs::write(&ruta_man, toml).unwrap();

        let (man, ruta_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man).unwrap();
        let resueltos = resolver_servicios_manifiesto(&man, &ruta_abs, &[]).unwrap();
        assert_eq!(resueltos.len(), 2);
        assert_eq!(resueltos[0].nombre, "a");
        assert_eq!(resueltos[1].nombre, "b");
        assert!(resueltos[0]
            .salud_latido
            .as_ref()
            .unwrap()
            .ends_with(".lux/latidos/a.ts"));
        assert_eq!(resueltos[0].latido_ttl_ms, 9000);
        assert_eq!(resueltos[1].salud_latido.as_ref(), Some(&abs_hb));
        assert_eq!(resueltos[1].espera_dependencia_ms, 4500);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn unit_depende_de_timeout_y_apagado_orden_inverso() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("lux_v44_deps_sup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let script = tmp.join("fake_lux.sh");
        let eventos = tmp.join("eventos.log");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nwasm=\"$2\"\nbase=$(basename \"$wasm\" .wasm)\ntrap 'echo \"stop:$base\" >> \"{}\"; exit 0' TERM INT\necho \"start:$base\" >> \"{}\"\nwhile :; do sleep 0.02; done\n",
                eventos.display(),
                eventos.display()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        fs::write(tmp.join("a.lux"), "pide consola\nmuestra \"a\"\n").unwrap();
        fs::write(tmp.join("b.lux"), "pide consola\nmuestra \"b\"\n").unwrap();
        fs::write(tmp.join("c.lux"), "pide consola\nmuestra \"c\"\n").unwrap();

        // 1) Dependencia que nunca queda saludable -> B falla por timeout sin bloquear
        let l_cerrado = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto_cerrado = l_cerrado.local_addr().unwrap().port();
        drop(l_cerrado);

        let dir_est_to = tmp.join("est_timeout");
        let ruta_man_to = tmp.join("lux_timeout.toml");
        fs::write(
            &ruta_man_to,
            format!(
                r#"
[proyecto]
nombre = "deps_to"
entrada = "a.lux"

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]
espera_dependencia_ms = 120

[[servicio]]
nombre = "a"
entrada = "a.lux"
salud_tcp = "127.0.0.1:{}"
intervalo_ms = 5000
"#,
                puerto_cerrado
            ),
        )
        .unwrap();

        let parar_to = Arc::new(AtomicBool::new(false));
        let parar_to_h = Arc::clone(&parar_to);
        let dir_est_to_h = dir_est_to.clone();
        let h_parar_to = thread::spawn(move || {
            let limite = Instant::now() + Duration::from_secs(4);
            while Instant::now() < limite {
                if let Ok(rep) = leer_estado(&dir_est_to_h) {
                    if rep
                        .servicios
                        .iter()
                        .any(|s| s.nombre == "b" && s.estado == "fallido")
                    {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            parar_to_h.store(true, Ordering::SeqCst);
        });

        let cfg_to = ConfigSupervisor {
            dir_estado: Some(dir_est_to.clone()),
            gracia_salud_ms: 40,
            gracia_apagado_ms: 400,
            intervalo_bucle_ms: 15,
            ejecutable: Some(script.clone()),
            bandera_parada: Some(parar_to),
            ..ConfigSupervisor::default()
        };
        ejecutar_supervisor(&ruta_man_to, &cfg_to).unwrap();
        h_parar_to.join().unwrap();

        let rep_to = leer_estado(&dir_est_to).unwrap();
        let b_to = rep_to.servicios.iter().find(|s| s.nombre == "b").unwrap();
        assert_eq!(b_to.estado, "fallido");
        assert!(
            b_to.ultimo_error
                .as_deref()
                .unwrap_or("")
                .contains("Tiempo agotado"),
            "error esperado de timeout en B: {:?}",
            b_to.ultimo_error
        );
        let ev_to = fs::read_to_string(&eventos).unwrap_or_default();
        assert!(!ev_to.contains("start:b"), "B no debió arrancar: {}", ev_to);

        // 2) Arranque en orden topológico (a -> b -> c) y apagado inverso (c -> b -> a)
        let _ = fs::remove_file(&eventos);
        let dir_est_ord = tmp.join("est_orden");
        let ruta_man_ord = tmp.join("lux_orden.toml");
        fs::write(
            &ruta_man_ord,
            r#"
[proyecto]
nombre = "deps_orden"
entrada = "a.lux"

[[servicio]]
nombre = "c"
entrada = "c.lux"
depende_de = ["b"]

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]

[[servicio]]
nombre = "a"
entrada = "a.lux"
"#,
        )
        .unwrap();

        let parar_ord = Arc::new(AtomicBool::new(false));
        let parar_ord_h = Arc::clone(&parar_ord);
        let dir_est_ord_h = dir_est_ord.clone();
        let eventos_h = eventos.clone();
        let h_parar_ord = thread::spawn(move || {
            let limite = Instant::now() + Duration::from_secs(5);
            while Instant::now() < limite {
                if let Ok(rep) = leer_estado(&dir_est_ord_h) {
                    let todos_activos = rep.servicios.len() == 3
                        && rep.servicios.iter().all(|s| s.estado == "activo");
                    let c_listo =
                        fs::read_to_string(&eventos_h).is_ok_and(|t| t.contains("start:c"));
                    if todos_activos && c_listo {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            parar_ord_h.store(true, Ordering::SeqCst);
        });

        let cfg_ord = ConfigSupervisor {
            dir_estado: Some(dir_est_ord.clone()),
            gracia_salud_ms: 50,
            gracia_apagado_ms: 800,
            intervalo_bucle_ms: 15,
            ejecutable: Some(script),
            bandera_parada: Some(parar_ord),
            ..ConfigSupervisor::default()
        };
        ejecutar_supervisor(&ruta_man_ord, &cfg_ord).unwrap();
        h_parar_ord.join().unwrap();

        let ev_txt = fs::read_to_string(&eventos).unwrap();
        let lineas: Vec<&str> = ev_txt.lines().collect();
        assert_eq!(
            lineas,
            vec!["start:a", "start:b", "start:c", "stop:c", "stop:b", "stop:a",],
            "orden inesperado:\n{}",
            ev_txt
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_seguir_logs_en_vivo_rotacion_y_truncado() {
        struct EmisorCanal {
            tx: Sender<String>,
            buf: Vec<u8>,
        }
        impl Write for EmisorCanal {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.buf.extend_from_slice(data);
                while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                    let linea: Vec<u8> = self.buf.drain(..=pos).collect();
                    let s = String::from_utf8_lossy(&linea[..linea.len() - 1]).to_string();
                    let _ = self.tx.send(s);
                }
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let tmp = std::env::temp_dir().join(format!("lux_v44_seguir_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ruta_log = tmp.join("srv.log");
        let mut escritor = EscritorLogRotativo::nuevo(ruta_log.clone(), 280, 3).unwrap();
        for i in 1..=3 {
            escritor
                .escribir_linea(&format!("inicial_{:02}", i))
                .unwrap();
        }

        let (tx, rx) = mpsc::channel::<String>();
        let parar = Arc::new(AtomicBool::new(false));
        let parar_h = Arc::clone(&parar);
        let ruta_h = ruta_log.clone();
        let handle = thread::spawn(move || {
            let mut emisor = EmisorCanal {
                tx,
                buf: Vec::new(),
            };
            seguir_logs(&ruta_h, 2, &mut emisor, Some(&parar_h)).unwrap();
        });

        let esperar_contiene = |patron: &str| {
            let limite = Instant::now() + Duration::from_secs(3);
            while Instant::now() < limite {
                if let Ok(l) = rx.recv_timeout(Duration::from_millis(100)) {
                    if l.contains(patron) {
                        return l;
                    }
                }
            }
            panic!("No se recibió línea con '{}'", patron);
        };

        let primero = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            primero.contains("inicial_02"),
            "debe iniciar en inicial_02 (sin inicial_01), recibido: {}",
            primero
        );
        let segundo = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            segundo.contains("inicial_03"),
            "debe continuar en inicial_03, recibido: {}",
            segundo
        );

        // Escritura en vivo antes de rotar
        escritor
            .escribir_linea("vivo_04_antes_de_rotar_relleno_1234567890")
            .unwrap();
        esperar_contiene("vivo_04_");

        // Escrituras que disparan rotación real por tamaño (crea .log.1 y nuevo .log)
        for i in 5..=8 {
            escritor
                .escribir_linea(&format!("vivo_{:02}_relleno_rotacion_1234567890", i))
                .unwrap();
        }
        for i in 5..=8 {
            let tag = format!("vivo_{:02}_", i);
            esperar_contiene(&tag);
        }
        assert!(
            tmp.join("srv.log.1").is_file(),
            "debe haber rotado a srv.log.1"
        );

        // Truncado in-place del archivo actual
        drop(escritor);
        {
            let mut f = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&ruta_log)
                .unwrap();
            writeln!(f, "despues_de_truncar_ok").unwrap();
            f.flush().unwrap();
        }
        esperar_contiene("despues_de_truncar_ok");

        parar.store(true, Ordering::SeqCst);
        handle.join().unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    fn unit_gracia_inicio_ms_en_servicio_resuelto_y_huella() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_gracia_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::create_dir_all(&dir);
        let ruta_lux = dir.join("app.lux");
        fs::write(&ruta_lux, "funcion inicio() { imprimir(\"ok\") }\n").unwrap();

        let toml_a = r#"
[proyecto]
nombre = "demo"

[[servicio]]
nombre = "bot"
entrada = "app.lux"
salud_tcp = "127.0.0.1:9000"
gracia_inicio_ms = 1000
"#;
        let toml_b = r#"
[proyecto]
nombre = "demo"

[[servicio]]
nombre = "bot"
entrada = "app.lux"
salud_tcp = "127.0.0.1:9000"
gracia_inicio_ms = 3500
"#;
        let ruta_man = dir.join("lux.toml");
        fs::write(&ruta_man, toml_a).unwrap();
        let m_a = manifiesto::parsear_manifiesto(toml_a).unwrap();
        let res_a = resolver_servicios_manifiesto(&m_a, &ruta_man, &[]).unwrap();
        assert_eq!(res_a[0].gracia_inicio_ms, Some(1000));

        fs::write(&ruta_man, toml_b).unwrap();
        let m_b = manifiesto::parsear_manifiesto(toml_b).unwrap();
        let res_b = resolver_servicios_manifiesto(&m_b, &ruta_man, &[]).unwrap();
        assert_eq!(res_b[0].gracia_inicio_ms, Some(3500));
        assert_ne!(res_a[0].huella, res_b[0].huella);

        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn unit_servicio_firma_automatica_y_requerir_sello() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_firma_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::create_dir_all(&dir);

        let id = crate::luxnet::IdentidadLux::generar().unwrap();
        let ruta_key = dir.join("srv.key");
        id.guardar_en_archivo(&ruta_key).unwrap();

        let ruta_lux = dir.join("worker.lux");
        fs::write(&ruta_lux, "pide consola\nmuestra \"ok\"\n").unwrap();

        let toml_firmado = r#"
[proyecto]
nombre = "srv-firmado"

[seguridad]
firmar = true
clave_firma = "srv.key"
autor_firma = "CARC3LT-SRV"
requerir_sello = true

[[servicio]]
nombre = "worker"
entrada = "worker.lux"
"#;
        let ruta_man = dir.join("lux.toml");
        fs::write(&ruta_man, toml_firmado).unwrap();
        let m = manifiesto::parsear_manifiesto(toml_firmado).unwrap();
        let res = resolver_servicios_manifiesto(&m, &ruta_man, &[]).unwrap();
        let wasm_out = preparar_artefacto_servicio(&res[0], &ruta_man, true).unwrap();
        let bytes_firmados = fs::read(&wasm_out).unwrap();
        match crate::sello::verificar_wasm(&bytes_firmados, Some(id.clave_publica())).unwrap() {
            crate::sello::EstadoSello::Valido(info) => assert_eq!(info.autor, "CARC3LT-SRV"),
            crate::sello::EstadoSello::SinSello => {
                panic!("el artefacto del servicio debió quedar firmado")
            }
        }

        let wasm_sin = dir.join("crudo.wasm");
        let (crudo, _) = crate::compilar_desde_archivo(&ruta_lux.to_string_lossy()).unwrap();
        fs::write(&wasm_sin, &crudo).unwrap();
        let toml_crudo = r#"
[proyecto]
nombre = "srv-crudo"

[seguridad]
requerir_sello = true

[[servicio]]
nombre = "crudo"
entrada = "crudo.wasm"
"#;
        let m_crudo = manifiesto::parsear_manifiesto(toml_crudo).unwrap();
        let res_crudo = resolver_servicios_manifiesto(&m_crudo, &ruta_man, &[]).unwrap();
        let err = preparar_artefacto_servicio(&res_crudo[0], &ruta_man, false)
            .expect_err("debe rechazar wasm sin sello cuando requerir_sello = true");
        assert!(err.contains("lux.sello"), "error inesperado: {}", err);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_rotacion_logs_progresion_exacta_y_flock() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_rot_prog_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let ruta_log = dir.join("prog.log");
        // Cada línea con timestamp ocupa ~45 bytes; con max_bytes = 60 rota en cada nueva línea.
        let mut escritor = EscritorLogRotativo::nuevo(ruta_log.clone(), 60, 2).unwrap();
        escritor.escribir_linea("lote_uno_aaaaaaaaaaaaaaa").unwrap();
        escritor.escribir_linea("lote_dos_bbbbbbbbbbbbbbb").unwrap();
        escritor.escribir_linea("lote_tres_cccccccccccccc").unwrap();

        let contenido_actual = fs::read_to_string(&ruta_log).unwrap();
        let contenido_1 = fs::read_to_string(dir.join("prog.log.1")).unwrap();
        let contenido_2 = fs::read_to_string(dir.join("prog.log.2")).unwrap();
        assert!(
            contenido_2.contains("lote_uno_"),
            "esperado lote 1 en .log.2: {}",
            contenido_2
        );
        assert!(
            contenido_1.contains("lote_dos_"),
            "esperado lote 2 en .log.1: {}",
            contenido_1
        );
        assert!(
            contenido_actual.contains("lote_tres_"),
            "esperado lote 3 en .log: {}",
            contenido_actual
        );

        // Siguiente rotación debe descartar .log.2 antiguo y promover .1 -> .2, .log -> .1
        escritor.escribir_linea("lote_cuatro_dddddddddddd").unwrap();
        let contenido_actual_2 = fs::read_to_string(&ruta_log).unwrap();
        let contenido_1_2 = fs::read_to_string(dir.join("prog.log.1")).unwrap();
        let contenido_2_2 = fs::read_to_string(dir.join("prog.log.2")).unwrap();
        assert!(contenido_2_2.contains("lote_dos_"));
        assert!(contenido_1_2.contains("lote_tres_"));
        assert!(contenido_actual_2.contains("lote_cuatro_"));
        assert!(!dir.join("prog.log.3").exists());

        // Concurrencia de múltiples escritores independientes serializados por flock
        let mut hilos = Vec::new();
        for t in 0..4 {
            let r = ruta_log.clone();
            hilos.push(thread::spawn(move || {
                let mut e = EscritorLogRotativo::nuevo(r, 80, 2).unwrap();
                for j in 0..6 {
                    e.escribir_linea(&format!("hilo_{}_msg_{}_payload_0123456789", t, j))
                        .unwrap();
                }
            }));
        }
        for h in hilos {
            h.join().unwrap();
        }
        assert!(ruta_log.is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unit_rotacion_logs_rechaza_symlink_y_fifo() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_toctou_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let objetivo = dir.join("objetivo_sensible.txt");
        fs::write(&objetivo, "INMUTABLE\n").unwrap();

        // 1. Pre-existente symlink en .log -> rechazado al abrir
        let log_sym = dir.join("pre_sym.log");
        std::os::unix::fs::symlink(&objetivo, &log_sym).unwrap();
        let err_pre = EscritorLogRotativo::nuevo(log_sym.clone(), 100, 2)
            .err()
            .expect("debe rechazar .log que es symlink");
        assert!(
            err_pre.contains("enlace simbólico") || err_pre.contains("O_NOFOLLOW"),
            "error inesperado: {}",
            err_pre
        );
        assert_eq!(fs::read_to_string(&objetivo).unwrap(), "INMUTABLE\n");

        // 2. Pre-existente FIFO en .log -> rechazado sin bloquearse
        let log_fifo = dir.join("pre_fifo.log");
        let c_fifo = CString::new(log_fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
        let rc_fifo = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
        assert_eq!(
            rc_fifo,
            0,
            "mkfifo falló: {}",
            std::io::Error::last_os_error()
        );
        let err_fifo = EscritorLogRotativo::nuevo(log_fifo, 100, 2)
            .err()
            .expect("debe rechazar FIFO");
        assert!(
            err_fifo.contains("FIFO") || err_fifo.contains("regular"),
            "error inesperado para FIFO: {}",
            err_fifo
        );

        // 3. Atacante reemplaza .log por symlink antes de la rotación
        let log_atk1 = dir.join("atk1.log");
        let mut esc1 = EscritorLogRotativo::nuevo(log_atk1.clone(), 60, 2).unwrap();
        esc1.escribir_linea("primera_linea_valida_123456").unwrap();
        fs::remove_file(&log_atk1).unwrap();
        std::os::unix::fs::symlink(&objetivo, &log_atk1).unwrap();
        let err_rot1 = esc1
            .escribir_linea("segunda_linea_dispara_rotacion_123456")
            .expect_err("debe rechazar rotación si .log fue reemplazado por symlink");
        assert!(
            err_rot1.contains("enlace simbólico"),
            "error inesperado al rotar .log symlink: {}",
            err_rot1
        );
        assert_eq!(fs::read_to_string(&objetivo).unwrap(), "INMUTABLE\n");

        // 4. Atacante reemplaza .log.1 por symlink antes de la segunda rotación
        let log_atk2 = dir.join("atk2.log");
        let mut esc2 = EscritorLogRotativo::nuevo(log_atk2.clone(), 60, 2).unwrap();
        esc2.escribir_linea("linea_inicial_a_1234567890").unwrap();
        esc2.escribir_linea("linea_dispara_rotacion_1_12345")
            .unwrap();
        let resp1 = dir.join("atk2.log.1");
        assert!(resp1.is_file());
        fs::remove_file(&resp1).unwrap();
        std::os::unix::fs::symlink(&objetivo, &resp1).unwrap();
        let err_rot2 = esc2
            .escribir_linea("linea_dispara_rotacion_2_12345")
            .expect_err("debe rechazar rotación si .log.1 fue reemplazado por symlink");
        assert!(
            err_rot2.contains("enlace simbólico"),
            "error inesperado al rotar .log.1 symlink: {}",
            err_rot2
        );
        assert_eq!(fs::read_to_string(&objetivo).unwrap(), "INMUTABLE\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
