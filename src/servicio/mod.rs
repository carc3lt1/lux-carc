mod cli;
mod estado;
mod logs;
mod salud;
mod supervisor;

pub use cli::ejecutar_cli_servicio;
use salud::parsear_url_http;

use crate::manifiesto::{
    self, LimitesManifiesto, ManifiestoLux, PoliticaReinicioServicio, ServicioManifiesto,
};
use ring::digest;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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

#[cfg(test)]
mod tests;
