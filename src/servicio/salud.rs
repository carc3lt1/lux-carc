use super::*;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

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

pub(super) fn conectar_tcp_con_timeout(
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

pub(super) fn ejecutar_chequeo_salud(
    chequeo: &ChequeoSalud,
    timeout: Duration,
) -> Result<(), String> {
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
pub(super) fn enviar_sigterm_proceso(pid: u32, grupo: bool) {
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
pub(super) fn enviar_sigkill_proceso(pid: u32, grupo: bool) {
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
pub(super) fn aislar_grupo_proceso(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(unix))]
pub(super) fn aislar_grupo_proceso(_cmd: &mut Command) {}
