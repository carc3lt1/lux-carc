use crate::manifiesto::{
    self, LimitesManifiesto, ManifiestoLux, PoliticaReinicioServicio, ServicioManifiesto,
};
use crate::red::escapar_json;
use ring::digest;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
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
    prev_hup: libc::sigaction,
}

#[cfg(unix)]
impl GuardiaSenales {
    fn instalar() -> Result<Self, String> {
        SENAL_TERMINAR.store(false, Ordering::SeqCst);
        SENAL_RECARGAR.store(false, Ordering::SeqCst);

        unsafe {
            let mut sa_term: libc::sigaction = std::mem::zeroed();
            sa_term.sa_sigaction = manejador_terminar as *const () as usize;
            libc::sigemptyset(&mut sa_term.sa_mask);
            sa_term.sa_flags = libc::SA_RESTART;

            let mut sa_hup: libc::sigaction = std::mem::zeroed();
            sa_hup.sa_sigaction = manejador_recargar as *const () as usize;
            libc::sigemptyset(&mut sa_hup.sa_mask);
            sa_hup.sa_flags = libc::SA_RESTART;

            let mut prev_int: libc::sigaction = std::mem::zeroed();
            let mut prev_term: libc::sigaction = std::mem::zeroed();
            let mut prev_hup: libc::sigaction = std::mem::zeroed();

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
            if libc::sigaction(libc::SIGHUP, &sa_hup, &mut prev_hup) != 0 {
                let _ = libc::sigaction(libc::SIGINT, &prev_int, std::ptr::null_mut());
                let _ = libc::sigaction(libc::SIGTERM, &prev_term, std::ptr::null_mut());
                return Err(format!(
                    "No se pudo instalar manejador SIGHUP: {}",
                    std::io::Error::last_os_error()
                ));
            }

            Ok(Self {
                prev_int,
                prev_term,
                prev_hup,
            })
        }
    }
}

#[cfg(unix)]
impl Drop for GuardiaSenales {
    fn drop(&mut self) {
        unsafe {
            let _ = libc::sigaction(libc::SIGINT, &self.prev_int, std::ptr::null_mut());
            let _ = libc::sigaction(libc::SIGTERM, &self.prev_term, std::ptr::null_mut());
            let _ = libc::sigaction(libc::SIGHUP, &self.prev_hup, std::ptr::null_mut());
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
pub struct ServicioResuelto {
    pub nombre: String,
    pub entrada: PathBuf,
    pub salida: PathBuf,
    pub es_wasm_directo: bool,
    pub perfil: Option<String>,
    pub politica_reinicio: PoliticaReinicioServicio,
    pub salud_url: Option<String>,
    pub intervalo_ms: u64,
    pub limites: LimitesManifiesto,
    pub permisos_permitidos: Option<Vec<String>>,
    pub entorno: BTreeMap<String, String>,
    pub huella: String,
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

/// Valida que todos los servicios tengan nombres seguros y no repetidos.
pub fn validar_servicios(servicios: &[ServicioManifiesto]) -> Result<(), String> {
    let mut vistos = BTreeSet::new();
    for srv in servicios {
        validar_nombre_servicio(&srv.nombre)?;
        if !vistos.insert(srv.nombre.as_str()) {
            return Err(format!(
                "Nombre de servicio duplicado '{}' en el manifiesto",
                srv.nombre
            ));
        }
    }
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
        "|in={}|out={}|perf={}|pol={}|salud={}|int={}|mem={:?}|comb={:?}|perms={:?}|",
        srv.entrada.display(),
        srv.salida.display(),
        srv.perfil.as_deref().unwrap_or(""),
        politica_como_str(srv.politica_reinicio),
        srv.salud_url.as_deref().unwrap_or(""),
        srv.intervalo_ms,
        srv.limites.max_memoria_mb,
        srv.limites.max_combustible,
        srv.permisos_permitidos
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

/// Resuelve todos los servicios del manifiesto (validando nombres, rutas, entorno y salud_url).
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

    let raiz_proyecto = raiz_desde_manifiesto(ruta_manifiesto);
    let mut resueltos = Vec::new();

    for srv in &manifiesto.servicios {
        if !solo.is_empty() && !solo.iter().any(|n| n == &srv.nombre) {
            continue;
        }

        let cfg_proy =
            manifiesto::resolver_proyecto(manifiesto, ruta_manifiesto, srv.perfil.as_deref())?;

        let entrada =
            manifiesto::resolver_ruta_segura(&raiz_proyecto, &srv.entrada, "servicio.entrada")?;
        let es_wasm_directo = entrada
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("wasm"));

        let salida_rel = srv
            .salida
            .clone()
            .unwrap_or_else(|| format!(".lux/servicios/bin/{}.wasm", srv.nombre));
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
                format!(
                    "URL de salud inválida en servicio '{}': {}",
                    srv.nombre, e
                )
            })?;
        }

        let politica_reinicio = srv.reiniciar.unwrap_or(PoliticaReinicioServicio::EnFallo);
        let intervalo_ms = srv.intervalo_ms.unwrap_or(DEFAULT_INTERVALO_SALUD_MS).max(10);

        let mut srv_res = ServicioResuelto {
            nombre: srv.nombre.clone(),
            entrada,
            salida,
            es_wasm_directo,
            perfil: srv.perfil.clone(),
            politica_reinicio,
            salud_url: srv.salud_url.clone(),
            intervalo_ms,
            limites: cfg_proy.limites,
            permisos_permitidos: cfg_proy.permisos_permitidos,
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
pub fn preparar_artefacto_servicio(
    srv: &ServicioResuelto,
    ruta_manifiesto: &Path,
    forzar_recompilar: bool,
) -> Result<PathBuf, String> {
    if srv.es_wasm_directo {
        let bytes = fs::read(&srv.entrada).map_err(|e| {
            format!(
                "No se pudo leer el módulo WASM '{}' del servicio '{}': {}",
                srv.entrada.display(),
                srv.nombre,
                e
            )
        })?;
        let rep = crate::inspeccionar_wasm(&bytes)?;
        let caps = crate::permisos_a_capacidades(rep.permisos_lux.as_deref());
        manifiesto::validar_permisos_contra_politica(&caps, srv.permisos_permitidos.as_deref())?;
        return Ok(srv.entrada.clone());
    }

    if !srv.entrada.is_file() {
        return Err(format!(
            "No se encontró el archivo fuente '{}' del servicio '{}'",
            srv.entrada.display(),
            srv.nombre
        ));
    }

    if forzar_recompilar || necesita_recompilar(&srv.entrada, ruta_manifiesto, &srv.salida) {
        let (wasm_bytes, caps) = crate::compilar_desde_archivo(&srv.entrada.to_string_lossy())?;
        manifiesto::validar_permisos_contra_politica(&caps, srv.permisos_permitidos.as_deref())?;
        escribir_atomico(&srv.salida, &wasm_bytes)?;
    } else {
        let bytes = fs::read(&srv.salida).map_err(|e| {
            format!(
                "No se pudo leer '{}' del servicio '{}': {}",
                srv.salida.display(),
                srv.nombre,
                e
            )
        })?;
        let rep = crate::inspeccionar_wasm(&bytes)?;
        let caps = crate::permisos_a_capacidades(rep.permisos_lux.as_deref());
        manifiesto::validar_permisos_contra_politica(&caps, srv.permisos_permitidos.as_deref())?;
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
    let tmp = ruta.with_file_name(format!(".{}.tmp.{}.{}", nombre_base, std::process::id(), seq));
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

/// Escritor de logs con rotación automática por tamaño (`ruta`, `.1`, `.2`, ...).
pub struct EscritorLogRotativo {
    ruta: PathBuf,
    max_bytes: u64,
    max_respaldos: usize,
    tamano_actual: u64,
    archivo: Option<File>,
}

impl EscritorLogRotativo {
    pub fn nuevo(ruta: PathBuf, max_bytes: u64, max_respaldos: usize) -> Result<Self, String> {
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

    fn ruta_respaldo(&self, indice: usize) -> PathBuf {
        PathBuf::from(format!("{}.{}", self.ruta.display(), indice))
    }

    fn rotar(&mut self) -> Result<(), String> {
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

    pub fn escribir_linea(&mut self, linea: &str) -> Result<(), String> {
        let limpia = linea.trim_end_matches(&['\r', '\n'][..]);
        let ts = formatear_timestamp_unix(ahora_unix_seg());
        let formateada = format!("{} {}\n", ts, limpia);
        let bytes = formateada.as_bytes();

        if self.tamano_actual > 0 && self.tamano_actual + (bytes.len() as u64) > self.max_bytes {
            self.rotar()?;
        }

        if self.archivo.is_none() {
            let f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.ruta)
                .map_err(|e| format!("No se pudo abrir log '{}': {}", self.ruta.display(), e))?;
            self.archivo = Some(f);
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
    if tamano == 0 {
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
    let mut cola = Vec::new();
    file.read_to_end(&mut cola)
        .map_err(|e| format!("Error leyendo cola de log '{}': {}", ruta.display(), e))?;

    let texto = String::from_utf8_lossy(&cola);
    let mut lineas: Vec<String> = texto.lines().map(|l| l.to_string()).collect();
    if lineas.len() > n {
        let sobrantes = lineas.len() - n;
        lineas.drain(0..sobrantes);
    }
    Ok(lineas)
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

/// Realiza un GET HTTP/1.1 ligero sobre `TcpStream` con timeout corto y valida código 2xx.
pub fn verificar_salud_http(url: &str, timeout: Duration) -> Result<u16, String> {
    let (host, puerto, ruta) = parsear_url_http(url)?;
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

    let mut ultimo_err = String::new();
    let mut stream_opt = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(s) => {
                stream_opt = Some(s);
                break;
            }
            Err(e) => ultimo_err = e.to_string(),
        }
    }
    let mut stream = stream_opt
        .ok_or_else(|| format!("Error conectando a '{}': {}", destino, ultimo_err))?;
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
        return Err(format!("Conexión cerrada sin respuesta HTTP desde '{}'", url));
    }
    let cabecera = String::from_utf8_lossy(&resp[..leido]);
    let primera_linea = cabecera.lines().next().unwrap_or("").trim();
    let mut partes = primera_linea.split_whitespace();
    let proto = partes.next().unwrap_or("");
    let codigo_str = partes.next().unwrap_or("");
    if !proto.starts_with("HTTP/1.") {
        return Err(format!("Respuesta no HTTP desde '{}': '{}'", url, primera_linea));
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

/// Comprueba si un proceso del sistema operativo sigue activo (no zombie).
#[cfg(unix)]
pub fn proceso_vivo(pid: u32) -> bool {
    let Ok(pid_t) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid_t <= 0 {
        return false;
    }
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
    salud_estado: String,
    ultima_salud_ok: Option<u64>,
    iniciado_en: Option<u64>,
    backoff_actual_ms: u64,
    proximo_reinicio: Option<Instant>,
    detenido_manualmente: bool,
    fallos_salud_consecutivos: u32,
    salud_en_progreso: bool,
    proximo_chequeo_salud: Option<Instant>,
    generacion: u64,
}

impl ServicioSupervisado {
    fn nuevo(cfg: ServicioResuelto, dir_estado: &Path, max_log_bytes: u64, max_respaldos: usize) -> Result<Self, String> {
        let ruta_log = dir_estado.join("logs").join(format!("{}.log", cfg.nombre));
        let log = Arc::new(Mutex::new(EscritorLogRotativo::nuevo(
            ruta_log.clone(),
            max_log_bytes,
            max_respaldos,
        )?));
        let salud_estado = if cfg.salud_url.is_some() {
            "pendiente".to_string()
        } else {
            "sin_configurar".to_string()
        };
        Ok(Self {
            cfg,
            ruta_log,
            log,
            proceso: None,
            estado: "arrancando".to_string(),
            reinicios: 0,
            ultimo_codigo_salida: None,
            ultimo_error: None,
            salud_estado,
            ultima_salud_ok: None,
            iniciado_en: None,
            backoff_actual_ms: 0,
            proximo_reinicio: None,
            detenido_manualmente: false,
            fallos_salud_consecutivos: 0,
            salud_en_progreso: false,
            proximo_chequeo_salud: None,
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
    let ruta_wasm = match preparar_artefacto_servicio(&srv.cfg, ruta_manifiesto, forzar_recompilar) {
        Ok(p) => p,
        Err(e) => {
            srv.estado = "rechazado".to_string();
            srv.ultimo_error = Some(e.clone());
            srv.proximo_reinicio = None;
            srv.registrar_log(&format!("[supervisor] Rechazado al preparar '{}': {}", srv.cfg.nombre, e));
            return Err(e);
        }
    };

    let mut cmd = Command::new(ejecutable);
    cmd.arg("ejecutar").arg(&ruta_wasm);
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
    srv.fallos_salud_consecutivos = 0;
    srv.salud_en_progreso = false;
    if srv.cfg.salud_url.is_some() {
        srv.salud_estado = "pendiente".to_string();
        srv.proximo_chequeo_salud = Some(
            ahora_inst + Duration::from_millis(gracia_salud_ms.max(srv.cfg.intervalo_ms.min(50))),
        );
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
            Some(err) => out.push_str(&format!(
                "      \"ultimo_error\": {},\n",
                escapar_json(err)
            )),
            None => out.push_str("      \"ultimo_error\": null,\n"),
        }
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
        let &b = self
            .bytes
            .get(self.pos)
            .ok_or("Fin inesperado en JSON")?;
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
    let obj = raiz
        .as_obj()
        .ok_or("estado.json debe ser un objeto JSON")?;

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
            if !proceso_vivo(p) && matches!(srv.estado.as_str(), "activo" | "arrancando") {
                srv.estado = "caido".to_string();
                srv.pid = None;
            }
        } else if !rep.supervisor_activo && srv.estado == "activo" {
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

    // Validar y preparar todos los artefactos antes de registrar el PID del supervisor
    // Si todos son rechazados? Permitimos que el bucle arranque si al menos se validó el manifiesto,
    // pero si un servicio falla preparación al inicio, queda registrado con estado "rechazado" y su error.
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
        let _ = lanzar_servicio(
            srv,
            &ruta_man_abs,
            &raiz_proyecto,
            &ejecutable,
            cfg.gracia_salud_ms,
            false,
        );
    }
    escribir_estado_atomico(&dir_estado, &ruta_man_abs, true, &servicios)?;

    type RespuestaSalud = (String, u64, Result<u16, String>);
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
                for srv in &mut servicios {
                    if let Some(mut proc) = srv.proceso.take() {
                        srv.registrar_log(&format!(
                            "[supervisor] Reiniciando servicio '{}' por comando",
                            srv.cfg.nombre
                        ));
                        detener_proceso_activo(&mut proc, cfg.gracia_apagado_ms);
                    }
                    srv.backoff_actual_ms = 0;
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

                    // Detener y eliminar servicios que ya no están
                    let mut i = 0;
                    while i < servicios.len() {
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
                        } else {
                            i += 1;
                        }
                    }

                    // Actualizar modificados o arrancar nuevos
                    for nuevo_cfg in nuevos {
                        if let Some(existente) = servicios
                            .iter_mut()
                            .find(|s| s.cfg.nombre == nuevo_cfg.nombre)
                        {
                            if existente.cfg.huella == nuevo_cfg.huella {
                                // Sin cambios: mantener intacto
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
                            existente.backoff_actual_ms = 0;
                            existente.ultimo_error = None;
                            let _ = lanzar_servicio(
                                existente,
                                &nueva_ruta_abs,
                                &raiz_proyecto,
                                &ejecutable,
                                cfg.gracia_salud_ms,
                                true,
                            );
                            estado_cambiado = true;
                        } else {
                            let mut nuevo_srv = ServicioSupervisado::nuevo(
                                nuevo_cfg,
                                &dir_estado,
                                cfg.max_log_bytes,
                                cfg.max_respaldos_log,
                            )?;
                            let _ = lanzar_servicio(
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

        // 3. Procesar resultados de healthcheck HTTP
        while let Ok((nombre, gen, res_salud)) = rx_salud.try_recv() {
            if let Some(srv) = servicios.iter_mut().find(|s| s.cfg.nombre == nombre) {
                if srv.generacion != gen {
                    continue;
                }
                srv.salud_en_progreso = false;
                srv.proximo_chequeo_salud =
                    Some(Instant::now() + Duration::from_millis(srv.cfg.intervalo_ms));
                match res_salud {
                    Ok(_) => {
                        srv.fallos_salud_consecutivos = 0;
                        if srv.salud_estado != "saludable" {
                            srv.salud_estado = "saludable".to_string();
                            estado_cambiado = true;
                        }
                        srv.ultima_salud_ok = Some(ahora_unix_seg());
                    }
                    Err(motivo) => {
                        srv.fallos_salud_consecutivos =
                            srv.fallos_salud_consecutivos.saturating_add(1);
                        srv.ultimo_error = Some(format!(
                            "Healthcheck fallido ({}/{}): {}",
                            srv.fallos_salud_consecutivos, cfg.max_fallos_salud, motivo
                        ));
                        srv.registrar_log(&format!(
                            "[supervisor] Healthcheck de '{}' falló ({}/{}): {}",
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

        // 4. Supervisar hijos activos, salud y reinicios con backoff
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
                            srv.proximo_reinicio =
                                Some(ahora + Duration::from_millis(espera));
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

                        if let (Some(url), Some(prox)) =
                            (&srv.cfg.salud_url, srv.proximo_chequeo_salud)
                        {
                            if !srv.salud_en_progreso
                                && ahora >= prox
                                && ahora.saturating_duration_since(proc.arrancado)
                                    >= Duration::from_millis(cfg.gracia_salud_ms)
                            {
                                srv.salud_en_progreso = true;
                                let url_clon = url.clone();
                                let nombre_clon = srv.cfg.nombre.clone();
                                let gen = srv.generacion;
                                let tx = tx_salud.clone();
                                let timeout = Duration::from_millis(cfg.timeout_salud_ms);
                                thread::spawn(move || {
                                    let res = verificar_salud_http(&url_clon, timeout);
                                    let _ = tx.send((nombre_clon, gen, res));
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

    // Apagado ordenado de todos los hijos
    for srv in &mut servicios {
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
    let (manifiesto, ruta_man_abs) =
        manifiesto::cargar_manifiesto_desde_archivo(ruta_manifiesto)?;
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
                return Err(format!(
                    "Error esperando arranque en segundo plano: {}",
                    e
                ));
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
                        "activo" | "arrancando" | "esperando_reinicio"
                    ) {
                        return Ok(());
                    }
                } else {
                    return Err(format!("El servicio '{}' no está gestionado por el supervisor", nombre));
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
            "No se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)".to_string()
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
        "{:<18} {:<8} {:<19} {:<10} {:<9} {:<14} ERROR",
        "SERVICIO", "PID", "ESTADO", "POLÍTICA", "REINICIOS", "SALUD"
    );
    for s in &rep.servicios {
        let pid_txt = s
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());
        let err_txt = s.ultimo_error.as_deref().unwrap_or("-");
        println!(
            "{:<18} {:<8} {:<19} {:<10} {:<9} {:<14} {}",
            s.nombre,
            pid_txt,
            s.estado,
            s.politica_reinicio,
            s.reinicios,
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
           logs      <nombre> [--lineas N] [--manifiesto <ruta>] [--dir-estado <ruta>]"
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
                return Err(format!("Opción desconocida para 'lux servicio {}': '{}'", subcmd, arg));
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
                .ok_or("Uso: lux servicio logs <nombre> [--lineas N]")?;
            validar_nombre_servicio(nombre)?;
            let ruta_log = dir_est.join("logs").join(format!("{}.log", nombre));
            let ultimas = leer_ultimas_lineas(&ruta_log, lineas)?;
            for l in ultimas {
                println!("{}", l);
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
            intervalo_ms: None,
            env_archivo: None,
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
            contenido.push_str(&format!("linea_{:04}_contenido_de_relleno_para_superar_8kb\n", i));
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
                let _ = s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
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
}
