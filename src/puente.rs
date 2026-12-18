use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::ast::Capacidades;
use crate::kernel::{EstadoProceso, NucleoLux, PoliticaReinicio};

const MAX_SALIDA_PUENTE: usize = 4 * 1024 * 1024;
const DEFAULT_PUENTE_FSIZE_BYTES: u64 = 64 * 1024 * 1024;
const DEFAULT_PUENTE_NOFILE: u64 = 256;
const BACKOFF_ESCALONES_MS: &[u64] = &[20, 50, 150, 400, 1000];
const MAX_REINICIOS_CONSECUTIVOS: u32 = 5;
const VENTANA_ESTABILIDAD_MS: u64 = 2000;
const VARS_ENTORNO_SEGURAS: &[&str] = &[
    "PATH",
    "PREFIX",
    "TMPDIR",
    "HOME",
    "LANG",
    "LC_ALL",
    "LD_LIBRARY_PATH",
    "ANDROID_ROOT",
    "ANDROID_DATA",
    "JAVA_HOME",
    "TERM",
];

#[derive(Debug, Clone)]
pub struct ResultadoPuente {
    pub ok: bool,
    pub codigo: i32,
    pub salida: String,
    pub error: String,
    pub timeout: bool,
}

#[derive(Debug, Clone)]
pub struct RespuestaPuente {
    pub ok: bool,
    pub carga: String,
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct EstadoPuente {
    pub existe: bool,
    pub uri: String,
    pub estado: String,
    pub activo: bool,
    pub pid: u64,
    pub os_pid: u32,
    pub politica: String,
    pub reinicios: u32,
    pub backoff_ms: u64,
    pub ultimo_error: String,
}

/// Valida que el nombre de runtime sea un binario simple sin separadores de ruta
/// y que esté autorizado por las capacidades `pide puente`.
pub fn verificar_runtime_autorizado(caps: &Capacidades, runtime: &str) -> Result<String, String> {
    if !caps.puente {
        return Err("Permiso 'pide puente' no concedido".to_string());
    }
    let rt = runtime.trim();
    if rt.is_empty()
        || rt.contains('/')
        || rt.contains('\\')
        || rt.contains("..")
        || rt.contains('\0')
        || rt.chars().any(char::is_whitespace)
    {
        return Err(format!(
            "Nombre de runtime inválido en puente (usa solo el nombre del binario, ej. 'python3'): '{}'",
            runtime
        ));
    }
    if !caps.puente_libre {
        let rt_low = rt.to_ascii_lowercase();
        let permitido = caps.runtimes_puente.iter().any(|p| {
            let pn = p.trim().to_ascii_lowercase();
            pn == "*" || pn == rt_low
        });
        if !permitido {
            return Err(format!(
                "Runtime '{}' no autorizado por los permisos 'pide puente' (permitidos: {:?})",
                rt, caps.runtimes_puente
            ));
        }
    }
    Ok(rt.to_string())
}

pub fn runtime_en_path(runtime: &str) -> bool {
    let path_var = match std::env::var_os("PATH") {
        Some(p) => p,
        None => return false,
    };
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(runtime);
        if cand.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            let cand_exe = dir.join(format!("{}.exe", runtime));
            if cand_exe.is_file() {
                return true;
            }
        }
    }
    false
}

/// Configuración explícita de aislamiento de procesos hijos del puente políglota.
#[derive(Debug, Clone)]
pub struct ConfigAislamientoPuente {
    /// Directorio de trabajo confinado (si `None`, usa el sandbox de archivos o CWD actual).
    pub dir_trabajo: Option<PathBuf>,
    /// Intentar aislar namespace de red en Linux (`unshare(CLONE_NEWNET)` best-effort).
    pub aislar_red: bool,
    /// Intentar aislar namespace IPC en Linux (`unshare(CLONE_NEWIPC)` best-effort).
    pub aislar_ipc: bool,
    /// Tope de tamaño máximo de archivo por proceso (`RLIMIT_FSIZE`).
    pub rlimit_fsize_bytes: u64,
    /// Tope máximo de descriptores abiertos por proceso (`RLIMIT_NOFILE`), respetando límite duro.
    pub rlimit_nofile: u64,
}

impl Default for ConfigAislamientoPuente {
    fn default() -> Self {
        Self {
            dir_trabajo: None,
            aislar_red: false,
            aislar_ipc: false,
            rlimit_fsize_bytes: DEFAULT_PUENTE_FSIZE_BYTES,
            rlimit_nofile: DEFAULT_PUENTE_NOFILE,
        }
    }
}

fn bandera_env_puente(nombre: &str) -> bool {
    matches!(
        std::env::var(nombre)
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1") | Some("true") | Some("verdadero") | Some("si") | Some("on")
    )
}

impl ConfigAislamientoPuente {
    /// Deriva la configuración de aislamiento desde capacidades declaradas y variables de entorno.
    pub fn desde_capacidades(caps: &Capacidades) -> Self {
        let mut cfg = Self::default();
        if let Ok(val) = std::env::var("LUX_PUENTE_AISLAR") {
            for tok in val.split(',').map(|s| s.trim().to_ascii_lowercase()) {
                match tok.as_str() {
                    "1" | "true" | "verdadero" | "si" | "todo" | "all" => {
                        cfg.aislar_red = true;
                        cfg.aislar_ipc = true;
                    }
                    "red" | "net" => cfg.aislar_red = true,
                    "ipc" => cfg.aislar_ipc = true,
                    _ => {}
                }
            }
        }
        if bandera_env_puente("LUX_PUENTE_AISLAR_RED") {
            cfg.aislar_red = true;
        }
        if bandera_env_puente("LUX_PUENTE_AISLAR_IPC") {
            cfg.aislar_ipc = true;
        }

        if let Ok(dir_env) = std::env::var("LUX_PUENTE_DIR_TRABAJO") {
            let trimmed = dir_env.trim();
            if !trimmed.is_empty() {
                cfg.dir_trabajo = Some(PathBuf::from(trimmed));
                return cfg;
            }
        }

        if caps.archivos && !caps.archivos_libre && !caps.rutas_archivos.is_empty() {
            for regla in &caps.rutas_archivos {
                let (_, ruta_raw) = crate::sandbox_fs::analizar_regla_archivo(regla);
                let p = Path::new(ruta_raw.trim());
                if p.as_os_str().is_empty() {
                    continue;
                }
                if let Ok(meta) = std::fs::symlink_metadata(p) {
                    if !meta.file_type().is_symlink() && meta.is_dir() {
                        if let Ok(canon) = std::fs::canonicalize(p) {
                            cfg.dir_trabajo = Some(canon);
                            break;
                        }
                    }
                }
            }
        }

        cfg
    }
}

fn resolver_dir_trabajo_seguro(
    aislamiento: &ConfigAislamientoPuente,
) -> Result<Option<PathBuf>, String> {
    if let Some(ref ruta) = aislamiento.dir_trabajo {
        let meta = std::fs::symlink_metadata(ruta).map_err(|e| {
            format!(
                "Directorio de trabajo del puente inaccesible '{}': {}",
                ruta.display(),
                e
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Directorio de trabajo del puente rechazado por ser symlink: '{}'",
                ruta.display()
            ));
        }
        if !meta.is_dir() {
            return Err(format!(
                "Directorio de trabajo del puente no es un directorio: '{}'",
                ruta.display()
            ));
        }
        let canon = std::fs::canonicalize(ruta).map_err(|e| {
            format!(
                "No se pudo canonicalizar directorio de trabajo del puente '{}': {}",
                ruta.display(),
                e
            )
        })?;
        return Ok(Some(canon));
    }
    Ok(std::env::current_dir().ok())
}

#[cfg(unix)]
unsafe fn acotar_rlimit_raw<FGet, FSet>(mut get: FGet, mut set: FSet, tope: u64)
where
    FGet: FnMut(*mut libc::rlimit) -> libc::c_int,
    FSet: FnMut(*const libc::rlimit) -> libc::c_int,
{
    let mut cur: libc::rlimit = std::mem::zeroed();
    if get(&mut cur) != 0 {
        return;
    }
    let tope_rlim = libc::rlim_t::try_from(tope).unwrap_or(libc::RLIM_INFINITY);
    let nuevo_max = if cur.rlim_max == libc::RLIM_INFINITY {
        tope_rlim
    } else {
        cur.rlim_max.min(tope_rlim)
    };
    let nuevo_cur = if cur.rlim_cur == libc::RLIM_INFINITY {
        nuevo_max
    } else {
        cur.rlim_cur.min(nuevo_max)
    };
    let nuevo = libc::rlimit {
        rlim_cur: nuevo_cur,
        rlim_max: nuevo_max,
    };
    let _ = set(&nuevo);
}

#[cfg(any(target_os = "linux", target_os = "android"))]
unsafe fn unshare_best_effort(flag: libc::c_int) -> std::io::Result<()> {
    if libc::unshare(flag) != 0 {
        let err = std::io::Error::last_os_error();
        if !matches!(
            err.raw_os_error(),
            Some(libc::EPERM)
                | Some(libc::ENOSYS)
                | Some(libc::EINVAL)
                | Some(libc::EACCES)
                | Some(libc::EOPNOTSUPP)
        ) {
            return Err(err);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn aplicar_aislamiento_unix(cmd: &mut Command, aislamiento: &ConfigAislamientoPuente) {
    use std::os::unix::process::CommandExt;

    let rlimit_fsize = aislamiento.rlimit_fsize_bytes;
    let rlimit_nofile = aislamiento.rlimit_nofile;
    let aislar_red = aislamiento.aislar_red;
    let aislar_ipc = aislamiento.aislar_ipc;

    // SAFETY: el closure de pre_exec captura solo primitivos Copy y ejecuta únicamente
    // syscalls async-signal-safe (setpgid, prctl, unshare, getrlimit/setrlimit) sin heap ni mutex.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }

            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                    let err = std::io::Error::last_os_error();
                    if !matches!(
                        err.raw_os_error(),
                        Some(libc::EINVAL)
                            | Some(libc::ENOSYS)
                            | Some(libc::EPERM)
                            | Some(libc::EACCES)
                    ) {
                        return Err(err);
                    }
                }
                if aislar_red {
                    unshare_best_effort(libc::CLONE_NEWNET)?;
                }
                if aislar_ipc {
                    unshare_best_effort(libc::CLONE_NEWIPC)?;
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            {
                let _ = (aislar_red, aislar_ipc);
            }

            acotar_rlimit_raw(
                |r| libc::getrlimit(libc::RLIMIT_CORE, r),
                |r| libc::setrlimit(libc::RLIMIT_CORE, r),
                0,
            );
            acotar_rlimit_raw(
                |r| libc::getrlimit(libc::RLIMIT_FSIZE, r),
                |r| libc::setrlimit(libc::RLIMIT_FSIZE, r),
                rlimit_fsize,
            );
            acotar_rlimit_raw(
                |r| libc::getrlimit(libc::RLIMIT_NOFILE, r),
                |r| libc::setrlimit(libc::RLIMIT_NOFILE, r),
                rlimit_nofile,
            );

            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn aplicar_aislamiento_unix(_cmd: &mut Command, _aislamiento: &ConfigAislamientoPuente) {}

fn construir_comando_aislado(
    runtime: &str,
    args: &[String],
    aislamiento: &ConfigAislamientoPuente,
) -> Result<Command, String> {
    let mut cmd = Command::new(runtime);
    cmd.args(args);
    cmd.env_clear();
    for var in VARS_ENTORNO_SEGURAS {
        if let Ok(val) = std::env::var(var) {
            cmd.env(var, val);
        }
    }
    cmd.env("LUX_PUENTE", "1");
    if let Some(dir) = resolver_dir_trabajo_seguro(aislamiento)? {
        cmd.current_dir(dir);
    }
    aplicar_aislamiento_unix(&mut cmd, aislamiento);
    Ok(cmd)
}

fn leer_con_limite<R: Read>(mut reader: R, limite: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let restante = limite.saturating_sub(out.len());
                if restante == 0 {
                    break;
                }
                let tomar = n.min(restante);
                out.extend_from_slice(&chunk[..tomar]);
            }
        }
    }
    out
}

#[cfg(unix)]
fn terminar_grupo_pid(raw_pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(raw_pid) {
        if pid > 0 {
            // SAFETY: pid > 0 validado; el hijo creó su propio grupo con setpgid(0, 0).
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
}

#[cfg(not(unix))]
fn terminar_grupo_pid(_raw_pid: u32) {}

#[cfg(unix)]
fn terminar_arbol_proceso(child: &mut std::process::Child) {
    terminar_grupo_pid(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(not(unix))]
fn terminar_arbol_proceso(child: &mut std::process::Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Ejecuta un proceso externo autorizado de forma puntual sin shell, con stdin y timeout.
pub fn ejecutar_puntual(
    caps: &Capacidades,
    runtime: &str,
    args: &[String],
    entrada: &str,
    timeout_ms: u64,
) -> Result<ResultadoPuente, String> {
    let aislamiento = ConfigAislamientoPuente::desde_capacidades(caps);
    ejecutar_puntual_con_config(caps, runtime, args, entrada, timeout_ms, &aislamiento)
}

/// Ejecuta un proceso externo autorizado aplicando configuración explícita de aislamiento.
pub fn ejecutar_puntual_con_config(
    caps: &Capacidades,
    runtime: &str,
    args: &[String],
    entrada: &str,
    timeout_ms: u64,
    aislamiento: &ConfigAislamientoPuente,
) -> Result<ResultadoPuente, String> {
    let rt = verificar_runtime_autorizado(caps, runtime)?;
    let mut cmd = construir_comando_aislado(&rt, args, aislamiento)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Error iniciando runtime '{}' en puente: {}", rt, e))?;

    if let Some(mut stdin) = child.stdin.take() {
        let datos = entrada.as_bytes().to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&datos);
            let _ = stdin.flush();
        });
    }

    let stdout_h = child
        .stdout
        .take()
        .map(|out| thread::spawn(move || leer_con_limite(out, MAX_SALIDA_PUENTE)));
    let stderr_h = child
        .stderr
        .take()
        .map(|err| thread::spawn(move || leer_con_limite(err, MAX_SALIDA_PUENTE)));

    let limite_tiempo = if timeout_ms == 0 {
        Duration::from_secs(30)
    } else {
        Duration::from_millis(timeout_ms)
    };
    let inicio = Instant::now();
    let mut expiro = false;
    let estado = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if inicio.elapsed() >= limite_tiempo {
                    expiro = true;
                    terminar_arbol_proceso(&mut child);
                    break None;
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                terminar_arbol_proceso(&mut child);
                break None;
            }
        }
    };

    let out_bytes = if expiro {
        Vec::new()
    } else {
        stdout_h.and_then(|h| h.join().ok()).unwrap_or_default()
    };
    let err_bytes = if expiro {
        Vec::new()
    } else {
        stderr_h.and_then(|h| h.join().ok()).unwrap_or_default()
    };

    let codigo = estado.and_then(|s| s.code()).unwrap_or(-1);
    let ok = !expiro && estado.map(|s| s.success()).unwrap_or(false);

    Ok(ResultadoPuente {
        ok,
        codigo,
        salida: String::from_utf8_lossy(&out_bytes).to_string(),
        error: String::from_utf8_lossy(&err_bytes).to_string(),
        timeout: expiro,
    })
}

// ==================== PROTOCOLO NDJSON PARA WORKERS PERSISTENTES ====================

fn escapar_json_texto(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn serializar_trama_ndjson(
    id: u64,
    corr_id: Option<u64>,
    origen: &str,
    asunto: &str,
    carga: &str,
) -> String {
    let corr_str = match corr_id {
        Some(c) => c.to_string(),
        None => "null".to_string(),
    };
    format!(
        "{{\"id\":{},\"corr_id\":{},\"origen\":{},\"asunto\":{},\"carga\":{}}}\n",
        id,
        corr_str,
        escapar_json_texto(origen),
        escapar_json_texto(asunto),
        escapar_json_texto(carga)
    )
}

struct RespuestaNdjson {
    corr_id: Option<u64>,
    carga: Option<String>,
    error: Option<String>,
}

fn saltar_espacios(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && matches!(bytes[*i], b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
}

fn leer_cadena_json(s: &str, i: &mut usize) -> Option<String> {
    let bytes = s.as_bytes();
    if *i >= bytes.len() || bytes[*i] != b'"' {
        return None;
    }
    *i += 1;
    let mut out = String::new();
    while *i < bytes.len() {
        let ch = s[*i..].chars().next()?;
        *i += ch.len_utf8();
        if ch == '"' {
            return Some(out);
        }
        if ch == '\\' {
            let esc = s[*i..].chars().next()?;
            *i += esc.len_utf8();
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                'u' => {
                    if *i + 4 > bytes.len() {
                        return None;
                    }
                    let hex = &s[*i..*i + 4];
                    *i += 4;
                    if let Some(c) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32) {
                        out.push(c);
                    }
                }
                otro => out.push(otro),
            }
        } else {
            out.push(ch);
        }
    }
    None
}

fn leer_valor_json_crudo(s: &str, i: &mut usize) -> Option<String> {
    let bytes = s.as_bytes();
    saltar_espacios(bytes, i);
    if *i >= bytes.len() {
        return None;
    }
    if bytes[*i] == b'"' {
        return leer_cadena_json(s, i);
    }
    let inicio = *i;
    if bytes[*i] == b'{' || bytes[*i] == b'[' {
        let mut prof = 0usize;
        let mut en_str = false;
        let mut esc = false;
        while *i < bytes.len() {
            let b = bytes[*i];
            *i += 1;
            if en_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    en_str = false;
                }
            } else {
                match b {
                    b'"' => en_str = true,
                    b'{' | b'[' => prof += 1,
                    b'}' | b']' => {
                        prof = prof.saturating_sub(1);
                        if prof == 0 {
                            return Some(s[inicio..*i].to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
        return None;
    }
    while *i < bytes.len()
        && !matches!(bytes[*i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n')
    {
        *i += 1;
    }
    Some(s[inicio..*i].to_string())
}

fn parsear_respuesta_ndjson(linea: &str) -> Option<RespuestaNdjson> {
    let s = linea.trim();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    saltar_espacios(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'{' {
        return None;
    }
    i += 1;
    let mut corr_id = None;
    let mut carga = None;
    let mut error = None;

    loop {
        saltar_espacios(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'}' {
            break;
        }
        let clave = leer_cadena_json(s, &mut i)?;
        saltar_espacios(bytes, &mut i);
        if i >= bytes.len() || bytes[i] != b':' {
            return None;
        }
        i += 1;
        let val = leer_valor_json_crudo(s, &mut i)?;
        match clave.as_str() {
            "corr_id" if val != "null" => {
                corr_id = val.parse::<u64>().ok();
            }
            "carga" if val != "null" => {
                carga = Some(val);
            }
            "error" if val != "null" && !val.is_empty() => {
                error = Some(val);
            }
            _ => {}
        }
        saltar_espacios(bytes, &mut i);
        if i < bytes.len() && bytes[i] == b',' {
            i += 1;
        } else {
            break;
        }
    }

    Some(RespuestaNdjson {
        corr_id,
        carga,
        error,
    })
}

type MapaPendientes = Arc<Mutex<HashMap<u64, mpsc::Sender<RespuestaPuente>>>>;

fn politica_a_texto(politica: PoliticaReinicio) -> &'static str {
    match politica {
        PoliticaReinicio::Nunca => "nunca",
        PoliticaReinicio::SiFalla => "si_falla",
        PoliticaReinicio::Siempre => "siempre",
    }
}

fn spawnear_proceso_puente(
    rt: &str,
    args: &[String],
    uri_norm: &str,
    pid: u64,
    aislamiento: &ConfigAislamientoPuente,
) -> Result<(Child, ChildStdin, ChildStdout, Option<ChildStderr>), String> {
    let mut cmd = construir_comando_aislado(rt, args, aislamiento)?;
    cmd.env("LUX_WORKER_URI", uri_norm)
        .env("LUX_WORKER_PID", pid.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Error lanzando trabajador '{}' en puente: {}", rt, e))?;

    let stdin_pipe = child
        .stdin
        .take()
        .ok_or_else(|| "No se pudo capturar stdin del trabajador".to_string())?;
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| "No se pudo capturar stdout del trabajador".to_string())?;
    let stderr_pipe = child.stderr.take();
    Ok((child, stdin_pipe, stdout_pipe, stderr_pipe))
}

struct EstadoTrabajador {
    estado: &'static str,
    detener: bool,
    activo: bool,
    os_pid: u32,
    reinicios: u32,
    fallos_consecutivos: u32,
    escalon_backoff: usize,
    backoff_ms: u64,
    ultimo_error: String,
    ultimo_inicio: Instant,
}

struct TrabajadorPuente {
    pid: u64,
    uri: String,
    politica: PoliticaReinicio,
    estado: Mutex<EstadoTrabajador>,
    cv_control: Condvar,
    stdin: Mutex<Option<BufWriter<ChildStdin>>>,
    pendientes: MapaPendientes,
    hijo: Mutex<Option<Child>>,
    nucleo: Arc<NucleoLux>,
}

impl TrabajadorPuente {
    fn debe_detener(&self) -> bool {
        self.estado.lock().unwrap().detener
    }

    fn esta_en_curso(&self) -> bool {
        let st = self.estado.lock().unwrap();
        !st.detener && (st.activo || st.estado == "reiniciando")
    }

    fn marcar_llamada_exitosa(&self) {
        if let Ok(mut st) = self.estado.lock() {
            st.escalon_backoff = 0;
            st.fallos_consecutivos = 0;
            st.backoff_ms = 0;
        }
    }

    fn instantanea_estado(&self) -> EstadoPuente {
        let st = self.estado.lock().unwrap();
        EstadoPuente {
            existe: true,
            uri: self.uri.clone(),
            estado: st.estado.to_string(),
            activo: st.activo,
            pid: self.pid,
            os_pid: st.os_pid,
            politica: politica_a_texto(self.politica).to_string(),
            reinicios: st.reinicios,
            backoff_ms: st.backoff_ms,
            ultimo_error: st.ultimo_error.clone(),
        }
    }

    fn esperar_listo_para_escribir(&self, max_espera: Duration) -> Result<(), String> {
        let limite = Instant::now() + max_espera;
        let mut st = self.estado.lock().unwrap();
        loop {
            if st.detener || st.estado == "detenido" || st.estado == "fallido" {
                return Err("El trabajador externo del puente ya no está activo".to_string());
            }
            if st.activo {
                return Ok(());
            }
            let restante = limite.saturating_duration_since(Instant::now());
            if restante.is_zero() {
                return Err(
                    "El trabajador externo del puente está reiniciando (tiempo agotado)"
                        .to_string(),
                );
            }
            let (nuevo, _) = self.cv_control.wait_timeout(st, restante).unwrap();
            st = nuevo;
        }
    }

    fn escribir_linea(&self, linea: &str, max_espera: Duration) -> Result<(), String> {
        self.esperar_listo_para_escribir(max_espera)?;
        let mut guard = self.stdin.lock().unwrap();
        let writer = guard
            .as_mut()
            .ok_or_else(|| "Canal stdin del trabajador cerrado".to_string())?;
        writer
            .write_all(linea.as_bytes())
            .and_then(|_| writer.flush())
            .map_err(|e| format!("Error enviando mensaje NDJSON al trabajador: {}", e))
    }

    fn drenar_pendientes(&self, motivo: &str) {
        if let Ok(mut pend) = self.pendientes.lock() {
            for (_, tx) in pend.drain() {
                let _ = tx.send(RespuestaPuente {
                    ok: false,
                    carga: String::new(),
                    error: motivo.to_string(),
                });
            }
        }
    }

    fn detener_interno(&self) {
        if let Ok(mut st) = self.estado.lock() {
            st.detener = true;
            st.activo = false;
            st.estado = "detenido";
            st.os_pid = 0;
            self.cv_control.notify_all();
        }
        if let Ok(mut guard) = self.stdin.lock() {
            let _ = guard.take();
        }
        self.drenar_pendientes("Trabajador puente detenido");
        if let Ok(mut child_guard) = self.hijo.lock() {
            if let Some(mut child) = child_guard.take() {
                let os_pid = child.id();
                let inicio = Instant::now();
                let mut salio = false;
                while inicio.elapsed() < Duration::from_millis(150) {
                    if let Ok(Some(_)) = child.try_wait() {
                        salio = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                if !salio {
                    terminar_arbol_proceso(&mut child);
                } else {
                    terminar_grupo_pid(os_pid);
                }
            }
        }
        let _ = self
            .nucleo
            .finalizar_proceso(self.pid, EstadoProceso::Detenido);
    }
}

fn leer_stdout_trabajador(trab: &TrabajadorPuente, stdout_pipe: ChildStdout) {
    let mut reader = BufReader::new(stdout_pipe);
    let mut linea = String::new();
    while !trab.debe_detener() {
        linea.clear();
        match reader.read_line(&mut linea) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if let Some(resp) = parsear_respuesta_ndjson(&linea) {
                    if let Some(cid) = resp.corr_id {
                        let tx_opt = trab.pendientes.lock().unwrap().remove(&cid);
                        if let Some(tx) = tx_opt {
                            let r = if let Some(err) = resp.error {
                                RespuestaPuente {
                                    ok: false,
                                    carga: resp.carga.unwrap_or_default(),
                                    error: err,
                                }
                            } else {
                                trab.marcar_llamada_exitosa();
                                RespuestaPuente {
                                    ok: true,
                                    carga: resp.carga.unwrap_or_default(),
                                    error: String::new(),
                                }
                            };
                            let _ = tx.send(r);
                        } else if let Some(c) = resp.carga {
                            trab.marcar_llamada_exitosa();
                            let _ = trab.nucleo.responder(cid, &c);
                        }
                    }
                }
            }
        }
    }
}

fn supervisar_trabajador(
    trab: Arc<TrabajadorPuente>,
    rt: String,
    args: Vec<String>,
    uri_norm: String,
    aislamiento: ConfigAislamientoPuente,
    mut stdout_pipe: ChildStdout,
    mut stderr_pipe: Option<ChildStderr>,
) {
    let pid = trab.pid;
    loop {
        if let Some(err_pipe) = stderr_pipe.take() {
            thread::Builder::new()
                .name(format!("lux-puente-err-{}", pid))
                .spawn(move || {
                    let _ = leer_con_limite(err_pipe, 64 * 1024);
                })
                .ok();
        }

        leer_stdout_trabajador(&trab, stdout_pipe);

        if let Ok(mut g) = trab.stdin.lock() {
            let _ = g.take();
        }

        let detenido_manual = trab.debe_detener();
        trab.drenar_pendientes(if detenido_manual {
            "Trabajador puente detenido"
        } else {
            "El trabajador externo cerró su salida"
        });

        let mut exit_ok = false;
        let mut msg_salida = "El trabajador externo cerró su salida".to_string();
        let child_opt = trab.hijo.lock().ok().and_then(|mut g| g.take());
        if let Some(mut child) = child_opt {
            let os_pid = child.id();
            if let Ok(status) = child.wait() {
                exit_ok = status.success();
                msg_salida = match status.code() {
                    Some(c) => format!("proceso finalizó con código {}", c),
                    None => "proceso terminado por señal externa (p. ej. SIGKILL)".to_string(),
                };
            }
            terminar_grupo_pid(os_pid);
        }

        if detenido_manual {
            break;
        }

        // Bucle de evaluación de política y reinicio con backoff progresivo cancelable
        let mut siguiente_pipes: Option<(ChildStdout, Option<ChildStderr>)> = None;
        let mut fallo_definitivo = false;
        loop {
            let retardo_ms = {
                let mut st = trab.estado.lock().unwrap();
                if st.detener {
                    break;
                }
                let es_fallo = !exit_ok;
                let debe_reiniciar = match trab.politica {
                    PoliticaReinicio::Nunca => false,
                    PoliticaReinicio::SiFalla => es_fallo,
                    PoliticaReinicio::Siempre => true,
                };
                if !debe_reiniciar {
                    st.activo = false;
                    st.os_pid = 0;
                    st.estado = if es_fallo { "fallido" } else { "detenido" };
                    if es_fallo {
                        st.ultimo_error = msg_salida.clone();
                    }
                    trab.cv_control.notify_all();
                    fallo_definitivo = es_fallo;
                    break;
                }

                if st.ultimo_inicio.elapsed() >= Duration::from_millis(VENTANA_ESTABILIDAD_MS) {
                    st.escalon_backoff = 0;
                    st.fallos_consecutivos = 0;
                }
                if st.fallos_consecutivos >= MAX_REINICIOS_CONSECUTIVOS {
                    st.activo = false;
                    st.os_pid = 0;
                    st.estado = "fallido";
                    st.ultimo_error = format!(
                        "Límite de reinicios consecutivos ({}) alcanzado: {}",
                        MAX_REINICIOS_CONSECUTIVOS, msg_salida
                    );
                    trab.cv_control.notify_all();
                    fallo_definitivo = true;
                    break;
                }

                let idx = st.escalon_backoff.min(BACKOFF_ESCALONES_MS.len() - 1);
                let espera_ms = BACKOFF_ESCALONES_MS[idx];
                st.activo = false;
                st.os_pid = 0;
                st.estado = "reiniciando";
                st.backoff_ms = espera_ms;
                st.ultimo_error = msg_salida.clone();
                trab.cv_control.notify_all();

                let limite = Instant::now() + Duration::from_millis(espera_ms);
                while !st.detener {
                    let restante = limite.saturating_duration_since(Instant::now());
                    if restante.is_zero() {
                        break;
                    }
                    let (nuevo_st, res) = trab.cv_control.wait_timeout(st, restante).unwrap();
                    st = nuevo_st;
                    if res.timed_out() {
                        break;
                    }
                }
                if st.detener {
                    break;
                }
                st.fallos_consecutivos += 1;
                st.escalon_backoff = (st.escalon_backoff + 1).min(BACKOFF_ESCALONES_MS.len() - 1);
                espera_ms
            };

            let _ = retardo_ms;
            match spawnear_proceso_puente(&rt, &args, &uri_norm, pid, &aislamiento) {
                Ok((mut nuevo_child, nuevo_stdin, nuevo_stdout, nuevo_stderr)) => {
                    let nuevo_os_pid = nuevo_child.id();
                    if trab.debe_detener() {
                        terminar_arbol_proceso(&mut nuevo_child);
                        break;
                    }
                    *trab.stdin.lock().unwrap() = Some(BufWriter::new(nuevo_stdin));
                    *trab.hijo.lock().unwrap() = Some(nuevo_child);
                    {
                        let mut st = trab.estado.lock().unwrap();
                        if st.detener {
                            drop(st);
                            if let Ok(mut g) = trab.hijo.lock() {
                                if let Some(mut ch) = g.take() {
                                    terminar_arbol_proceso(&mut ch);
                                }
                            }
                            break;
                        }
                        st.activo = true;
                        st.estado = "activo";
                        st.os_pid = nuevo_os_pid;
                        st.reinicios += 1;
                        st.ultimo_inicio = Instant::now();
                        trab.cv_control.notify_all();
                    }
                    siguiente_pipes = Some((nuevo_stdout, nuevo_stderr));
                    break;
                }
                Err(e) => {
                    exit_ok = false;
                    msg_salida = e;
                }
            }
        }

        match siguiente_pipes {
            Some((out_p, err_p)) => {
                stdout_pipe = out_p;
                stderr_pipe = err_p;
            }
            None => {
                let estado_proc = if fallo_definitivo {
                    let motivo = trab.estado.lock().unwrap().ultimo_error.clone();
                    EstadoProceso::Fallido(motivo)
                } else {
                    EstadoProceso::Detenido
                };
                let _ = trab.nucleo.finalizar_proceso(pid, estado_proc);
                break;
            }
        }
    }
}

pub struct GestorPuente {
    siguiente_corr: AtomicU64,
    trabajadores: Mutex<HashMap<String, Arc<TrabajadorPuente>>>,
}

impl GestorPuente {
    pub fn nuevo() -> Arc<Self> {
        Arc::new(Self {
            siguiente_corr: AtomicU64::new(1_000_000_000),
            trabajadores: Mutex::new(HashMap::new()),
        })
    }

    pub fn lanzar(
        &self,
        caps: &Capacidades,
        nucleo: &Arc<NucleoLux>,
        padre_pid: u64,
        uri: &str,
        runtime: &str,
        args: &[String],
    ) -> Result<u64, String> {
        self.lanzar_con_politica(
            caps,
            nucleo,
            padre_pid,
            uri,
            runtime,
            args,
            PoliticaReinicio::SiFalla,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lanzar_con_politica(
        &self,
        caps: &Capacidades,
        nucleo: &Arc<NucleoLux>,
        padre_pid: u64,
        uri: &str,
        runtime: &str,
        args: &[String],
        politica: PoliticaReinicio,
    ) -> Result<u64, String> {
        let aislamiento = ConfigAislamientoPuente::desde_capacidades(caps);
        self.lanzar_con_config(
            caps,
            nucleo,
            padre_pid,
            uri,
            runtime,
            args,
            politica,
            &aislamiento,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lanzar_con_config(
        &self,
        caps: &Capacidades,
        nucleo: &Arc<NucleoLux>,
        padre_pid: u64,
        uri: &str,
        runtime: &str,
        args: &[String],
        politica: PoliticaReinicio,
        aislamiento: &ConfigAislamientoPuente,
    ) -> Result<u64, String> {
        let rt = verificar_runtime_autorizado(caps, runtime)?;
        let uri_norm = uri.trim().to_string();
        if uri_norm.is_empty() {
            return Err("La URI del trabajador puente no puede estar vacía".to_string());
        }

        // Evitar duplicados vivos o en recuperación en la misma URI
        {
            let mut mapa = self.trabajadores.lock().unwrap();
            if let Some(prev) = mapa.get(&uri_norm) {
                if prev.esta_en_curso() {
                    return Err(format!(
                        "Ya existe un trabajador puente activo en '{}'",
                        uri_norm
                    ));
                }
                mapa.remove(&uri_norm);
            }
        }

        let pid = nucleo.registrar_proceso(
            if padre_pid > 0 { Some(padre_pid) } else { None },
            &uri_norm,
            Capacidades::default(),
            0,
            PoliticaReinicio::Nunca,
        )?;

        let (child, stdin_pipe, stdout_pipe, stderr_pipe) =
            match spawnear_proceso_puente(&rt, args, &uri_norm, pid, aislamiento) {
                Ok(res) => res,
                Err(e) => {
                    let _ = nucleo.finalizar_proceso(pid, EstadoProceso::Detenido);
                    return Err(e);
                }
            };

        let os_pid = child.id();
        let trab = Arc::new(TrabajadorPuente {
            pid,
            uri: uri_norm.clone(),
            politica,
            estado: Mutex::new(EstadoTrabajador {
                estado: "activo",
                detener: false,
                activo: true,
                os_pid,
                reinicios: 0,
                fallos_consecutivos: 0,
                escalon_backoff: 0,
                backoff_ms: 0,
                ultimo_error: String::new(),
                ultimo_inicio: Instant::now(),
            }),
            cv_control: Condvar::new(),
            stdin: Mutex::new(Some(BufWriter::new(stdin_pipe))),
            pendientes: Arc::new(Mutex::new(HashMap::new())),
            hijo: Mutex::new(Some(child)),
            nucleo: Arc::clone(nucleo),
        });

        // Hilo supervisor (lee NDJSON de stdout y auto-recupera con backoff progresivo)
        let trab_sup = Arc::clone(&trab);
        let rt_sup = rt;
        let args_sup = args.to_vec();
        let uri_sup = uri_norm.clone();
        let aislamiento_sup = aislamiento.clone();
        if let Err(e) = thread::Builder::new()
            .name(format!("lux-puente-sup-{}", pid))
            .spawn(move || {
                supervisar_trabajador(
                    trab_sup,
                    rt_sup,
                    args_sup,
                    uri_sup,
                    aislamiento_sup,
                    stdout_pipe,
                    stderr_pipe,
                );
            })
        {
            trab.detener_interno();
            return Err(format!("Error iniciando hilo supervisor de puente: {}", e));
        }

        // Hilo puente IPC: reenvía mensajes del buzón de NucleoLux hacia stdin del trabajador
        let trab_ipc = Arc::clone(&trab);
        if let Err(e) = thread::Builder::new()
            .name(format!("lux-puente-ipc-{}", pid))
            .spawn(move || loop {
                {
                    let mut st = trab_ipc.estado.lock().unwrap();
                    while !st.detener && !st.activo {
                        if st.estado == "detenido" || st.estado == "fallido" {
                            return;
                        }
                        let (nuevo, _) = trab_ipc
                            .cv_control
                            .wait_timeout(st, Duration::from_millis(50))
                            .unwrap();
                        st = nuevo;
                    }
                    if st.detener {
                        return;
                    }
                }

                match trab_ipc.nucleo.recibir(pid, 40) {
                    Ok(Some(msg)) => {
                        let trama = serializar_trama_ndjson(
                            msg.id,
                            msg.corr_id,
                            &msg.origen_uri,
                            &msg.asunto,
                            &msg.carga,
                        );
                        let _ = match trab_ipc.stdin.lock() {
                            Ok(mut g) => match g.as_mut() {
                                Some(w) => w
                                    .write_all(trama.as_bytes())
                                    .and_then(|_| w.flush())
                                    .is_err(),
                                None => true,
                            },
                            Err(_) => true,
                        };
                    }
                    Ok(None) => continue,
                    Err(_) => break,
                }
            })
        {
            trab.detener_interno();
            return Err(format!("Error iniciando hilo IPC de puente: {}", e));
        }

        self.trabajadores.lock().unwrap().insert(uri_norm, trab);
        Ok(pid)
    }

    pub fn estado(&self, uri: &str) -> EstadoPuente {
        let uri_norm = uri.trim();
        let trab = self.trabajadores.lock().unwrap().get(uri_norm).cloned();
        match trab {
            Some(t) => t.instantanea_estado(),
            None => EstadoPuente {
                existe: false,
                uri: uri_norm.to_string(),
                estado: "inexistente".to_string(),
                activo: false,
                pid: 0,
                os_pid: 0,
                politica: "nunca".to_string(),
                reinicios: 0,
                backoff_ms: 0,
                ultimo_error: String::new(),
            },
        }
    }

    pub fn llamar(
        &self,
        uri: &str,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<RespuestaPuente, String> {
        let trab = self
            .trabajadores
            .lock()
            .unwrap()
            .get(uri.trim())
            .cloned()
            .ok_or_else(|| format!("No existe trabajador puente registrado en '{}'", uri))?;

        let espera_ms = if timeout_ms == 0 { 5000 } else { timeout_ms };
        let espera = Duration::from_millis(espera_ms);
        let corr_id = self.siguiente_corr.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        trab.pendientes.lock().unwrap().insert(corr_id, tx);

        let trama = serializar_trama_ndjson(corr_id, Some(corr_id), "lux://puente", asunto, carga);
        if let Err(e) = trab.escribir_linea(&trama, espera) {
            trab.pendientes.lock().unwrap().remove(&corr_id);
            return Err(e);
        }

        match rx.recv_timeout(espera) {
            Ok(resp) => Ok(resp),
            Err(_) => {
                trab.pendientes.lock().unwrap().remove(&corr_id);
                Ok(RespuestaPuente {
                    ok: false,
                    carga: String::new(),
                    error: format!(
                        "Tiempo de espera agotado ({} ms) llamando a '{}'",
                        espera.as_millis(),
                        uri
                    ),
                })
            }
        }
    }

    pub fn detener(&self, uri: &str) -> bool {
        let trab = self.trabajadores.lock().unwrap().remove(uri.trim());
        match trab {
            Some(t) => {
                t.detener_interno();
                true
            }
            None => false,
        }
    }
}

impl Drop for GestorPuente {
    fn drop(&mut self) {
        if let Ok(mut mapa) = self.trabajadores.lock() {
            for (_, trab) in mapa.drain() {
                trab.detener_interno();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v40_puente_lista_blanca_y_atenuacion() {
        let mut padre = Capacidades::default();
        padre.agregar_puente(Some("python3"));
        padre.agregar_puente(Some("bash"));

        assert!(verificar_runtime_autorizado(&padre, "python3").is_ok());
        assert!(verificar_runtime_autorizado(&padre, "bash").is_ok());
        assert!(verificar_runtime_autorizado(&padre, "php").is_err());
        assert!(verificar_runtime_autorizado(&padre, "/bin/bash").is_err());
        assert!(verificar_runtime_autorizado(&padre, "../python3").is_err());

        // Atenuación: hijo con subconjunto pasa; hijo con escalada o libre falla
        let mut hijo_ok = Capacidades::default();
        hijo_ok.agregar_puente(Some("python3"));
        assert!(hijo_ok.es_subconjunto_de(&padre).is_ok());

        let mut hijo_escala = Capacidades::default();
        hijo_escala.agregar_puente(Some("java"));
        assert!(hijo_escala.es_subconjunto_de(&padre).is_err());

        let mut hijo_libre = Capacidades::default();
        hijo_libre.agregar_puente(None);
        assert!(hijo_libre.es_subconjunto_de(&padre).is_err());

        // Serialización y parseo en lux.permisos
        let texto = padre.serializar_permisos();
        assert!(texto.contains("puente(python3)"));
        assert!(texto.contains("puente(bash)"));
        let parseado = Capacidades::desde_permisos(Some(&texto));
        assert!(parseado.puente);
        assert!(!parseado.puente_libre);
        assert_eq!(parseado.runtimes_puente, vec!["python3", "bash"]);
    }

    #[cfg(unix)]
    #[test]
    fn test_v401_puente_timeout_mata_subprocesos_nietos() {
        let caps = Capacidades {
            puente: true,
            runtimes_puente: vec!["sh".to_string()],
            ..Default::default()
        };

        let t0 = Instant::now();
        let res = ejecutar_puntual(
            &caps,
            "sh",
            &["-c".to_string(), "sleep 5 & wait".to_string()],
            "",
            150,
        )
        .unwrap();

        assert!(res.timeout);
        assert!(!res.ok);
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn test_v40_puente_ejecutar_sh_y_timeout() {
        let mut caps = Capacidades::default();
        caps.agregar_puente(Some("sh"));

        // Ejecución puntual con stdin y verificación de entorno limpio
        let res = ejecutar_puntual(
            &caps,
            "sh",
            &[
                "-c".to_string(),
                "read linea; echo \"ECO:$linea|$LUX_PUENTE\"".to_string(),
            ],
            "hola_lux\n",
            3000,
        )
        .unwrap();
        assert!(res.ok);
        assert_eq!(res.codigo, 0);
        assert!(!res.timeout);
        assert_eq!(res.salida.trim(), "ECO:hola_lux|1");

        // Timeout limpio en proceso lento
        let t0 = Instant::now();
        let res_to = ejecutar_puntual(
            &caps,
            "sh",
            &["-c".to_string(), "sleep 5".to_string()],
            "",
            120,
        )
        .unwrap();
        assert!(!res_to.ok);
        assert!(res_to.timeout);
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn test_puente_ndjson_entradas_invalidas_y_campos_borde() {
        assert!(parsear_respuesta_ndjson("").is_none());
        assert!(parsear_respuesta_ndjson("   \n\t").is_none());
        assert!(parsear_respuesta_ndjson("log suelto del worker").is_none());
        assert!(parsear_respuesta_ndjson("[1, 2, 3]").is_none());
        assert!(parsear_respuesta_ndjson("{\"corr_id\" 7}").is_none());
        assert!(parsear_respuesta_ndjson("{\"carga\":\"sin cerrar}").is_none());
        assert!(parsear_respuesta_ndjson("{\"carga\":\"\\u12\"}").is_none());
        assert!(parsear_respuesta_ndjson("{\"carga\":{\"a\":[1").is_none());

        let r_borde =
            parsear_respuesta_ndjson("{\"corr_id\":\"no_num\",\"carga\":\"ok\",\"error\":\"\"}")
                .expect("objeto con campos borde debe parsear");
        assert_eq!(r_borde.corr_id, None);
        assert_eq!(r_borde.carga.as_deref(), Some("ok"));
        assert_eq!(r_borde.error, None);

        let r_null =
            parsear_respuesta_ndjson("{\"corr_id\":null,\"carga\":{\"k\":\"}\"},\"error\":null}")
                .expect("objeto con null y carga anidada debe parsear");
        assert_eq!(r_null.corr_id, None);
        assert_eq!(r_null.carga.as_deref(), Some("{\"k\":\"}\"}"));
        assert_eq!(r_null.error, None);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_puente_autorecuperacion_sigkill_y_backoff_cancelable() {
        let gestor = GestorPuente::nuevo();
        let nucleo = NucleoLux::nuevo(crate::kernel::ConfigKernel::default());
        let mut caps = Capacidades::default();
        caps.agregar_puente(Some("sh"));

        let uri = "lux://proc/sh_resiliente";
        let script = r#"while IFS= read -r l; do cid=${l#*corr_id*:}; cid=${cid%%,*}; echo '{"corr_id":'$cid',"carga":"os_pid='$$'"}'; done"#;

        let t0 = Instant::now();
        let pid = gestor
            .lanzar(
                &caps,
                &nucleo,
                0,
                uri,
                "sh",
                &["-c".to_string(), script.to_string()],
            )
            .expect("debe lanzar worker sh resiliente");
        assert!(pid > 0);

        let est1 = gestor.estado(uri);
        assert!(est1.existe);
        assert!(est1.activo);
        assert_eq!(est1.estado, "activo");
        assert_eq!(est1.politica, "si_falla");
        assert_eq!(est1.reinicios, 0);
        assert!(est1.os_pid > 0);

        let r1 = gestor
            .llamar(uri, "ping", "", 1500)
            .expect("primera llamada debe responder");
        assert!(r1.ok);
        assert_eq!(r1.carga, format!("os_pid={}", est1.os_pid));

        // Matar el proceso hijo con SIGKILL usando `kill -9` vía PATH
        let kill_st = Command::new("kill")
            .args(["-9", &est1.os_pid.to_string()])
            .status()
            .expect("comando kill debe ejecutarse");
        assert!(kill_st.success());

        // Esperar recuperación con backoff progresivo (< 2s)
        let mut est2 = gestor.estado(uri);
        let limite = Instant::now() + Duration::from_millis(1800);
        while Instant::now() < limite {
            if est2.activo && est2.reinicios >= 1 && est2.os_pid > 0 && est2.os_pid != est1.os_pid {
                break;
            }
            thread::sleep(Duration::from_millis(10));
            est2 = gestor.estado(uri);
        }

        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "la recuperación tardó {:?}",
            t0.elapsed()
        );
        assert!(est2.activo, "estado tras SIGKILL: {:?}", est2);
        assert_eq!(est2.estado, "activo");
        assert!(est2.reinicios >= 1);
        assert_ne!(est2.os_pid, est1.os_pid);

        // Tras llamada exitosa se reinicia el escalón de backoff
        let r2 = gestor
            .llamar(uri, "ping", "", 1500)
            .expect("segunda llamada tras SIGKILL debe responder");
        assert!(r2.ok);
        assert_eq!(r2.carga, format!("os_pid={}", est2.os_pid));
        assert_eq!(gestor.estado(uri).backoff_ms, 0);

        assert!(gestor.detener(uri));
        let est_fin = gestor.estado(uri);
        assert!(!est_fin.activo);
        assert_eq!(est_fin.estado, "inexistente");
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_puente_detener_cancela_backoff_al_instante() {
        let gestor = GestorPuente::nuevo();
        let nucleo = NucleoLux::nuevo(crate::kernel::ConfigKernel::default());
        let mut caps = Capacidades::default();
        caps.agregar_puente(Some("sh"));

        let uri = "lux://proc/sh_falla_backoff";
        gestor
            .lanzar_con_politica(
                &caps,
                &nucleo,
                0,
                uri,
                "sh",
                &["-c".to_string(), "exit 1".to_string()],
                PoliticaReinicio::SiFalla,
            )
            .expect("debe lanzar worker con fallo inmediato");

        // Esperar a que avance al escalón largo de backoff (400ms o 1000ms)
        let limite = Instant::now() + Duration::from_millis(1200);
        loop {
            let est = gestor.estado(uri);
            if est.estado == "reiniciando" && est.backoff_ms >= 400 {
                break;
            }
            assert!(
                Instant::now() < limite,
                "no entró en backoff >= 400ms a tiempo: {:?}",
                est
            );
            thread::sleep(Duration::from_millis(10));
        }

        let t_stop = Instant::now();
        assert!(gestor.detener(uri));
        assert!(
            t_stop.elapsed() < Duration::from_millis(200),
            "detener() bloqueó {:?} durante el backoff",
            t_stop.elapsed()
        );
    }

    #[cfg(unix)]
    fn esperar_pid_muerto(pid_raw: i32) {
        let pid = pid_raw as libc::pid_t;
        let limite = Instant::now() + Duration::from_millis(800);
        loop {
            // SAFETY: señal 0 solo consulta la existencia del PID capturado en el test sin enviar señal.
            let rc = unsafe { libc::kill(pid, 0) };
            if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return;
            }
            assert!(
                Instant::now() < limite,
                "proceso nieto {} siguió vivo tras limpieza del grupo",
                pid_raw
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_v46_puente_aislamiento_rlimits_y_timeout_sin_huerfanos() {
        static CONTADOR_PUENTE_TMP: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "lux_puente_iso_{}_{}",
            std::process::id(),
            CONTADOR_PUENTE_TMP.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_canon = std::fs::canonicalize(&dir).unwrap();

        let mut caps = Capacidades::default();
        caps.agregar_puente(Some("sh"));

        let cfg = ConfigAislamientoPuente {
            dir_trabajo: Some(dir.clone()),
            aislar_red: true,
            aislar_ipc: true,
            ..Default::default()
        };

        // 1. Ejecución normal: verificar rlimits, current_dir confinado, env_clear() y degradación segura de unshare
        let res_ok = ejecutar_puntual_con_config(
            &caps,
            "sh",
            &[
                "-c".to_string(),
                "printf '%s|%s|%s|%s|%s' \"$(ulimit -c)\" \"$(ulimit -n)\" \"$(pwd)\" \"$LUX_PUENTE\" \"${CARGO_PKG_NAME:-}\""
                    .to_string(),
            ],
            "",
            3000,
            &cfg,
        )
        .expect("ejecución normal con aislamiento debe funcionar");
        assert!(res_ok.ok, "falló ejecución normal: {:?}", res_ok);
        let partes: Vec<&str> = res_ok.salida.trim().split('|').collect();
        assert_eq!(partes.len(), 5, "salida inesperada: {:?}", res_ok.salida);
        assert_eq!(partes[0], "0", "RLIMIT_CORE debe ser 0");
        let nofile: u64 = partes[1].parse().expect("ulimit -n numérico");
        assert!(nofile <= 256, "RLIMIT_NOFILE={} excede 256", nofile);
        assert_eq!(Path::new(partes[2]), dir_canon.as_path());
        assert_eq!(partes[3], "1");
        assert_eq!(
            partes[4], "",
            "CARGO_PKG_NAME no debe filtrarse tras env_clear()"
        );

        // 2. Timeout mata al árbol completo (incluyendo subproceso nieto desacoplado de stdout)
        let pid_file = dir.join("nieto.pid");
        let res_to = ejecutar_puntual_con_config(
            &caps,
            "sh",
            &[
                "-c".to_string(),
                "sleep 20 >/dev/null 2>&1 & printf '%s\\n' \"$!\" > nieto.pid; exec sleep 20"
                    .to_string(),
            ],
            "",
            350,
            &cfg,
        )
        .expect("ejecución con timeout debe retornar ResultadoPuente");
        assert!(res_to.timeout);
        assert!(!res_to.ok);

        let pid_txt = std::fs::read_to_string(&pid_file).expect("debe haberse escrito nieto.pid");
        let pid_nieto: i32 = pid_txt.trim().parse().expect("PID nieto válido");
        assert!(pid_nieto > 0);
        esperar_pid_muerto(pid_nieto);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_v46_puente_worker_detener_mata_subprocesos_hijos_y_confina_cwd() {
        static CONTADOR_PUENTE_W: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "lux_puente_wiso_{}_{}",
            std::process::id(),
            CONTADOR_PUENTE_W.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir_canon = std::fs::canonicalize(&dir).unwrap();

        let gestor = GestorPuente::nuevo();
        let nucleo = NucleoLux::nuevo(crate::kernel::ConfigKernel::default());
        let mut caps = Capacidades::default();
        caps.agregar_puente(Some("sh"));

        let cfg = ConfigAislamientoPuente {
            dir_trabajo: Some(dir.clone()),
            aislar_red: true,
            aislar_ipc: true,
            ..Default::default()
        };

        let uri = "lux://proc/sh_aislado";
        let script = r#"sleep 20 >/dev/null 2>&1 & printf '%s\n' "$!" > worker_nieto.pid; while IFS= read -r l; do cid=${l#*corr_id*:}; cid=${cid%%,*}; echo '{"corr_id":'$cid',"carga":"'"$(pwd)"'"}'; done"#;

        gestor
            .lanzar_con_config(
                &caps,
                &nucleo,
                0,
                uri,
                "sh",
                &["-c".to_string(), script.to_string()],
                PoliticaReinicio::Nunca,
                &cfg,
            )
            .expect("debe lanzar worker aislado");

        let resp = gestor
            .llamar(uri, "pwd", "", 2000)
            .expect("llamada al worker debe responder");
        assert!(resp.ok, "respuesta inválida: {:?}", resp);
        assert_eq!(Path::new(resp.carga.trim()), dir_canon.as_path());

        let pid_txt =
            std::fs::read_to_string(dir.join("worker_nieto.pid")).expect("worker_nieto.pid");
        let pid_nieto: i32 = pid_txt.trim().parse().expect("PID nieto worker válido");
        assert!(pid_nieto > 0);

        assert!(gestor.detener(uri));
        esperar_pid_muerto(pid_nieto);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_v46_puente_rechaza_dir_trabajo_symlink_o_inexistente() {
        let dir = std::env::temp_dir().join(format!("lux_puente_bad_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real");
        let sym = dir.join("sym");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &sym).unwrap();

        let mut caps = Capacidades::default();
        caps.agregar_puente(Some("sh"));

        let cfg_sym = ConfigAislamientoPuente {
            dir_trabajo: Some(sym),
            ..Default::default()
        };
        let err_sym = ejecutar_puntual_con_config(
            &caps,
            "sh",
            &["-c".to_string(), "echo no".to_string()],
            "",
            1000,
            &cfg_sym,
        )
        .expect_err("debe rechazar dir_trabajo symlink");
        assert!(err_sym.contains("symlink"), "error inesperado: {}", err_sym);

        let cfg_missing = ConfigAislamientoPuente {
            dir_trabajo: Some(dir.join("no_existe")),
            ..Default::default()
        };
        assert!(ejecutar_puntual_con_config(
            &caps,
            "sh",
            &["-c".to_string(), "echo no".to_string()],
            "",
            1000,
            &cfg_missing,
        )
        .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
