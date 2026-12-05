use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HTTP_HEADER: usize = 16 * 1024;
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
const MAX_LECTURA_TCP: usize = 1024 * 1024;
const MAX_PUENTES_ACTIVOS: usize = 512;

static NONCE_CTR: AtomicU64 = AtomicU64::new(1);

struct GuardiaPuente(Arc<AtomicUsize>);

impl Drop for GuardiaPuente {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct ConexionWs {
    stream: TcpStream,
    es_cliente: bool,
}

#[derive(Default)]
pub struct GestorRed {
    siguiente_id: i64,
    servidores: HashMap<i64, TcpListener>,
    conexiones: HashMap<i64, ConexionWs>,
    servidores_tcp: HashMap<i64, TcpListener>,
    conexiones_tcp: HashMap<i64, TcpStream>,
    puentes_activos: Arc<AtomicUsize>,
}

impl GestorRed {
    fn nuevo_id(&mut self) -> i64 {
        self.siguiente_id += 1;
        self.siguiente_id
    }

    pub fn conectar(&mut self, url: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port, path, host_header) = parsear_url_ws(url)?;
        validar_destino_red(&host, port, permitidos)?;

        let mut stream = TcpStream::connect((host.as_str(), port))
            .map_err(|e| format!("error al conectar WebSocket '{}': {}", url, e))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(15)));

        let key = generar_clave_ws();
        let req = format!(
            "GET {} HTTP/1.1\r\n\
             Host: {}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n",
            path, host_header, key
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("error enviando handshake WebSocket: {}", e))?;
        stream
            .flush()
            .map_err(|e| format!("error enviando handshake WebSocket: {}", e))?;

        let respuesta = leer_cabeceras_http(&mut stream)?;
        let primera = respuesta.lines().next().unwrap_or("");
        if !primera.contains(" 101 ") {
            return Err(format!("handshake WebSocket rechazado: '{}'", primera));
        }

        let esperado = calcular_accept(&key);
        let recibido = buscar_cabecera(&respuesta, "sec-websocket-accept")
            .ok_or("handshake WebSocket sin cabecera Sec-WebSocket-Accept")?;
        if recibido != esperado {
            return Err(
                "handshake WebSocket inválido: Sec-WebSocket-Accept no coincide".to_string(),
            );
        }

        let id = self.nuevo_id();
        self.conexiones.insert(
            id,
            ConexionWs {
                stream,
                es_cliente: true,
            },
        );
        Ok(id)
    }

    pub fn escuchar(&mut self, direccion: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        validar_destino_red(&host, port, permitidos)?;

        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores.insert(id, listener);
        Ok(id)
    }

    pub fn puerto(&self, srv_id: i64) -> Result<i64, String> {
        let listener = self
            .servidores
            .get(&srv_id)
            .ok_or_else(|| format!("servidor WebSocket {} no existe", srv_id))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("error consultando puerto local: {}", e))?;
        Ok(addr.port() as i64)
    }

    pub fn aceptar(&mut self, srv_id: i64) -> Result<i64, String> {
        let (mut stream, _) = {
            let listener = self
                .servidores
                .get(&srv_id)
                .ok_or_else(|| format!("servidor WebSocket {} no existe", srv_id))?;
            listener
                .accept()
                .map_err(|e| format!("error aceptando conexión WebSocket: {}", e))?
        };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));

        let cabeceras = leer_cabeceras_http(&mut stream)?;
        let key = buscar_cabecera(&cabeceras, "sec-websocket-key")
            .ok_or("petición WebSocket inválida: falta Sec-WebSocket-Key")?;
        let accept = calcular_accept(&key);

        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        stream
            .write_all(resp.as_bytes())
            .map_err(|e| format!("error respondiendo handshake WebSocket: {}", e))?;
        stream
            .flush()
            .map_err(|e| format!("error respondiendo handshake WebSocket: {}", e))?;

        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones.insert(
            id,
            ConexionWs {
                stream,
                es_cliente: false,
            },
        );
        Ok(id)
    }

    pub fn enviar_texto(&mut self, id: i64, texto: &str) -> Result<(), String> {
        let conn = self
            .conexiones
            .get_mut(&id)
            .ok_or_else(|| format!("conexión WebSocket {} no existe", id))?;
        enviar_frame(&mut conn.stream, 0x1, texto.as_bytes(), conn.es_cliente)
    }

    pub fn enviar_bytes(&mut self, id: i64, datos: &[u8]) -> Result<(), String> {
        let conn = self
            .conexiones
            .get_mut(&id)
            .ok_or_else(|| format!("conexión WebSocket {} no existe", id))?;
        enviar_frame(&mut conn.stream, 0x2, datos, conn.es_cliente)
    }

    pub fn recibir_texto(&mut self, id: i64) -> Result<String, String> {
        let datos = self.recibir_bytes(id)?;
        String::from_utf8(datos)
            .map_err(|_| "mensaje WebSocket recibido no es UTF-8 válido".to_string())
    }

    pub fn recibir_bytes(&mut self, id: i64) -> Result<Vec<u8>, String> {
        let conn = self
            .conexiones
            .get_mut(&id)
            .ok_or_else(|| format!("conexión WebSocket {} no existe", id))?;
        recibir_mensaje(&mut conn.stream, conn.es_cliente)
    }

    pub fn cerrar(&mut self, id: i64) {
        if let Some(mut conn) = self.conexiones.remove(&id) {
            let _ = enviar_frame(&mut conn.stream, 0x8, &[], conn.es_cliente);
            let _ = conn.stream.shutdown(Shutdown::Both);
            return;
        }
        let _ = self.servidores.remove(&id);
    }

    // ======================== TCP Y PUENTES ========================

    fn reservar_puente(&self) -> Result<GuardiaPuente, String> {
        let prev = self.puentes_activos.fetch_add(1, Ordering::SeqCst);
        if prev >= MAX_PUENTES_ACTIVOS {
            self.puentes_activos.fetch_sub(1, Ordering::SeqCst);
            return Err(format!(
                "límite de puentes concurrentes alcanzado ({})",
                MAX_PUENTES_ACTIVOS
            ));
        }
        Ok(GuardiaPuente(Arc::clone(&self.puentes_activos)))
    }

    pub fn tcp_escuchar(&mut self, direccion: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        validar_destino_red(&host, port, permitidos)?;

        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar TCP en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores_tcp.insert(id, listener);
        Ok(id)
    }

    pub fn tcp_puerto(&self, srv_id: i64) -> Result<i64, String> {
        let listener = self
            .servidores_tcp
            .get(&srv_id)
            .ok_or_else(|| format!("servidor TCP {} no existe", srv_id))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("error consultando puerto TCP local: {}", e))?;
        Ok(addr.port() as i64)
    }

    pub fn tcp_aceptar(&mut self, srv_id: i64) -> Result<i64, String> {
        let (stream, _) = {
            let listener = self
                .servidores_tcp
                .get(&srv_id)
                .ok_or_else(|| format!("servidor TCP {} no existe", srv_id))?;
            listener
                .accept()
                .map_err(|e| format!("error aceptando conexión TCP: {}", e))?
        };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones_tcp.insert(id, stream);
        Ok(id)
    }

    pub fn tcp_conectar(&mut self, direccion: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        validar_destino_red(&host, port, permitidos)?;

        let addrs: Vec<std::net::SocketAddr> = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|e| format!("error resolviendo '{}': {}", direccion, e))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("no se resolvió ninguna dirección para '{}'", direccion));
        }

        let mut ultimo_err = None;
        let mut stream_opt = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, Duration::from_secs(5)) {
                Ok(s) => {
                    stream_opt = Some(s);
                    break;
                }
                Err(e) => ultimo_err = Some(e),
            }
        }
        let stream = stream_opt.ok_or_else(|| {
            format!(
                "error al conectar TCP '{}': {}",
                direccion,
                ultimo_err.map(|e| e.to_string()).unwrap_or_default()
            )
        })?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones_tcp.insert(id, stream);
        Ok(id)
    }

    pub fn tcp_leer(&mut self, id: i64, max: i64) -> Result<Vec<u8>, String> {
        if max <= 0 {
            return Ok(Vec::new());
        }
        let limite = (max as usize).min(MAX_LECTURA_TCP);
        let stream = self
            .conexiones_tcp
            .get_mut(&id)
            .ok_or_else(|| format!("socket TCP {} no existe", id))?;
        let mut buf = vec![0u8; limite];
        let n = stream
            .read(&mut buf)
            .map_err(|e| format!("error leyendo de socket TCP {}: {}", id, e))?;
        buf.truncate(n);
        Ok(buf)
    }

    pub fn tcp_escribir(&mut self, id: i64, datos: &[u8]) -> Result<i64, String> {
        let stream = self
            .conexiones_tcp
            .get_mut(&id)
            .ok_or_else(|| format!("socket TCP {} no existe", id))?;
        stream
            .write_all(datos)
            .map_err(|e| format!("error escribiendo en socket TCP {}: {}", id, e))?;
        Ok(datos.len() as i64)
    }

    pub fn tcp_timeout(&mut self, id: i64, seg: i64) -> Result<(), String> {
        if seg < 0 {
            return Err("el timeout en segundos no puede ser negativo".to_string());
        }
        let dur = if seg == 0 {
            None
        } else {
            Some(Duration::from_secs(seg as u64))
        };
        if let Some(stream) = self.conexiones_tcp.get_mut(&id) {
            stream
                .set_read_timeout(dur)
                .map_err(|e| format!("error configurando read timeout TCP: {}", e))?;
            stream
                .set_write_timeout(dur)
                .map_err(|e| format!("error configurando write timeout TCP: {}", e))?;
            return Ok(());
        }
        if let Some(conn) = self.conexiones.get_mut(&id) {
            conn.stream
                .set_read_timeout(dur)
                .map_err(|e| format!("error configurando read timeout WS: {}", e))?;
            conn.stream
                .set_write_timeout(dur)
                .map_err(|e| format!("error configurando write timeout WS: {}", e))?;
            return Ok(());
        }
        Err(format!("socket {} no existe", id))
    }

    pub fn tcp_cerrar(&mut self, id: i64) {
        if let Some(stream) = self.conexiones_tcp.remove(&id) {
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
        let _ = self.servidores_tcp.remove(&id);
    }

    pub fn tcp_puente(&mut self, id_a: i64, id_b: i64) -> Result<(), String> {
        if id_a == id_b {
            return Err("tcp_puente requiere dos sockets distintos".to_string());
        }
        if !self.conexiones_tcp.contains_key(&id_a) {
            return Err(format!("socket TCP {} no existe", id_a));
        }
        if !self.conexiones_tcp.contains_key(&id_b) {
            return Err(format!("socket TCP {} no existe", id_b));
        }
        let guardia = self.reservar_puente()?;

        let a = self.conexiones_tcp.remove(&id_a).unwrap();
        let b = self.conexiones_tcp.remove(&id_b).unwrap();

        let _ = a.set_nodelay(true);
        let _ = b.set_nodelay(true);
        let _ = a.set_read_timeout(None);
        let _ = b.set_read_timeout(None);
        let _ = a.set_write_timeout(Some(Duration::from_secs(30)));
        let _ = b.set_write_timeout(Some(Duration::from_secs(30)));

        let mut a_in = a;
        let mut a_out = a_in
            .try_clone()
            .map_err(|e| format!("error clonando socket TCP {}: {}", id_a, e))?;
        let mut b_in = b;
        let mut b_out = b_in
            .try_clone()
            .map_err(|e| format!("error clonando socket TCP {}: {}", id_b, e))?;

        thread::spawn(move || {
            let _guardia = guardia;
            let t_ba = thread::spawn(move || {
                let mut buf = [0u8; 16384];
                loop {
                    match b_in.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if a_out.write_all(&buf[..n]).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = a_out.shutdown(Shutdown::Write);
            });

            let mut buf = [0u8; 16384];
            loop {
                match a_in.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if b_out.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = b_out.shutdown(Shutdown::Write);
            let _ = t_ba.join();
        });

        Ok(())
    }

    pub fn ws_puente_tcp(&mut self, id_ws: i64, id_tcp: i64) -> Result<(), String> {
        if !self.conexiones.contains_key(&id_ws) {
            return Err(format!("conexión WebSocket {} no existe", id_ws));
        }
        if !self.conexiones_tcp.contains_key(&id_tcp) {
            return Err(format!("socket TCP {} no existe", id_tcp));
        }
        let guardia = self.reservar_puente()?;

        let ws = self.conexiones.remove(&id_ws).unwrap();
        let tcp = self.conexiones_tcp.remove(&id_tcp).unwrap();
        let es_cliente = ws.es_cliente;

        let _ = ws.stream.set_nodelay(true);
        let _ = tcp.set_nodelay(true);
        let _ = ws.stream.set_read_timeout(None);
        let _ = tcp.set_read_timeout(None);
        let _ = ws.stream.set_write_timeout(Some(Duration::from_secs(30)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(30)));

        let mut ws_in = ws.stream;
        let ws_out = Arc::new(Mutex::new(
            ws_in
                .try_clone()
                .map_err(|e| format!("error clonando socket WebSocket {}: {}", id_ws, e))?,
        ));
        let mut tcp_in = tcp;
        let mut tcp_out = tcp_in
            .try_clone()
            .map_err(|e| format!("error clonando socket TCP {}: {}", id_tcp, e))?;

        let ws_out_tcp = Arc::clone(&ws_out);
        thread::spawn(move || {
            let _guardia = guardia;
            let t_tcp_ws = thread::spawn(move || {
                let mut buf = [0u8; 16384];
                loop {
                    match tcp_in.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let Ok(mut w) = ws_out_tcp.lock() else {
                                break;
                            };
                            if enviar_frame(&mut w, 0x2, &buf[..n], es_cliente).is_err() {
                                break;
                            }
                        }
                    }
                }
                if let Ok(mut w) = ws_out_tcp.lock() {
                    let _ = enviar_frame(&mut w, 0x8, &[], es_cliente);
                    let _ = w.shutdown(Shutdown::Both);
                }
            });

            loop {
                match leer_frame(&mut ws_in) {
                    Ok((_, 0x8, _)) | Err(_) => break,
                    Ok((_, 0x9, payload)) => {
                        if let Ok(mut w) = ws_out.lock() {
                            let _ = enviar_frame(&mut w, 0xA, &payload, es_cliente);
                        }
                    }
                    Ok((_, 0xA, _)) => {}
                    Ok((_, _, payload)) => {
                        if !payload.is_empty() && tcp_out.write_all(&payload).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = tcp_out.shutdown(Shutdown::Both);
            let _ = t_tcp_ws.join();
        });

        Ok(())
    }
}

// ======================== SANDBOX DE RED ========================

fn parsear_url_ws(url: &str) -> Result<(String, u16, String, String), String> {
    let u = url.trim();
    if u.starts_with("wss://") {
        return Err("TLS (wss://) aún no está disponible en esta versión; usa ws://".to_string());
    }
    let resto = u.strip_prefix("ws://").ok_or_else(|| {
        format!(
            "URL WebSocket inválida (debe iniciar con 'ws://'): '{}'",
            url
        )
    })?;
    let (autoridad, path) = match resto.find('/') {
        Some(idx) => (&resto[..idx], resto[idx..].to_string()),
        None => (resto, "/".to_string()),
    };
    if autoridad.is_empty() {
        return Err(format!("URL WebSocket sin host: '{}'", url));
    }
    let (host, port) = if let Some(rest_v6) = autoridad.strip_prefix('[') {
        let cierre = rest_v6
            .find(']')
            .ok_or_else(|| format!("host IPv6 inválido en '{}'", url))?;
        let h = rest_v6[..cierre].to_string();
        let cola = &rest_v6[cierre + 1..];
        let p = if let Some(ps) = cola.strip_prefix(':') {
            ps.parse::<u16>()
                .map_err(|_| format!("puerto inválido en '{}'", url))?
        } else {
            80
        };
        (h, p)
    } else if let Some((h, ps)) = autoridad.rsplit_once(':') {
        let p = ps
            .parse::<u16>()
            .map_err(|_| format!("puerto inválido en '{}'", url))?;
        (h.to_string(), p)
    } else {
        (autoridad.to_string(), 80)
    };

    if host.is_empty() {
        return Err(format!("URL WebSocket sin host: '{}'", url));
    }
    Ok((host, port, path, autoridad.to_string()))
}

fn parsear_host_puerto(dir: &str) -> Result<(String, u16), String> {
    let d = dir.trim();
    if let Some(rest_v6) = d.strip_prefix('[') {
        let cierre = rest_v6
            .find(']')
            .ok_or_else(|| format!("dirección IPv6 inválida: '{}'", dir))?;
        let host = rest_v6[..cierre].to_string();
        let ps = rest_v6[cierre + 1..]
            .strip_prefix(':')
            .ok_or_else(|| format!("falta puerto en '{}'", dir))?;
        let port = ps
            .parse::<u16>()
            .map_err(|_| format!("puerto inválido en '{}'", dir))?;
        return Ok((host, port));
    }
    let (h, ps) = d.rsplit_once(':').ok_or_else(|| {
        format!(
            "dirección debe tener formato 'host:puerto', recibido '{}'",
            dir
        )
    })?;
    let port = ps
        .parse::<u16>()
        .map_err(|_| format!("puerto inválido en '{}'", dir))?;
    if h.trim().is_empty() {
        return Err(format!("host vacío en '{}'", dir));
    }
    Ok((h.trim().to_string(), port))
}

fn validar_destino_red(host: &str, port: u16, permitidos: &[String]) -> Result<(), String> {
    if permitidos.is_empty() {
        return Ok(());
    }
    let host_norm = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    for regla in permitidos {
        let r = regla.trim();
        let sin_esq = r
            .strip_prefix("ws://")
            .or_else(|| r.strip_prefix("wss://"))
            .unwrap_or(r);
        let autoridad = sin_esq.split('/').next().unwrap_or(sin_esq);
        let (r_host, r_port) = if let Some(rest_v6) = autoridad.strip_prefix('[') {
            if let Some(cierre) = rest_v6.find(']') {
                let h = rest_v6[..cierre].to_ascii_lowercase();
                let p = rest_v6[cierre + 1..].strip_prefix(':');
                (h, p)
            } else {
                continue;
            }
        } else if let Some((h, p)) = autoridad.rsplit_once(':') {
            (h.to_ascii_lowercase(), Some(p))
        } else {
            (autoridad.to_ascii_lowercase(), None)
        };

        if r_host != host_norm && r_host != "*" {
            continue;
        }
        match r_port {
            None | Some("*") | Some("0") => return Ok(()),
            Some(ps) => {
                if ps.parse::<u16>().ok() == Some(port) {
                    return Ok(());
                }
            }
        }
    }
    Err(format!(
        "permiso denegado: '{}:{}' no está autorizado por 'pide red' ({})",
        host,
        port,
        permitidos.join(", ")
    ))
}

// ======================== PROTOCOLO RFC 6455 ========================

fn leer_cabeceras_http(stream: &mut TcpStream) -> Result<String, String> {
    let mut buf = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    loop {
        let n = stream
            .read(&mut byte)
            .map_err(|e| format!("error leyendo handshake HTTP: {}", e))?;
        if n == 0 {
            return Err("conexión cerrada durante handshake WebSocket".to_string());
        }
        buf.push(byte[0]);
        if buf.len() >= 4 && &buf[buf.len() - 4..] == b"\r\n\r\n" {
            break;
        }
        if buf.len() > MAX_HTTP_HEADER {
            return Err("cabeceras HTTP demasiado grandes en handshake WebSocket".to_string());
        }
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn buscar_cabecera(cabeceras: &str, nombre_lower: &str) -> Option<String> {
    for linea in cabeceras.lines().skip(1) {
        if let Some((k, v)) = linea.split_once(':') {
            if k.trim().eq_ignore_ascii_case(nombre_lower) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn enviar_frame(
    stream: &mut TcpStream,
    opcode: u8,
    payload: &[u8],
    enmascarar: bool,
) -> Result<(), String> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | (opcode & 0x0F));

    let mask_bit = if enmascarar { 0x80u8 } else { 0x00u8 };
    let len = payload.len();
    if len < 126 {
        frame.push(mask_bit | (len as u8));
    } else if len <= 65535 {
        frame.push(mask_bit | 126);
        frame.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        frame.push(mask_bit | 127);
        frame.extend_from_slice(&(len as u64).to_be_bytes());
    }

    if enmascarar {
        let mask = generar_mascara();
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
    } else {
        frame.extend_from_slice(payload);
    }

    stream
        .write_all(&frame)
        .map_err(|e| format!("error enviando frame WebSocket: {}", e))?;
    stream
        .flush()
        .map_err(|e| format!("error enviando frame WebSocket: {}", e))
}

fn leer_frame(stream: &mut TcpStream) -> Result<(bool, u8, Vec<u8>), String> {
    let mut hdr = [0u8; 2];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| format!("error leyendo frame WebSocket: {}", e))?;

    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let len_tag = hdr[1] & 0x7F;

    let payload_len = match len_tag {
        0..=125 => len_tag as usize,
        126 => {
            let mut b = [0u8; 2];
            stream
                .read_exact(&mut b)
                .map_err(|e| format!("error leyendo longitud WebSocket: {}", e))?;
            u16::from_be_bytes(b) as usize
        }
        127 => {
            let mut b = [0u8; 8];
            stream
                .read_exact(&mut b)
                .map_err(|e| format!("error leyendo longitud WebSocket: {}", e))?;
            u64::from_be_bytes(b) as usize
        }
        _ => unreachable!(),
    };

    if payload_len > MAX_FRAME_LEN {
        return Err("frame WebSocket excede el límite máximo permitido (16 MB)".to_string());
    }

    let mask = if masked {
        let mut m = [0u8; 4];
        stream
            .read_exact(&mut m)
            .map_err(|e| format!("error leyendo máscara WebSocket: {}", e))?;
        Some(m)
    } else {
        None
    };

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        stream
            .read_exact(&mut payload)
            .map_err(|e| format!("error leyendo payload WebSocket: {}", e))?;
    }

    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i & 3];
        }
    }

    Ok((fin, opcode, payload))
}

fn recibir_mensaje(stream: &mut TcpStream, es_cliente: bool) -> Result<Vec<u8>, String> {
    let mut acumulado = Vec::new();
    let mut en_curso = false;

    loop {
        let (fin, opcode, payload) = leer_frame(stream)?;
        match opcode {
            0x8 => {
                let _ = enviar_frame(stream, 0x8, &[], es_cliente);
                return Err("conexión WebSocket cerrada por el remoto".to_string());
            }
            0x9 => {
                // Responder Pong automáticamente
                let _ = enviar_frame(stream, 0xA, &payload, es_cliente);
            }
            0xA => {
                // Pong: ignorar
            }
            0x1 | 0x2 => {
                if fin {
                    return Ok(payload);
                }
                acumulado.clear();
                acumulado.extend_from_slice(&payload);
                en_curso = true;
            }
            0x0 => {
                if !en_curso {
                    return Err("frame de continuación WebSocket inesperado".to_string());
                }
                if acumulado.len() + payload.len() > MAX_FRAME_LEN {
                    return Err("mensaje WebSocket fragmentado demasiado grande".to_string());
                }
                acumulado.extend_from_slice(&payload);
                if fin {
                    return Ok(acumulado);
                }
            }
            otro => {
                return Err(format!("opcode WebSocket no soportado: 0x{:x}", otro));
            }
        }
    }
}

// ======================== SHA-1, BASE64 Y NONCE ========================

fn semilla_pseudoaleatoria() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let c = NONCE_CTR.fetch_add(1, Ordering::Relaxed);
    let mut x = nanos ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn generar_clave_ws() -> String {
    let a = semilla_pseudoaleatoria().to_le_bytes();
    let b = semilla_pseudoaleatoria().to_le_bytes();
    let mut raw = [0u8; 16];
    raw[..8].copy_from_slice(&a);
    raw[8..].copy_from_slice(&b);
    base64_encode(&raw)
}

fn generar_mascara() -> [u8; 4] {
    let x = semilla_pseudoaleatoria();
    [
        (x & 0xFF) as u8,
        ((x >> 8) & 0xFF) as u8,
        ((x >> 16) & 0xFF) as u8,
        ((x >> 24) & 0xFF) as u8,
    ]
}

fn calcular_accept(key: &str) -> String {
    let combinado = format!("{}{}", key.trim(), WS_GUID);
    let digest = sha1(combinado.as_bytes());
    base64_encode(&digest)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = if chunk.len() > 1 { chunk[1] } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] } else { 0 };
        out.push(TABLA[(b0 >> 2) as usize] as char);
        out.push(TABLA[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLA[(((b1 & 0x0F) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLA[(b2 & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifica_vector_rfc6455_sha1_base64() {
        assert_eq!(
            calcular_accept("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }
}
