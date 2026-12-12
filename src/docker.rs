use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ast::Capacidades;

const MAX_RESP_DOCKER: usize = 8 * 1024 * 1024;
const TIMEOUT_DEFECTO_MS: u64 = 15_000;

#[derive(Debug, Clone)]
pub struct ResultadoDockerEjecutar {
    pub ok: bool,
    pub id: String,
    pub codigo: i64,
    pub salida: String,
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct PaqueteDockerGenerado {
    pub directorio: PathBuf,
    pub ruta_wasm: PathBuf,
    pub ruta_dockerfile: PathBuf,
    pub ruta_dockerignore: PathBuf,
    pub permisos: String,
    pub nombre_imagen: String,
}

/// Verifica que una imagen OCI cumpla el formato permitido y la lista blanca de 'pide docker'.
pub fn verificar_imagen_autorizada(caps: &Capacidades, imagen: &str) -> Result<String, String> {
    if !caps.docker {
        return Err("Permiso 'pide docker' no concedido".to_string());
    }
    let img = imagen.trim();
    if img.is_empty()
        || img.contains("..")
        || img.contains('\\')
        || img.contains('\0')
        || img.chars().any(char::is_whitespace)
    {
        return Err(format!("Nombre de imagen Docker inválido: '{}'", imagen));
    }
    if !caps.docker_libre {
        let img_low = img.to_ascii_lowercase();
        let ok = caps.imagenes_docker.iter().any(|p| {
            let pn = p.trim().to_ascii_lowercase();
            if pn == "*" || pn == img_low {
                true
            } else if let Some(pref) = pn.strip_suffix('*') {
                img_low.starts_with(pref)
            } else if !pn.contains(':') {
                img_low.starts_with(&format!("{}:", pn))
            } else {
                false
            }
        });
        if !ok {
            return Err(format!(
                "Imagen Docker '{}' no autorizada por 'pide docker' (permitidas: {:?})",
                img, caps.imagenes_docker
            ));
        }
    }
    Ok(img.to_string())
}

fn resolver_endpoint(endpoint: &str) -> String {
    let ep = endpoint.trim();
    if !ep.is_empty() {
        return ep.to_string();
    }
    std::env::var("DOCKER_HOST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "unix:///var/run/docker.sock".to_string())
}

struct RespuestaHttp {
    estado: u16,
    cuerpo: Vec<u8>,
}

fn decodificar_chunked(entrada: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < entrada.len() {
        let Some(rel_fin) = entrada[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let linea_tam = std::str::from_utf8(&entrada[pos..pos + rel_fin])
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let Ok(tam) = usize::from_str_radix(linea_tam, 16) else {
            break;
        };
        pos += rel_fin + 2;
        if tam == 0 || pos + tam > entrada.len() {
            break;
        }
        out.extend_from_slice(&entrada[pos..pos + tam]);
        pos += tam;
        if entrada[pos..].starts_with(b"\r\n") {
            pos += 2;
        }
    }
    out
}

fn leer_respuesta_http<S: Read>(mut stream: S) -> Result<RespuestaHttp, String> {
    let mut crudo = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let restante = MAX_RESP_DOCKER.saturating_sub(crudo.len());
                if restante == 0 {
                    break;
                }
                crudo.extend_from_slice(&buf[..n.min(restante)]);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                if !crudo.is_empty() {
                    break;
                }
                return Err(
                    "Tiempo de espera agotado leyendo respuesta del Docker Engine".to_string(),
                );
            }
            Err(e) => {
                return Err(format!(
                    "Error leyendo respuesta HTTP del Docker Engine: {}",
                    e
                ))
            }
        }
    }

    let sep = crudo
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "Respuesta HTTP inválida del Docker Engine".to_string())?;
    let cabeceras = String::from_utf8_lossy(&crudo[..sep]);
    let primera = cabeceras.lines().next().unwrap_or("");
    let estado: u16 = primera
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("Línea de estado HTTP inválida: '{}'", primera))?;

    let es_chunked = cabeceras.lines().any(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("transfer-encoding:") && low.contains("chunked")
    });
    let cuerpo_raw = &crudo[sep + 4..];
    let cuerpo = if es_chunked {
        decodificar_chunked(cuerpo_raw)
    } else {
        cuerpo_raw.to_vec()
    };

    Ok(RespuestaHttp { estado, cuerpo })
}

fn construir_peticion_http(metodo: &str, ruta: &str, cuerpo: Option<&[u8]>) -> Vec<u8> {
    let mut req = Vec::new();
    let _ = write!(
        req,
        "{} {} HTTP/1.1\r\nHost: docker\r\nUser-Agent: lux-docker/4.0\r\nConnection: close\r\n",
        metodo, ruta
    );
    if let Some(datos) = cuerpo {
        let _ = write!(
            req,
            "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            datos.len()
        );
        req.extend_from_slice(datos);
    } else {
        req.extend_from_slice(b"\r\n");
    }
    req
}

fn enviar_http_docker(
    endpoint: &str,
    metodo: &str,
    ruta: &str,
    cuerpo: Option<&[u8]>,
    timeout_ms: u64,
) -> Result<RespuestaHttp, String> {
    let ep = resolver_endpoint(endpoint);
    let espera = Duration::from_millis(if timeout_ms == 0 {
        TIMEOUT_DEFECTO_MS
    } else {
        timeout_ms
    });
    let payload = construir_peticion_http(metodo, ruta, cuerpo);

    if let Some(ruta_sock) = ep.strip_prefix("unix://") {
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixStream;
            let mut stream = UnixStream::connect(ruta_sock).map_err(|e| {
                format!(
                    "No se pudo conectar al socket Docker '{}': {}",
                    ruta_sock, e
                )
            })?;
            let _ = stream.set_read_timeout(Some(espera));
            let _ = stream.set_write_timeout(Some(espera));
            stream
                .write_all(&payload)
                .and_then(|_| stream.flush())
                .map_err(|e| format!("Error enviando petición al socket Docker: {}", e))?;
            return leer_respuesta_http(stream);
        }
        #[cfg(not(unix))]
        {
            let _ = ruta_sock;
            return Err(
                "Los sockets unix:// solo están soportados en plataformas Unix".to_string(),
            );
        }
    }

    let host_port = ep
        .strip_prefix("tcp://")
        .or_else(|| ep.strip_prefix("http://"))
        .unwrap_or(&ep)
        .trim_end_matches('/');

    let addr = host_port
        .to_socket_addrs()
        .map_err(|e| format!("Dirección Docker inválida '{}': {}", host_port, e))?
        .next()
        .ok_or_else(|| format!("No se pudo resolver dirección Docker '{}'", host_port))?;

    let mut stream = TcpStream::connect_timeout(&addr, espera).map_err(|e| {
        format!(
            "No se pudo conectar al Docker Engine '{}': {}",
            host_port, e
        )
    })?;
    let _ = stream.set_read_timeout(Some(espera));
    let _ = stream.set_write_timeout(Some(espera));
    stream
        .write_all(&payload)
        .and_then(|_| stream.flush())
        .map_err(|e| format!("Error enviando petición HTTP al Docker Engine: {}", e))?;
    leer_respuesta_http(stream)
}

/// Decodifica el framing binario multiplexado de 8 bytes del endpoint /logs de Docker.
pub fn decodificar_logs_docker(datos: &[u8]) -> String {
    if datos.len() >= 8 && matches!(datos[0], 1 | 2) && datos[1..4] == [0, 0, 0] {
        let mut out = Vec::new();
        let mut pos = 0usize;
        let mut valido = true;
        while pos + 8 <= datos.len() {
            if !matches!(datos[pos], 1 | 2) || datos[pos + 1..pos + 4] != [0, 0, 0] {
                valido = false;
                break;
            }
            let len = u32::from_be_bytes([
                datos[pos + 4],
                datos[pos + 5],
                datos[pos + 6],
                datos[pos + 7],
            ]) as usize;
            pos += 8;
            if pos + len > datos.len() {
                valido = false;
                break;
            }
            out.extend_from_slice(&datos[pos..pos + len]);
            pos += len;
        }
        if valido && pos == datos.len() {
            return String::from_utf8_lossy(&out).to_string();
        }
    }
    String::from_utf8_lossy(datos).to_string()
}

fn escapar_json(s: &str) -> String {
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

fn extraer_campo_texto_json(json: &str, clave: &str) -> Option<String> {
    let patron = format!("\"{}\"", clave);
    let idx = json.find(&patron)?;
    let resto = &json[idx + patron.len()..];
    let dos_puntos = resto.find(':')?;
    let val = resto[dos_puntos + 1..].trim_start();
    if !val.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut chars = val[1..].chars();
    while let Some(c) = chars.next() {
        if c == '"' {
            return Some(out);
        }
        if c == '\\' {
            if let Some(esc) = chars.next() {
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    otro => out.push(otro),
                }
            }
        } else {
            out.push(c);
        }
    }
    None
}

fn extraer_campo_entero_json(json: &str, clave: &str) -> Option<i64> {
    let patron = format!("\"{}\"", clave);
    let idx = json.find(&patron)?;
    let resto = &json[idx + patron.len()..];
    let dos_puntos = resto.find(':')?;
    let val = resto[dos_puntos + 1..].trim_start();
    let num: String = val
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    num.parse::<i64>().ok()
}

fn validar_id_contenedor(id: &str) -> Result<String, String> {
    let limpio = id.trim();
    if limpio.is_empty()
        || !limpio
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!(
            "ID o nombre de contenedor Docker inválido: '{}'",
            id
        ));
    }
    Ok(limpio.to_string())
}

pub fn ping(caps: &Capacidades, endpoint: &str) -> Result<bool, String> {
    if !caps.docker {
        return Err("Permiso 'pide docker' no concedido".to_string());
    }
    match enviar_http_docker(endpoint, "GET", "/_ping", None, 3000) {
        Ok(resp) => Ok(resp.estado == 200),
        Err(_) => Ok(false),
    }
}

pub fn listar_contenedores(
    caps: &Capacidades,
    endpoint: &str,
    todos: bool,
) -> Result<String, String> {
    if !caps.docker {
        return Err("Permiso 'pide docker' no concedido".to_string());
    }
    let ruta = if todos {
        "/containers/json?all=1"
    } else {
        "/containers/json"
    };
    let resp = enviar_http_docker(endpoint, "GET", ruta, None, 8000)?;
    if resp.estado >= 400 {
        return Err(format!(
            "Docker Engine rechazó listar contenedores (HTTP {}): {}",
            resp.estado,
            String::from_utf8_lossy(&resp.cuerpo)
        ));
    }
    Ok(String::from_utf8_lossy(&resp.cuerpo).to_string())
}

pub fn obtener_logs(
    caps: &Capacidades,
    endpoint: &str,
    contenedor_id: &str,
    ultimas: u64,
) -> Result<String, String> {
    if !caps.docker {
        return Err("Permiso 'pide docker' no concedido".to_string());
    }
    let id = validar_id_contenedor(contenedor_id)?;
    let tail = if ultimas == 0 {
        "all".to_string()
    } else {
        ultimas.to_string()
    };
    let ruta = format!("/containers/{}/logs?stdout=1&stderr=1&tail={}", id, tail);
    let resp = enviar_http_docker(endpoint, "GET", &ruta, None, 8000)?;
    if resp.estado >= 400 {
        return Err(format!(
            "Docker Engine rechazó leer logs de '{}' (HTTP {}): {}",
            id,
            resp.estado,
            String::from_utf8_lossy(&resp.cuerpo)
        ));
    }
    Ok(decodificar_logs_docker(&resp.cuerpo))
}

pub fn detener_contenedor(
    caps: &Capacidades,
    endpoint: &str,
    contenedor_id: &str,
) -> Result<bool, String> {
    if !caps.docker {
        return Err("Permiso 'pide docker' no concedido".to_string());
    }
    let id = validar_id_contenedor(contenedor_id)?;
    let ruta = format!("/containers/{}/stop?t=5", id);
    let resp = enviar_http_docker(endpoint, "POST", &ruta, None, 10_000)?;
    Ok(matches!(resp.estado, 200 | 204 | 304))
}

/// Crea, arranca, espera, recoge logs y elimina un contenedor OCI bajo lista blanca de imagen.
pub fn ejecutar_contenedor(
    caps: &Capacidades,
    endpoint: &str,
    imagen: &str,
    cmd: &[String],
    env: &[String],
    timeout_ms: u64,
) -> Result<ResultadoDockerEjecutar, String> {
    let img = verificar_imagen_autorizada(caps, imagen)?;
    let espera = if timeout_ms == 0 {
        TIMEOUT_DEFECTO_MS
    } else {
        timeout_ms
    };

    let cmd_json: Vec<String> = cmd.iter().map(|c| escapar_json(c)).collect();
    let env_json: Vec<String> = env.iter().map(|e| escapar_json(e)).collect();
    let mut cuerpo_crear = format!(
        "{{\"Image\":{},\"AttachStdout\":true,\"AttachStderr\":true",
        escapar_json(&img)
    );
    if !cmd_json.is_empty() {
        cuerpo_crear.push_str(&format!(",\"Cmd\":[{}]", cmd_json.join(",")));
    }
    if !env_json.is_empty() {
        cuerpo_crear.push_str(&format!(",\"Env\":[{}]", env_json.join(",")));
    }
    cuerpo_crear.push_str(",\"HostConfig\":{\"Memory\":268435456}}");

    let r_crear = enviar_http_docker(
        endpoint,
        "POST",
        "/containers/create",
        Some(cuerpo_crear.as_bytes()),
        espera,
    )?;
    if r_crear.estado >= 400 {
        return Ok(ResultadoDockerEjecutar {
            ok: false,
            id: String::new(),
            codigo: -1,
            salida: String::new(),
            error: format!(
                "Error creando contenedor '{}' (HTTP {}): {}",
                img,
                r_crear.estado,
                String::from_utf8_lossy(&r_crear.cuerpo).trim()
            ),
        });
    }
    let crear_txt = String::from_utf8_lossy(&r_crear.cuerpo);
    let cid = extraer_campo_texto_json(&crear_txt, "Id").ok_or_else(|| {
        "El Docker Engine no devolvió el campo 'Id' al crear el contenedor".to_string()
    })?;
    let cid_limpio = validar_id_contenedor(&cid)?;

    let r_start = enviar_http_docker(
        endpoint,
        "POST",
        &format!("/containers/{}/start", cid_limpio),
        None,
        espera,
    )?;
    if r_start.estado >= 400 {
        let _ = enviar_http_docker(
            endpoint,
            "DELETE",
            &format!("/containers/{}?force=1", cid_limpio),
            None,
            3000,
        );
        return Ok(ResultadoDockerEjecutar {
            ok: false,
            id: cid_limpio,
            codigo: -1,
            salida: String::new(),
            error: format!(
                "Error arrancando contenedor (HTTP {}): {}",
                r_start.estado,
                String::from_utf8_lossy(&r_start.cuerpo).trim()
            ),
        });
    }

    let r_wait = enviar_http_docker(
        endpoint,
        "POST",
        &format!("/containers/{}/wait", cid_limpio),
        None,
        espera,
    );
    let (codigo, err_wait) = match r_wait {
        Ok(rw) if rw.estado < 400 => {
            let wt = String::from_utf8_lossy(&rw.cuerpo);
            (
                extraer_campo_entero_json(&wt, "StatusCode").unwrap_or(0),
                String::new(),
            )
        }
        Ok(rw) => (
            -1,
            format!(
                "Error esperando contenedor (HTTP {}): {}",
                rw.estado,
                String::from_utf8_lossy(&rw.cuerpo).trim()
            ),
        ),
        Err(e) => {
            let _ = enviar_http_docker(
                endpoint,
                "POST",
                &format!("/containers/{}/stop?t=2", cid_limpio),
                None,
                3000,
            );
            (-1, e)
        }
    };

    let salida = enviar_http_docker(
        endpoint,
        "GET",
        &format!("/containers/{}/logs?stdout=1&stderr=1", cid_limpio),
        None,
        5000,
    )
    .map(|rl| decodificar_logs_docker(&rl.cuerpo))
    .unwrap_or_default();

    let _ = enviar_http_docker(
        endpoint,
        "DELETE",
        &format!("/containers/{}?force=1", cid_limpio),
        None,
        3000,
    );

    Ok(ResultadoDockerEjecutar {
        ok: err_wait.is_empty() && codigo == 0,
        id: cid_limpio,
        codigo,
        salida,
        error: err_wait,
    })
}

/// Genera un paquete OCI minimalista (.wasm + Dockerfile multi-etapa + .dockerignore) auditable.
pub fn generar_paquete_docker(
    archivo_fuente: &Path,
    wasm_bytes: &[u8],
    caps: &Capacidades,
    dir_salida: &Path,
    puerto: Option<u16>,
) -> Result<PaqueteDockerGenerado, String> {
    fs::create_dir_all(dir_salida).map_err(|e| {
        format!(
            "No se pudo crear el directorio de salida '{}': {}",
            dir_salida.display(),
            e
        )
    })?;

    let stem = archivo_fuente
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("app_lux");
    let nombre_imagen: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let nombre_wasm = format!("{}.wasm", nombre_imagen);
    let ruta_wasm = dir_salida.join(&nombre_wasm);
    fs::write(&ruta_wasm, wasm_bytes)
        .map_err(|e| format!("Error escribiendo '{}': {}", ruta_wasm.display(), e))?;

    let permisos_raw = caps.serializar_permisos();
    let permisos = if permisos_raw.is_empty() {
        "ninguno (caja cerrada pura)".to_string()
    } else {
        permisos_raw
    };
    let permisos_label = permisos.replace('"', "'");
    let linea_expose = puerto
        .map(|p| format!("EXPOSE {}\n", p))
        .unwrap_or_default();

    let dockerfile = format!(
        "# Generado automáticamente por Lux (lux empaquetar --docker)\n\
# Binario WASM auditable con sandbox por capacidades (lux.permisos)\n\
FROM rust:1.85-slim-bookworm AS lux-runtime\n\
RUN cargo install lux-compiler --locked\n\
\n\
FROM debian:bookworm-slim\n\
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \\\n\
    && rm -rf /var/lib/apt/lists/* \\\n\
    && useradd -m -u 10001 -s /usr/sbin/nologin lux\n\
COPY --from=lux-runtime /usr/local/cargo/bin/lux /usr/local/bin/lux\n\
WORKDIR /app\n\
COPY {wasm} /app/{wasm}\n\
LABEL org.opencontainers.image.title=\"{img}\"\n\
LABEL org.opencontainers.image.description=\"Aplicación Lux compilada a WebAssembly auditable\"\n\
LABEL lux.permisos=\"{perms}\"\n\
USER lux\n\
{expose}ENTRYPOINT [\"lux\", \"ejecutar\", \"/app/{wasm}\"]\n",
        wasm = nombre_wasm,
        img = nombre_imagen,
        perms = permisos_label,
        expose = linea_expose
    );

    let ruta_dockerfile = dir_salida.join("Dockerfile");
    fs::write(&ruta_dockerfile, dockerfile)
        .map_err(|e| format!("Error escribiendo Dockerfile: {}", e))?;

    let dockerignore = "# Ignorar artefactos innecesarios en el contexto OCI\n\
.git\n\
target/\n\
*.log\n\
*.tmp\n";
    let ruta_dockerignore = dir_salida.join(".dockerignore");
    fs::write(&ruta_dockerignore, dockerignore)
        .map_err(|e| format!("Error escribiendo .dockerignore: {}", e))?;

    Ok(PaqueteDockerGenerado {
        directorio: dir_salida.to_path_buf(),
        ruta_wasm,
        ruta_dockerfile,
        ruta_dockerignore,
        permisos,
        nombre_imagen,
    })
}

#[cfg(test)]
pub(crate) mod mock_test {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;

    pub fn atender_peticion_mock<S: Read + Write>(mut stream: S) {
        let mut buf = [0u8; 8192];
        let n = match stream.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => return,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let primera = req.lines().next().unwrap_or("");
        let mut partes = primera.split_whitespace();
        let metodo = partes.next().unwrap_or("");
        let ruta = partes.next().unwrap_or("");

        let (status, cuerpo): (&str, Vec<u8>) = match (metodo, ruta) {
            ("GET", "/_ping") => ("200 OK", b"OK".to_vec()),
            ("GET", r) if r.starts_with("/containers/json") => (
                "200 OK",
                br#"[{"Id":"luxctr01","Image":"alpine:3.20","State":"running"}]"#.to_vec(),
            ),
            ("POST", "/containers/create") => (
                "201 Created",
                br#"{"Id":"luxctr01","Warnings":[]}"#.to_vec(),
            ),
            ("POST", "/containers/luxctr01/start") => ("204 No Content", Vec::new()),
            ("POST", "/containers/luxctr01/wait") => ("200 OK", br#"{"StatusCode":0}"#.to_vec()),
            ("GET", r) if r.starts_with("/containers/luxctr01/logs") => {
                // Trama multiplexada de Docker: [1, 0, 0, 0, len_be_u32] + payload
                let msg = b"HOLA_DESDE_CONTENEDOR_OCI\n";
                let mut frame = vec![1u8, 0, 0, 0];
                frame.extend_from_slice(&(msg.len() as u32).to_be_bytes());
                frame.extend_from_slice(msg);
                ("200 OK", frame)
            }
            ("POST", r) if r.starts_with("/containers/luxctr01/stop") => {
                ("204 No Content", Vec::new())
            }
            ("DELETE", r) if r.starts_with("/containers/luxctr01") => {
                ("204 No Content", Vec::new())
            }
            _ => ("404 Not Found", b"{\"message\":\"no encontrado\"}".to_vec()),
        };

        let cab = format!(
            "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            status,
            cuerpo.len()
        );
        let _ = stream.write_all(cab.as_bytes());
        let _ = stream.write_all(&cuerpo);
        let _ = stream.flush();
    }

    pub fn iniciar_mock_tcp(max_reqs: usize) -> (String, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("tcp://{}", listener.local_addr().unwrap());
        let detener = Arc::new(AtomicBool::new(false));
        let det_bg = Arc::clone(&detener);
        let h = thread::spawn(move || {
            for _ in 0..max_reqs {
                if det_bg.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok((stream, _)) = listener.accept() {
                    atender_peticion_mock(stream);
                }
            }
        });
        (addr, detener, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v40_docker_lista_blanca_y_atenuacion() {
        let mut padre = Capacidades::default();
        padre.agregar_docker(Some("alpine:*"));
        padre.agregar_docker(Some("python:3.12"));

        assert!(verificar_imagen_autorizada(&padre, "alpine:3.20").is_ok());
        assert!(verificar_imagen_autorizada(&padre, "python:3.12").is_ok());
        assert!(verificar_imagen_autorizada(&padre, "ubuntu:latest").is_err());
        assert!(verificar_imagen_autorizada(&padre, "../escape").is_err());

        // Atenuación: subconjunto pasa, escalada o libre falla
        let mut hijo_ok = Capacidades::default();
        hijo_ok.agregar_docker(Some("alpine:3.20"));
        assert!(hijo_ok.es_subconjunto_de(&padre).is_ok());

        let mut hijo_escala = Capacidades::default();
        hijo_escala.agregar_docker(Some("debian:bookworm"));
        assert!(hijo_escala.es_subconjunto_de(&padre).is_err());

        let mut hijo_libre = Capacidades::default();
        hijo_libre.agregar_docker(None);
        assert!(hijo_libre.es_subconjunto_de(&padre).is_err());

        // Roundtrip en lux.permisos
        let perms = padre.serializar_permisos();
        assert!(perms.contains("docker(alpine:*)"));
        assert!(perms.contains("docker(python:3.12)"));
        let parsed = Capacidades::desde_permisos(Some(&perms));
        assert!(parsed.docker);
        assert!(!parsed.docker_libre);
        assert_eq!(parsed.imagenes_docker, vec!["alpine:*", "python:3.12"]);
    }

    #[test]
    fn test_v40_docker_engine_mock_tcp_y_unix() {
        let mut caps = Capacidades::default();
        caps.agregar_docker(Some("alpine:*"));

        // 1. Ciclo completo sobre TCP (ping + listar + ejecutar[create,start,wait,logs,delete] + logs + detener = 9 reqs)
        let (ep_tcp, _det, h) = mock_test::iniciar_mock_tcp(9);
        assert!(ping(&caps, &ep_tcp).unwrap());

        let lista = listar_contenedores(&caps, &ep_tcp, true).unwrap();
        assert!(lista.contains("luxctr01"));

        let res = ejecutar_contenedor(
            &caps,
            &ep_tcp,
            "alpine:3.20",
            &["echo".to_string(), "ok".to_string()],
            &["MODO=test".to_string()],
            4000,
        )
        .unwrap();
        assert!(res.ok);
        assert_eq!(res.codigo, 0);
        assert_eq!(res.id, "luxctr01");
        assert_eq!(res.salida.trim(), "HOLA_DESDE_CONTENEDOR_OCI");

        // Imagen fuera de lista blanca bloqueada antes de tocar red
        assert!(ejecutar_contenedor(&caps, &ep_tcp, "ubuntu:latest", &[], &[], 2000).is_err());

        let logs = obtener_logs(&caps, &ep_tcp, "luxctr01", 20).unwrap();
        assert_eq!(logs.trim(), "HOLA_DESDE_CONTENEDOR_OCI");
        assert!(detener_contenedor(&caps, &ep_tcp, "luxctr01").unwrap());
        h.join().unwrap();

        // 2. Socket Unix real (unix://...)
        #[cfg(unix)]
        {
            use std::os::unix::net::UnixListener;
            let sock_path =
                std::env::temp_dir().join(format!("lux_docker_mock_{}.sock", std::process::id()));
            let _ = fs::remove_file(&sock_path);
            let listener = UnixListener::bind(&sock_path).unwrap();
            let h_unix = std::thread::spawn(move || {
                if let Ok((stream, _)) = listener.accept() {
                    mock_test::atender_peticion_mock(stream);
                }
            });
            let ep_unix = format!("unix://{}", sock_path.display());
            assert!(ping(&caps, &ep_unix).unwrap());
            h_unix.join().unwrap();
            let _ = fs::remove_file(&sock_path);
        }
    }

    #[test]
    fn test_v40_docker_empaquetar_genera_artefactos_oci() {
        let dir = std::env::temp_dir().join(format!("lux_pkg_oci_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut caps = Capacidades {
            consola: true,
            ..Default::default()
        };
        caps.agregar_docker(Some("alpine:*"));

        let pkg = generar_paquete_docker(
            Path::new("mi_servicio.lux"),
            b"\0asm\x01\0\0\0",
            &caps,
            &dir,
            Some(8080),
        )
        .unwrap();

        assert!(pkg.ruta_wasm.is_file());
        assert!(pkg.ruta_dockerfile.is_file());
        assert!(pkg.ruta_dockerignore.is_file());
        let df = fs::read_to_string(&pkg.ruta_dockerfile).unwrap();
        assert!(df.contains("USER lux"));
        assert!(df.contains("EXPOSE 8080"));
        assert!(df.contains("LABEL lux.permisos="));
        assert!(df.contains("docker(alpine:*)"));
        assert!(df.contains("mi_servicio.wasm"));

        let _ = fs::remove_dir_all(&dir);
    }
}
