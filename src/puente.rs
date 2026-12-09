use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::ast::Capacidades;
use crate::kernel::{EstadoProceso, NucleoLux, PoliticaReinicio};

const MAX_SALIDA_PUENTE: usize = 4 * 1024 * 1024;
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

fn construir_comando_seguro(runtime: &str, args: &[String]) -> Command {
    let mut cmd = Command::new(runtime);
    cmd.args(args);
    cmd.env_clear();
    for var in VARS_ENTORNO_SEGURAS {
        if let Ok(val) = std::env::var(var) {
            cmd.env(var, val);
        }
    }
    cmd.env("LUX_PUENTE", "1");
    cmd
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
fn aislar_grupo_proceso(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
fn aislar_grupo_proceso(_cmd: &mut std::process::Command) {}

#[cfg(unix)]
fn terminar_arbol_proceso(child: &mut std::process::Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        if pid > 0 {
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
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
    let rt = verificar_runtime_autorizado(caps, runtime)?;
    let mut cmd = construir_comando_seguro(&rt, args);
    aislar_grupo_proceso(&mut cmd);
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

struct TrabajadorPuente {
    pid: u64,
    detener: Arc<AtomicBool>,
    vivo: Arc<AtomicBool>,
    stdin: Arc<Mutex<Option<BufWriter<ChildStdin>>>>,
    pendientes: MapaPendientes,
    hijo: Mutex<Option<Child>>,
    nucleo: Arc<NucleoLux>,
}

impl TrabajadorPuente {
    fn escribir_linea(&self, linea: &str) -> Result<(), String> {
        if !self.vivo.load(Ordering::Relaxed) {
            return Err("El trabajador externo del puente ya no está activo".to_string());
        }
        let mut guard = self.stdin.lock().unwrap();
        let writer = guard
            .as_mut()
            .ok_or_else(|| "Canal stdin del trabajador cerrado".to_string())?;
        writer
            .write_all(linea.as_bytes())
            .and_then(|_| writer.flush())
            .map_err(|e| format!("Error enviando mensaje NDJSON al trabajador: {}", e))
    }

    fn detener_interno(&self) {
        self.detener.store(true, Ordering::Relaxed);
        self.vivo.store(false, Ordering::Relaxed);
        if let Ok(mut guard) = self.stdin.lock() {
            let _ = guard.take();
        }
        if let Ok(mut pend) = self.pendientes.lock() {
            for (_, tx) in pend.drain() {
                let _ = tx.send(RespuestaPuente {
                    ok: false,
                    carga: String::new(),
                    error: "Trabajador puente detenido".to_string(),
                });
            }
        }
        if let Ok(mut child_guard) = self.hijo.lock() {
            if let Some(mut child) = child_guard.take() {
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
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        let _ = self
            .nucleo
            .finalizar_proceso(self.pid, EstadoProceso::Detenido);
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
        let rt = verificar_runtime_autorizado(caps, runtime)?;
        let uri_norm = uri.trim().to_string();
        if uri_norm.is_empty() {
            return Err("La URI del trabajador puente no puede estar vacía".to_string());
        }

        // Evitar duplicados vivos en la misma URI
        {
            let mut mapa = self.trabajadores.lock().unwrap();
            if let Some(prev) = mapa.get(&uri_norm) {
                if prev.vivo.load(Ordering::Relaxed) {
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

        let mut cmd = construir_comando_seguro(&rt, args);
        cmd.env("LUX_WORKER_URI", &uri_norm)
            .env("LUX_WORKER_PID", pid.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = nucleo.finalizar_proceso(pid, EstadoProceso::Detenido);
                return Err(format!(
                    "Error lanzando trabajador '{}' en puente: {}",
                    rt, e
                ));
            }
        };

        let stdin_pipe = child
            .stdin
            .take()
            .ok_or_else(|| "No se pudo capturar stdin del trabajador".to_string())?;
        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| "No se pudo capturar stdout del trabajador".to_string())?;
        let stderr_pipe = child.stderr.take();

        let detener = Arc::new(AtomicBool::new(false));
        let vivo = Arc::new(AtomicBool::new(true));
        let stdin_arc = Arc::new(Mutex::new(Some(BufWriter::new(stdin_pipe))));
        let pendientes: MapaPendientes = Arc::new(Mutex::new(HashMap::new()));

        // Hilo drenador de stderr para evitar bloqueos por buffer lleno
        if let Some(err_pipe) = stderr_pipe {
            thread::Builder::new()
                .name(format!("lux-puente-err-{}", pid))
                .spawn(move || {
                    let _ = leer_con_limite(err_pipe, 64 * 1024);
                })
                .ok();
        }

        // Hilo lector de stdout (NDJSON -> respuestas puente_llamar o NucleoLux::responder)
        let det_rx = Arc::clone(&detener);
        let vivo_rx = Arc::clone(&vivo);
        let pend_rx = Arc::clone(&pendientes);
        let nuc_rx = Arc::clone(nucleo);
        thread::Builder::new()
            .name(format!("lux-puente-rx-{}", pid))
            .spawn(move || {
                let mut reader = BufReader::new(stdout_pipe);
                let mut linea = String::new();
                while !det_rx.load(Ordering::Relaxed) {
                    linea.clear();
                    match reader.read_line(&mut linea) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if let Some(resp) = parsear_respuesta_ndjson(&linea) {
                                if let Some(cid) = resp.corr_id {
                                    let tx_opt = pend_rx.lock().unwrap().remove(&cid);
                                    if let Some(tx) = tx_opt {
                                        let r = if let Some(err) = resp.error {
                                            RespuestaPuente {
                                                ok: false,
                                                carga: resp.carga.unwrap_or_default(),
                                                error: err,
                                            }
                                        } else {
                                            RespuestaPuente {
                                                ok: true,
                                                carga: resp.carga.unwrap_or_default(),
                                                error: String::new(),
                                            }
                                        };
                                        let _ = tx.send(r);
                                    } else if let Some(c) = resp.carga {
                                        let _ = nuc_rx.responder(cid, &c);
                                    }
                                }
                            }
                        }
                    }
                }
                vivo_rx.store(false, Ordering::Relaxed);
                if let Ok(mut pend) = pend_rx.lock() {
                    for (_, tx) in pend.drain() {
                        let _ = tx.send(RespuestaPuente {
                            ok: false,
                            carga: String::new(),
                            error: "El trabajador externo cerró su salida".to_string(),
                        });
                    }
                }
                let _ = nuc_rx.finalizar_proceso(pid, EstadoProceso::Detenido);
            })
            .map_err(|e| format!("Error iniciando hilo lector de puente: {}", e))?;

        // Hilo puente IPC: reenvía mensajes del buzón de NucleoLux hacia stdin del trabajador
        let det_ipc = Arc::clone(&detener);
        let vivo_ipc = Arc::clone(&vivo);
        let stdin_ipc = Arc::clone(&stdin_arc);
        let nuc_ipc = Arc::clone(nucleo);
        thread::Builder::new()
            .name(format!("lux-puente-ipc-{}", pid))
            .spawn(move || {
                while !det_ipc.load(Ordering::Relaxed) && vivo_ipc.load(Ordering::Relaxed) {
                    match nuc_ipc.recibir(pid, 40) {
                        Ok(Some(msg)) => {
                            let trama = serializar_trama_ndjson(
                                msg.id,
                                msg.corr_id,
                                &msg.origen_uri,
                                &msg.asunto,
                                &msg.carga,
                            );
                            let fallo = match stdin_ipc.lock() {
                                Ok(mut g) => match g.as_mut() {
                                    Some(w) => w
                                        .write_all(trama.as_bytes())
                                        .and_then(|_| w.flush())
                                        .is_err(),
                                    None => true,
                                },
                                Err(_) => true,
                            };
                            if fallo {
                                vivo_ipc.store(false, Ordering::Relaxed);
                                break;
                            }
                        }
                        Ok(None) => continue,
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("Error iniciando hilo IPC de puente: {}", e))?;

        let trab = Arc::new(TrabajadorPuente {
            pid,
            detener,
            vivo,
            stdin: stdin_arc,
            pendientes,
            hijo: Mutex::new(Some(child)),
            nucleo: Arc::clone(nucleo),
        });

        self.trabajadores.lock().unwrap().insert(uri_norm, trab);
        Ok(pid)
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

        let corr_id = self.siguiente_corr.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        trab.pendientes.lock().unwrap().insert(corr_id, tx);

        let trama = serializar_trama_ndjson(corr_id, Some(corr_id), "lux://puente", asunto, carga);
        if let Err(e) = trab.escribir_linea(&trama) {
            trab.pendientes.lock().unwrap().remove(&corr_id);
            return Err(e);
        }

        let espera = Duration::from_millis(if timeout_ms == 0 { 5000 } else { timeout_ms });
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
}
