use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HTTP_HEADER: usize = 16 * 1024;
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
const MAX_LECTURA_TCP: usize = 1024 * 1024;
const MAX_PUENTES_ACTIVOS: usize = 512;
const MAX_HTTP_RESP_HEADER: usize = 64 * 1024;
const MAX_HTTP_BODY: usize = 16 * 1024 * 1024;
const MAX_HTTP_REDIRECTS: usize = 5;

pub struct RespuestaHttp {
    pub estado: u16,
    pub cuerpo: String,
    pub cabeceras_json: String,
    pub url_final: String,
}

pub struct PeticionHttp {
    pub id: String,
    pub metodo: String,
    pub ruta: String,
    pub consulta: String,
    pub cabeceras_json: String,
    pub cuerpo: String,
    pub ip: String,
}

const MAX_CONEXIONES_HTTP_PENDIENTES: usize = 1024;

static NONCE_CTR: AtomicU64 = AtomicU64::new(1);

struct GuardiaPuente(Arc<AtomicUsize>);

impl Drop for GuardiaPuente {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) enum Flujo {
    Plano(TcpStream),
    TlsCliente(Box<StreamOwned<ClientConnection, TcpStream>>),
    TlsServidor(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl Flujo {
    fn sock_ref(&self) -> &TcpStream {
        match self {
            Flujo::Plano(s) => s,
            Flujo::TlsCliente(s) => &s.sock,
            Flujo::TlsServidor(s) => &s.sock,
        }
    }

    pub(crate) fn set_nodelay(&self, nodelay: bool) -> std::io::Result<()> {
        self.sock_ref().set_nodelay(nodelay)
    }

    pub(crate) fn set_read_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.sock_ref().set_read_timeout(dur)
    }

    pub(crate) fn set_write_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
        self.sock_ref().set_write_timeout(dur)
    }

    fn set_nonblocking(&self, nb: bool) -> std::io::Result<()> {
        self.sock_ref().set_nonblocking(nb)
    }

    pub(crate) fn shutdown(&mut self, how: Shutdown) {
        match self {
            Flujo::Plano(s) => {
                let _ = s.shutdown(how);
            }
            Flujo::TlsCliente(s) => {
                if matches!(how, Shutdown::Write | Shutdown::Both) {
                    s.conn.send_close_notify();
                    let _ = s.flush();
                }
                let _ = s.sock.shutdown(how);
            }
            Flujo::TlsServidor(s) => {
                if matches!(how, Shutdown::Write | Shutdown::Both) {
                    s.conn.send_close_notify();
                    let _ = s.flush();
                }
                let _ = s.sock.shutdown(how);
            }
        }
    }
}

impl Read for Flujo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Flujo::Plano(s) => s.read(buf),
            Flujo::TlsCliente(s) => s.read(buf),
            Flujo::TlsServidor(s) => s.read(buf),
        }
    }
}

impl Write for Flujo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Flujo::Plano(s) => s.write(buf),
            Flujo::TlsCliente(s) => s.write(buf),
            Flujo::TlsServidor(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Flujo::Plano(s) => s.flush(),
            Flujo::TlsCliente(s) => s.flush(),
            Flujo::TlsServidor(s) => s.flush(),
        }
    }
}

struct ConexionWs {
    stream: Flujo,
    es_cliente: bool,
}

struct ServidorTls {
    listener: TcpListener,
    config: Arc<ServerConfig>,
}

pub(crate) fn validar_destino_tcp(direccion: &str, permitidos: &[String]) -> Result<(), String> {
    let (host, port) = parsear_host_puerto(direccion)?;
    validar_destino_red(&host, port, permitidos)
}

pub enum OrigenServidorEnrutador {
    Tcp,
    HttpPlano,
    HttpTls(Arc<ServerConfig>),
    Tls(Arc<ServerConfig>),
    Ws,
}

pub struct ServidorEnrutadorExtraido {
    pub listener: TcpListener,
    pub origen: OrigenServidorEnrutador,
    pub filtro: Option<crate::firewall::FiltroFirewall>,
}

pub struct ServidorHttpExtraido {
    pub listener: TcpListener,
    pub tls_config: Option<Arc<ServerConfig>>,
    pub filtro: Option<crate::firewall::FiltroFirewall>,
}

pub(crate) fn escribir_flujo_crudo(flujo: &mut Flujo, datos: &[u8]) -> Result<(), String> {
    flujo
        .write_all(datos)
        .and_then(|_| flujo.flush())
        .map_err(|e| format!("error escribiendo respuesta cacheada: {}", e))
}

pub(crate) fn preparar_peticion_http_entrante(
    stream: TcpStream,
    peer_ip: String,
    tls_cfg: Option<Arc<ServerConfig>>,
    filtro: Option<&Arc<std::sync::Mutex<crate::firewall::FiltroFirewall>>>,
) -> Result<Option<(Flujo, PeticionHttp)>, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let es_tls = tls_cfg.is_some();
    let mut flujo = if let Some(config) = tls_cfg {
        let conn = ServerConnection::new(config)
            .map_err(|e| format!("error creando sesión HTTPS: {}", e))?;
        let mut tls = StreamOwned::new(conn, stream);
        while tls.conn.is_handshaking() {
            tls.conn
                .complete_io(&mut tls.sock)
                .map_err(|e| format!("error en handshake HTTPS: {}", e))?;
        }
        Flujo::TlsServidor(Box::new(tls))
    } else {
        Flujo::Plano(stream)
    };

    let (metodo, ruta, consulta, cabeceras, cuerpo_bytes) =
        leer_peticion_http_entrante(&mut flujo)?;

    if es_tls {
        if let Some(f_arc) = filtro {
            let mut vista = format!("{} {}", metodo, ruta);
            if !consulta.is_empty() {
                vista.push('?');
                vista.push_str(&consulta);
            }
            vista.push_str(" HTTP/1.1\r\n");
            for (k, v) in &cabeceras {
                if vista.len() >= 1536 {
                    break;
                }
                vista.push_str(k);
                vista.push_str(": ");
                vista.push_str(v);
                vista.push_str("\r\n");
            }
            vista.push_str("\r\n");
            let resto = 2048usize.saturating_sub(vista.len());
            if resto > 0 && !cuerpo_bytes.is_empty() {
                let corte = cuerpo_bytes.len().min(resto);
                vista.push_str(&String::from_utf8_lossy(&cuerpo_bytes[..corte]));
            }
            let permitido = if let Ok(mut f) = f_arc.lock() {
                f.evaluar(&peer_ip, &vista)
            } else {
                false
            };
            if !permitido {
                return Ok(None);
            }
        }
    }

    Ok(Some((
        flujo,
        PeticionHttp {
            id: String::new(),
            metodo,
            ruta,
            consulta,
            cabeceras_json: serializar_mapa_json_http(&cabeceras),
            cuerpo: String::from_utf8_lossy(&cuerpo_bytes).into_owned(),
            ip: peer_ip,
        },
    )))
}

enum ServidorHttp {
    Plano(TcpListener),
    Tls(ServidorTls),
}

pub const SENAL_RECARGA_CALIENTE: &str = "__LUX_HOT_SWAP_RECARGA__";

fn aceptar_tcp_con_recarga(
    listener: &TcpListener,
    senal: Option<&Arc<std::sync::atomic::AtomicBool>>,
    ctx: &str,
) -> Result<(TcpStream, std::net::SocketAddr), String> {
    let Some(senal) = senal else {
        return listener
            .accept()
            .map_err(|e| format!("error aceptando conexión {}: {}", ctx, e));
    };
    let _ = listener.set_nonblocking(true);
    let res = loop {
        if senal.load(Ordering::SeqCst) {
            break Err(SENAL_RECARGA_CALIENTE.to_string());
        }
        match listener.accept() {
            Ok((s, addr)) => {
                let _ = s.set_nonblocking(false);
                break Ok((s, addr));
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                break Err(format!("error aceptando conexión {}: {}", ctx, e));
            }
        }
    };
    let _ = listener.set_nonblocking(false);
    res
}

#[derive(Default)]
pub struct GestorRed {
    siguiente_id: i64,
    servidores: HashMap<i64, TcpListener>,
    servidores_dir: HashMap<String, i64>,
    conexiones: HashMap<i64, ConexionWs>,
    servidores_tcp: HashMap<i64, TcpListener>,
    servidores_tls: HashMap<i64, ServidorTls>,
    conexiones_tcp: HashMap<i64, Flujo>,
    servidores_http: HashMap<i64, ServidorHttp>,
    servidores_http_dir: HashMap<String, i64>,
    conexiones_http: HashMap<i64, Flujo>,
    claves_cache_http: HashMap<i64, String>,
    puentes_activos: Arc<AtomicUsize>,
    senal_recarga: Option<Arc<std::sync::atomic::AtomicBool>>,
    filtros_red: HashMap<i64, crate::firewall::FiltroFirewall>,
}

impl GestorRed {
    pub fn configurar_senal_recarga(&mut self, senal: Option<Arc<std::sync::atomic::AtomicBool>>) {
        self.senal_recarga = senal;
    }

    pub fn registrar_filtro(
        &mut self,
        srv_id: i64,
        filtro: crate::firewall::FiltroFirewall,
    ) -> Result<(), String> {
        let existe = self.servidores_http.contains_key(&srv_id)
            || self.servidores_tcp.contains_key(&srv_id)
            || self.servidores.contains_key(&srv_id)
            || self.servidores_tls.contains_key(&srv_id);
        if !existe {
            return Err(format!("servidor de red {} no existe", srv_id));
        }
        self.filtros_red.insert(srv_id, filtro);
        Ok(())
    }

    pub fn tiene_filtro(&self, srv_id: i64) -> bool {
        self.filtros_red.contains_key(&srv_id)
    }

    pub fn extraer_servidor_enrutador(
        &mut self,
        srv_id: i64,
    ) -> Result<ServidorEnrutadorExtraido, String> {
        let filtro = self.filtros_red.remove(&srv_id);
        if let Some(listener) = self.servidores_tcp.remove(&srv_id) {
            return Ok(ServidorEnrutadorExtraido {
                listener,
                origen: OrigenServidorEnrutador::Tcp,
                filtro,
            });
        }
        if let Some(srv) = self.servidores_http.remove(&srv_id) {
            let (listener, origen) = match srv {
                ServidorHttp::Plano(l) => (l, OrigenServidorEnrutador::HttpPlano),
                ServidorHttp::Tls(t) => (t.listener, OrigenServidorEnrutador::HttpTls(t.config)),
            };
            return Ok(ServidorEnrutadorExtraido {
                listener,
                origen,
                filtro,
            });
        }
        if let Some(t) = self.servidores_tls.remove(&srv_id) {
            return Ok(ServidorEnrutadorExtraido {
                listener: t.listener,
                origen: OrigenServidorEnrutador::Tls(t.config),
                filtro,
            });
        }
        if let Some(listener) = self.servidores.remove(&srv_id) {
            return Ok(ServidorEnrutadorExtraido {
                listener,
                origen: OrigenServidorEnrutador::Ws,
                filtro,
            });
        }
        if let Some(f) = filtro {
            self.filtros_red.insert(srv_id, f);
        }
        Err(format!(
            "servidor {} no existe para red_enrutar_con()",
            srv_id
        ))
    }

    pub fn restaurar_servidor_enrutador(
        &mut self,
        srv_id: i64,
        extraido: ServidorEnrutadorExtraido,
    ) {
        match extraido.origen {
            OrigenServidorEnrutador::Tcp => {
                self.servidores_tcp.insert(srv_id, extraido.listener);
            }
            OrigenServidorEnrutador::HttpPlano => {
                self.servidores_http
                    .insert(srv_id, ServidorHttp::Plano(extraido.listener));
            }
            OrigenServidorEnrutador::HttpTls(config) => {
                self.servidores_http.insert(
                    srv_id,
                    ServidorHttp::Tls(ServidorTls {
                        listener: extraido.listener,
                        config,
                    }),
                );
            }
            OrigenServidorEnrutador::Tls(config) => {
                self.servidores_tls.insert(
                    srv_id,
                    ServidorTls {
                        listener: extraido.listener,
                        config,
                    },
                );
            }
            OrigenServidorEnrutador::Ws => {
                self.servidores.insert(srv_id, extraido.listener);
            }
        }
        if let Some(f) = extraido.filtro {
            self.filtros_red.insert(srv_id, f);
        }
    }

    pub fn extraer_servidor_http(&mut self, srv_id: i64) -> Result<ServidorHttpExtraido, String> {
        let srv = self
            .servidores_http
            .remove(&srv_id)
            .ok_or_else(|| format!("servidor HTTP/HTTPS {} no existe", srv_id))?;
        let filtro = self.filtros_red.remove(&srv_id);
        let (listener, tls_config) = match srv {
            ServidorHttp::Plano(l) => (l, None),
            ServidorHttp::Tls(t) => (t.listener, Some(t.config)),
        };
        Ok(ServidorHttpExtraido {
            listener,
            tls_config,
            filtro,
        })
    }

    pub fn restaurar_servidor_http(&mut self, srv_id: i64, extraido: ServidorHttpExtraido) {
        let srv = match extraido.tls_config {
            Some(config) => ServidorHttp::Tls(ServidorTls {
                listener: extraido.listener,
                config,
            }),
            None => ServidorHttp::Plano(extraido.listener),
        };
        self.servidores_http.insert(srv_id, srv);
        if let Some(f) = extraido.filtro {
            self.filtros_red.insert(srv_id, f);
        }
    }

    pub(crate) fn registrar_conexion_http(&mut self, flujo: Flujo) -> i64 {
        let id = self.nuevo_id();
        self.conexiones_http.insert(id, flujo);
        id
    }

    pub fn tiene_conexion_http(&self, id: i64) -> bool {
        self.conexiones_http.contains_key(&id)
    }

    pub(crate) fn registrar_clave_cache_http(&mut self, id: i64, clave: String) {
        self.claves_cache_http.insert(id, clave);
    }

    pub(crate) fn tomar_clave_cache_http(&mut self, id_str: &str) -> Option<String> {
        let id = id_str.trim().parse::<i64>().ok()?;
        self.claves_cache_http.remove(&id)
    }

    pub fn descartar_conexion_http(&mut self, id: i64) {
        let _ = self.conexiones_http.remove(&id);
        let _ = self.claves_cache_http.remove(&id);
    }

    pub fn filtro_estadisticas(&self, srv_id: i64) -> Vec<(String, String)> {
        if let Some(f) = self.filtros_red.get(&srv_id) {
            f.estadisticas()
        } else {
            vec![
                ("activo".to_string(), "falso".to_string()),
                ("funcion".to_string(), String::new()),
                ("permitidas".to_string(), "0".to_string()),
                ("bloqueadas".to_string(), "0".to_string()),
                ("bloqueadas_ban".to_string(), "0".to_string()),
                ("ips_baneadas".to_string(), "0".to_string()),
                ("claves_tasa".to_string(), "0".to_string()),
                ("errores".to_string(), "0".to_string()),
                ("ultimo_us".to_string(), "0".to_string()),
                ("promedio_us".to_string(), "0".to_string()),
            ]
        }
    }

    fn evaluar_filtro_stream(&mut self, srv_id: i64, stream: &TcpStream, peer_ip: &str) -> bool {
        if let Some(filtro) = self.filtros_red.get_mut(&srv_id) {
            if filtro.esta_baneada(peer_ip) {
                return false;
            }
        } else {
            return true;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 2048];
        let n = stream.peek(&mut buf).unwrap_or(0);
        let payload = String::from_utf8_lossy(&buf[..n]);
        match self.filtros_red.get_mut(&srv_id) {
            Some(filtro) => filtro.evaluar(peer_ip, &payload),
            None => true,
        }
    }

    fn evaluar_filtro_texto(&mut self, srv_id: i64, peer_ip: &str, payload: &str) -> bool {
        match self.filtros_red.get_mut(&srv_id) {
            Some(filtro) => {
                if filtro.esta_baneada(peer_ip) {
                    return false;
                }
                filtro.evaluar(peer_ip, payload)
            }
            None => true,
        }
    }

    fn nuevo_id(&mut self) -> i64 {
        self.siguiente_id += 1;
        self.siguiente_id
    }

    pub fn conectar(&mut self, url: &str, permitidos: &[String]) -> Result<i64, String> {
        let (es_tls, host, port, path, host_header) = parsear_url_ws(url)?;
        let mut stream = conectar_flujo_validado(
            &host,
            port,
            url,
            es_tls,
            permitidos,
            Duration::from_secs(5),
            Duration::from_secs(30),
        )?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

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
        validar_destino_escucha(&host, port, permitidos)?;

        if port != 0 {
            if let Some(&id_ex) = self.servidores_dir.get(direccion) {
                if self.servidores.contains_key(&id_ex) {
                    return Ok(id_ex);
                }
            }
        }
        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores.insert(id, listener);
        if port != 0 {
            self.servidores_dir.insert(direccion.to_string(), id);
        }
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
        let senal = self.senal_recarga.clone();
        let mut stream = loop {
            let (s, addr) = {
                let listener = self
                    .servidores
                    .get(&srv_id)
                    .ok_or_else(|| format!("servidor WebSocket {} no existe", srv_id))?;
                aceptar_tcp_con_recarga(listener, senal.as_ref(), "WebSocket")?
            };
            let _ = s.set_nodelay(true);
            let peer_ip = addr.ip().to_string();
            if !self.evaluar_filtro_stream(srv_id, &s, &peer_ip) {
                drop(s);
                continue;
            }
            break s;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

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

        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones.insert(
            id,
            ConexionWs {
                stream: Flujo::Plano(stream),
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
        let senal = self.senal_recarga.clone();
        let conn = self
            .conexiones
            .get_mut(&id)
            .ok_or_else(|| format!("conexión WebSocket {} no existe", id))?;
        if let Some(ref s) = senal {
            if let Flujo::Plano(ref tcp) = conn.stream {
                let _ = tcp.set_read_timeout(Some(Duration::from_millis(50)));
                let mut b = [0u8; 1];
                loop {
                    if s.load(Ordering::SeqCst) {
                        let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
                        return Err(SENAL_RECARGA_CALIENTE.to_string());
                    }
                    match tcp.peek(&mut b) {
                        Ok(_) => break,
                        Err(ref e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                }
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
            }
        }
        recibir_mensaje(&mut conn.stream, conn.es_cliente)
    }

    pub fn cerrar(&mut self, id: i64) {
        if let Some(mut conn) = self.conexiones.remove(&id) {
            let _ = enviar_frame(&mut conn.stream, 0x8, &[], conn.es_cliente);
            conn.stream.shutdown(Shutdown::Both);
            return;
        }
        let _ = self.servidores.remove(&id);
        self.servidores_dir.retain(|_, v| *v != id);
    }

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
        validar_destino_escucha(&host, port, permitidos)?;

        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar TCP en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores_tcp.insert(id, listener);
        Ok(id)
    }

    pub fn tcp_puerto(&self, srv_id: i64) -> Result<i64, String> {
        if let Some(listener) = self.servidores_tcp.get(&srv_id) {
            let addr = listener
                .local_addr()
                .map_err(|e| format!("error consultando puerto TCP local: {}", e))?;
            return Ok(addr.port() as i64);
        }
        if let Some(srv) = self.servidores_tls.get(&srv_id) {
            let addr = srv
                .listener
                .local_addr()
                .map_err(|e| format!("error consultando puerto TLS local: {}", e))?;
            return Ok(addr.port() as i64);
        }
        Err(format!("servidor TCP/TLS {} no existe", srv_id))
    }

    pub fn tcp_aceptar(&mut self, srv_id: i64) -> Result<i64, String> {
        let stream = loop {
            let (s, addr) = {
                let listener = self
                    .servidores_tcp
                    .get(&srv_id)
                    .ok_or_else(|| format!("servidor TCP {} no existe", srv_id))?;
                listener
                    .accept()
                    .map_err(|e| format!("error aceptando conexión TCP: {}", e))?
            };
            let _ = s.set_nodelay(true);
            let peer_ip = addr.ip().to_string();
            if !self.evaluar_filtro_stream(srv_id, &s, &peer_ip) {
                drop(s);
                continue;
            }
            break s;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones_tcp.insert(id, Flujo::Plano(stream));
        Ok(id)
    }

    pub fn tcp_conectar(&mut self, direccion: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        let stream =
            conectar_tcp_validado(&host, port, direccion, permitidos, Duration::from_secs(5))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones_tcp.insert(id, Flujo::Plano(stream));
        Ok(id)
    }

    pub fn tls_conectar(&mut self, direccion: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        let flujo = conectar_flujo_validado(
            &host,
            port,
            direccion,
            true,
            permitidos,
            Duration::from_secs(5),
            Duration::from_secs(30),
        )?;
        let id = self.nuevo_id();
        self.conexiones_tcp.insert(id, flujo);
        Ok(id)
    }

    pub fn tls_escuchar(
        &mut self,
        direccion: &str,
        cert_path: &Path,
        clave_path: &Path,
        permitidos: &[String],
    ) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        validar_destino_escucha(&host, port, permitidos)?;

        let cert_bytes = std::fs::read(cert_path)
            .map_err(|e| format!("error leyendo certificado '{}': {}", cert_path.display(), e))?;
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                format!(
                    "error parseando certificado PEM '{}': {}",
                    cert_path.display(),
                    e
                )
            })?;
        if certs.is_empty() {
            return Err(format!(
                "no se encontraron certificados PEM en '{}'",
                cert_path.display()
            ));
        }

        let clave_bytes = std::fs::read(clave_path).map_err(|e| {
            format!(
                "error leyendo clave privada '{}': {}",
                clave_path.display(),
                e
            )
        })?;
        let clave = PrivateKeyDer::from_pem_slice(&clave_bytes).map_err(|e| {
            format!(
                "error parseando clave privada PEM '{}': {}",
                clave_path.display(),
                e
            )
        })?;

        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("error inicializando configuración TLS servidor: {}", e))?
            .with_no_client_auth()
            .with_single_cert(certs, clave)
            .map_err(|e| format!("certificado/clave TLS inválidos: {}", e))?;

        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar TLS en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores_tls.insert(
            id,
            ServidorTls {
                listener,
                config: Arc::new(config),
            },
        );
        Ok(id)
    }

    pub fn tls_aceptar(&mut self, srv_id: i64) -> Result<i64, String> {
        let (stream, config) = loop {
            let (s, addr, cfg) = {
                let srv = self
                    .servidores_tls
                    .get(&srv_id)
                    .ok_or_else(|| format!("servidor TLS {} no existe", srv_id))?;
                let (s, addr) = srv
                    .listener
                    .accept()
                    .map_err(|e| format!("error aceptando conexión TLS: {}", e))?;
                (s, addr, Arc::clone(&srv.config))
            };
            let peer_ip = addr.ip().to_string();
            if !self.evaluar_filtro_texto(srv_id, &peer_ip, "") {
                drop(s);
                continue;
            }
            break (s, cfg);
        };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let conn = ServerConnection::new(config)
            .map_err(|e| format!("error creando sesión TLS servidor: {}", e))?;
        let mut tls = StreamOwned::new(conn, stream);
        while tls.conn.is_handshaking() {
            tls.conn
                .complete_io(&mut tls.sock)
                .map_err(|e| format!("error en handshake TLS entrante: {}", e))?;
        }
        let _ = tls.sock.set_read_timeout(Some(Duration::from_secs(30)));
        let _ = tls.sock.set_write_timeout(Some(Duration::from_secs(15)));

        let id = self.nuevo_id();
        self.conexiones_tcp
            .insert(id, Flujo::TlsServidor(Box::new(tls)));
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
            .ok_or_else(|| format!("socket TCP/TLS {} no existe", id))?;
        let mut buf = vec![0u8; limite];
        let n = stream
            .read(&mut buf)
            .map_err(|e| format!("error leyendo de socket {}: {}", id, e))?;
        buf.truncate(n);
        Ok(buf)
    }

    pub fn tcp_escribir(&mut self, id: i64, datos: &[u8]) -> Result<i64, String> {
        let stream = self
            .conexiones_tcp
            .get_mut(&id)
            .ok_or_else(|| format!("socket TCP/TLS {} no existe", id))?;
        stream
            .write_all(datos)
            .map_err(|e| format!("error escribiendo en socket {}: {}", id, e))?;
        let _ = stream.flush();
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
                .map_err(|e| format!("error configurando read timeout TCP/TLS: {}", e))?;
            stream
                .set_write_timeout(dur)
                .map_err(|e| format!("error configurando write timeout TCP/TLS: {}", e))?;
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
        if let Some(mut stream) = self.conexiones_tcp.remove(&id) {
            stream.shutdown(Shutdown::Both);
            return;
        }
        if self.servidores_tcp.remove(&id).is_some() {
            return;
        }
        let _ = self.servidores_tls.remove(&id);
    }

    pub fn tcp_puente(&mut self, id_a: i64, id_b: i64) -> Result<(), String> {
        if id_a == id_b {
            return Err("tcp_puente requiere dos sockets distintos".to_string());
        }
        if !self.conexiones_tcp.contains_key(&id_a) {
            return Err(format!("socket TCP/TLS {} no existe", id_a));
        }
        if !self.conexiones_tcp.contains_key(&id_b) {
            return Err(format!("socket TCP/TLS {} no existe", id_b));
        }
        let guardia = self.reservar_puente()?;

        let a = self.conexiones_tcp.remove(&id_a).unwrap();
        let b = self.conexiones_tcp.remove(&id_b).unwrap();

        match (a, b) {
            (Flujo::Plano(a_raw), Flujo::Plano(b_raw)) => {
                let _ = a_raw.set_nodelay(true);
                let _ = b_raw.set_nodelay(true);
                let _ = a_raw.set_read_timeout(None);
                let _ = b_raw.set_read_timeout(None);
                let _ = a_raw.set_write_timeout(Some(Duration::from_secs(30)));
                let _ = b_raw.set_write_timeout(Some(Duration::from_secs(30)));

                let mut a_in = a_raw;
                let mut a_out = a_in
                    .try_clone()
                    .map_err(|e| format!("error clonando socket TCP {}: {}", id_a, e))?;
                let mut b_in = b_raw;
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
            }
            (mut fa, mut fb) => {
                let _ = fa.set_nodelay(true);
                let _ = fb.set_nodelay(true);
                let _ = fa.set_read_timeout(None);
                let _ = fb.set_read_timeout(None);
                let _ = fa.set_nonblocking(true);
                let _ = fb.set_nonblocking(true);

                thread::spawn(move || {
                    let _guardia = guardia;
                    let mut buf = [0u8; 16384];
                    let mut inactivo = 0u32;
                    loop {
                        let mut actividad = false;
                        match fa.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                actividad = true;
                                if escribir_todo_nb(&mut fb, &buf[..n]).is_err() {
                                    break;
                                }
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(e) if e.kind() == ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                        match fb.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                actividad = true;
                                if escribir_todo_nb(&mut fa, &buf[..n]).is_err() {
                                    break;
                                }
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(e) if e.kind() == ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                        if actividad {
                            inactivo = 0;
                        } else {
                            inactivo = inactivo.saturating_add(1);
                            let espera = if inactivo < 20 { 1 } else { 5 };
                            thread::sleep(Duration::from_millis(espera));
                        }
                    }
                    fa.shutdown(Shutdown::Both);
                    fb.shutdown(Shutdown::Both);
                });
            }
        }

        Ok(())
    }

    pub fn ws_puente_tcp(&mut self, id_ws: i64, id_tcp: i64) -> Result<(), String> {
        if !self.conexiones.contains_key(&id_ws) {
            return Err(format!("conexión WebSocket {} no existe", id_ws));
        }
        if !self.conexiones_tcp.contains_key(&id_tcp) {
            return Err(format!("socket TCP/TLS {} no existe", id_tcp));
        }
        let guardia = self.reservar_puente()?;

        let ws = self.conexiones.remove(&id_ws).unwrap();
        let tcp = self.conexiones_tcp.remove(&id_tcp).unwrap();
        let es_cliente = ws.es_cliente;

        match (ws.stream, tcp) {
            (Flujo::Plano(ws_raw), Flujo::Plano(tcp_raw)) => {
                let _ = ws_raw.set_nodelay(true);
                let _ = tcp_raw.set_nodelay(true);
                let _ = ws_raw.set_read_timeout(None);
                let _ = tcp_raw.set_read_timeout(None);
                let _ = ws_raw.set_write_timeout(Some(Duration::from_secs(30)));
                let _ = tcp_raw.set_write_timeout(Some(Duration::from_secs(30)));

                let mut ws_in = ws_raw;
                let ws_out =
                    Arc::new(Mutex::new(ws_in.try_clone().map_err(|e| {
                        format!("error clonando socket WebSocket {}: {}", id_ws, e)
                    })?));
                let mut tcp_in = tcp_raw;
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
                                    if enviar_frame(&mut *w, 0x2, &buf[..n], es_cliente).is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                        if let Ok(mut w) = ws_out_tcp.lock() {
                            let _ = enviar_frame(&mut *w, 0x8, &[], es_cliente);
                            let _ = w.shutdown(Shutdown::Both);
                        }
                    });

                    loop {
                        match leer_frame(&mut ws_in) {
                            Ok((_, 0x8, _)) | Err(_) => break,
                            Ok((_, 0x9, payload)) => {
                                if let Ok(mut w) = ws_out.lock() {
                                    let _ = enviar_frame(&mut *w, 0xA, &payload, es_cliente);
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
            }
            (mut fws, mut ftcp) => {
                let _ = fws.set_nodelay(true);
                let _ = ftcp.set_nodelay(true);
                let _ = fws.set_read_timeout(None);
                let _ = ftcp.set_read_timeout(None);
                let _ = fws.set_nonblocking(true);
                let _ = ftcp.set_nonblocking(true);

                thread::spawn(move || {
                    let _guardia = guardia;
                    let mut buf = [0u8; 16384];
                    let mut inactivo = 0u32;
                    loop {
                        let mut actividad = false;
                        match ftcp.read(&mut buf) {
                            Ok(0) => {
                                let _ = enviar_frame_nb(&mut fws, 0x8, &[], es_cliente);
                                break;
                            }
                            Ok(n) => {
                                actividad = true;
                                if enviar_frame_nb(&mut fws, 0x2, &buf[..n], es_cliente).is_err() {
                                    break;
                                }
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                            Err(e) if e.kind() == ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                        match leer_frame_nb(&mut fws) {
                            Ok(None) => {}
                            Ok(Some((_, 0x8, _))) | Err(_) => break,
                            Ok(Some((_, 0x9, payload))) => {
                                actividad = true;
                                let _ = enviar_frame_nb(&mut fws, 0xA, &payload, es_cliente);
                            }
                            Ok(Some((_, 0xA, _))) => {
                                actividad = true;
                            }
                            Ok(Some((_, _, payload))) => {
                                actividad = true;
                                if !payload.is_empty()
                                    && escribir_todo_nb(&mut ftcp, &payload).is_err()
                                {
                                    break;
                                }
                            }
                        }
                        if actividad {
                            inactivo = 0;
                        } else {
                            inactivo = inactivo.saturating_add(1);
                            let espera = if inactivo < 20 { 1 } else { 5 };
                            thread::sleep(Duration::from_millis(espera));
                        }
                    }
                    fws.shutdown(Shutdown::Both);
                    ftcp.shutdown(Shutdown::Both);
                });
            }
        }

        Ok(())
    }

    pub fn http_escuchar(&mut self, direccion: &str, permitidos: &[String]) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        validar_destino_escucha(&host, port, permitidos)?;
        if port != 0 {
            if let Some(&id_ex) = self.servidores_http_dir.get(direccion) {
                if self.servidores_http.contains_key(&id_ex) {
                    return Ok(id_ex);
                }
            }
        }
        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar HTTP en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores_http
            .insert(id, ServidorHttp::Plano(listener));
        if port != 0 {
            self.servidores_http_dir.insert(direccion.to_string(), id);
        }
        Ok(id)
    }

    pub fn https_escuchar(
        &mut self,
        direccion: &str,
        cert_path: &Path,
        clave_path: &Path,
        permitidos: &[String],
    ) -> Result<i64, String> {
        let (host, port) = parsear_host_puerto(direccion)?;
        validar_destino_escucha(&host, port, permitidos)?;

        let cert_bytes = std::fs::read(cert_path)
            .map_err(|e| format!("error leyendo certificado '{}': {}", cert_path.display(), e))?;
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&cert_bytes)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                format!(
                    "error parseando certificado PEM '{}': {}",
                    cert_path.display(),
                    e
                )
            })?;
        if certs.is_empty() {
            return Err(format!(
                "no se encontraron certificados PEM en '{}'",
                cert_path.display()
            ));
        }

        let clave_bytes = std::fs::read(clave_path).map_err(|e| {
            format!(
                "error leyendo clave privada '{}': {}",
                clave_path.display(),
                e
            )
        })?;
        let clave = PrivateKeyDer::from_pem_slice(&clave_bytes).map_err(|e| {
            format!(
                "error parseando clave privada PEM '{}': {}",
                clave_path.display(),
                e
            )
        })?;

        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("error inicializando configuración HTTPS: {}", e))?
            .with_no_client_auth()
            .with_single_cert(certs, clave)
            .map_err(|e| format!("certificado/clave HTTPS inválidos: {}", e))?;

        let listener = TcpListener::bind(direccion)
            .map_err(|e| format!("error al escuchar HTTPS en '{}': {}", direccion, e))?;
        let id = self.nuevo_id();
        self.servidores_http.insert(
            id,
            ServidorHttp::Tls(ServidorTls {
                listener,
                config: Arc::new(config),
            }),
        );
        Ok(id)
    }

    pub fn http_puerto(&self, srv_id: i64) -> Result<i64, String> {
        let srv = self
            .servidores_http
            .get(&srv_id)
            .ok_or_else(|| format!("servidor HTTP/HTTPS {} no existe", srv_id))?;
        let listener = match srv {
            ServidorHttp::Plano(l) => l,
            ServidorHttp::Tls(t) => &t.listener,
        };
        let addr = listener
            .local_addr()
            .map_err(|e| format!("error consultando puerto HTTP local: {}", e))?;
        Ok(addr.port() as i64)
    }

    pub fn http_cerrar(&mut self, id: i64) {
        let _ = self.servidores_http.remove(&id);
        self.servidores_http_dir.retain(|_, v| *v != id);
        let _ = self.conexiones_http.remove(&id);
        let _ = self.filtros_red.remove(&id);
    }

    pub fn http_aceptar(&mut self, srv_id: i64) -> Result<PeticionHttp, String> {
        if self.conexiones_http.len() >= MAX_CONEXIONES_HTTP_PENDIENTES {
            return Err(format!(
                "límite de peticiones HTTP sin responder alcanzado ({})",
                MAX_CONEXIONES_HTTP_PENDIENTES
            ));
        }
        let senal = self.senal_recarga.clone();
        loop {
            let (stream, peer_ip, tls_cfg) = {
                let srv = self
                    .servidores_http
                    .get(&srv_id)
                    .ok_or_else(|| format!("servidor HTTP/HTTPS {} no existe", srv_id))?;
                match srv {
                    ServidorHttp::Plano(listener) => {
                        let (s, addr) = aceptar_tcp_con_recarga(listener, senal.as_ref(), "HTTP")?;
                        (s, addr.ip().to_string(), None)
                    }
                    ServidorHttp::Tls(tsrv) => {
                        let (s, addr) =
                            aceptar_tcp_con_recarga(&tsrv.listener, senal.as_ref(), "HTTPS")?;
                        (s, addr.ip().to_string(), Some(Arc::clone(&tsrv.config)))
                    }
                }
            };

            let _ = stream.set_nodelay(true);

            // HTTP plano: inspección no destructiva (TcpStream::peek) a nivel de socket antes de parsear
            if tls_cfg.is_none() && !self.evaluar_filtro_stream(srv_id, &stream, &peer_ip) {
                drop(stream);
                continue;
            }

            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

            let es_tls = tls_cfg.is_some();
            let mut flujo = if let Some(config) = tls_cfg {
                let conn = ServerConnection::new(config)
                    .map_err(|e| format!("error creando sesión HTTPS: {}", e))?;
                let mut tls = StreamOwned::new(conn, stream);
                while tls.conn.is_handshaking() {
                    tls.conn
                        .complete_io(&mut tls.sock)
                        .map_err(|e| format!("error en handshake HTTPS: {}", e))?;
                }
                Flujo::TlsServidor(Box::new(tls))
            } else {
                Flujo::Plano(stream)
            };

            let (metodo, ruta, consulta, cabeceras, cuerpo_bytes) =
                leer_peticion_http_entrante(&mut flujo)?;

            if es_tls && self.filtros_red.contains_key(&srv_id) {
                let mut vista = format!("{} {}", metodo, ruta);
                if !consulta.is_empty() {
                    vista.push('?');
                    vista.push_str(&consulta);
                }
                vista.push_str(" HTTP/1.1\r\n");
                for (k, v) in &cabeceras {
                    if vista.len() >= 1536 {
                        break;
                    }
                    vista.push_str(k);
                    vista.push_str(": ");
                    vista.push_str(v);
                    vista.push_str("\r\n");
                }
                vista.push_str("\r\n");
                let resto = 2048usize.saturating_sub(vista.len());
                if resto > 0 && !cuerpo_bytes.is_empty() {
                    let corte = cuerpo_bytes.len().min(resto);
                    vista.push_str(&String::from_utf8_lossy(&cuerpo_bytes[..corte]));
                }
                if !self.evaluar_filtro_texto(srv_id, &peer_ip, &vista) {
                    drop(flujo);
                    continue;
                }
            }

            let conn_id = self.nuevo_id();
            self.conexiones_http.insert(conn_id, flujo);

            return Ok(PeticionHttp {
                id: conn_id.to_string(),
                metodo,
                ruta,
                consulta,
                cabeceras_json: serializar_mapa_json_http(&cabeceras),
                cuerpo: String::from_utf8_lossy(&cuerpo_bytes).into_owned(),
                ip: peer_ip,
            });
        }
    }

    pub fn http_responder(
        &mut self,
        id_str: &str,
        estado: i64,
        cabeceras: &[(String, String)],
        cuerpo: &str,
    ) -> Result<(), String> {
        let id: i64 = id_str
            .trim()
            .parse()
            .map_err(|_| format!("id de petición HTTP inválido: '{}'", id_str))?;
        if !(100..=599).contains(&estado) {
            return Err(format!("código de estado HTTP inválido: {}", estado));
        }
        let mut flujo = self
            .conexiones_http
            .remove(&id)
            .ok_or_else(|| format!("petición HTTP {} no existe o ya fue respondida", id))?;

        let razon = razon_http(estado as u16);
        let mut resp = format!("HTTP/1.1 {} {}\r\n", estado, razon);
        let mut tiene_content_type = false;

        for (k, v) in cabeceras {
            if k.is_empty()
                || k.contains('\r')
                || k.contains('\n')
                || k.contains(':')
                || k.contains('\0')
                || v.contains('\r')
                || v.contains('\n')
                || v.contains('\0')
            {
                return Err(format!("cabecera HTTP inválida o insegura: '{}'", k));
            }
            let lower = k.to_ascii_lowercase();
            if lower == "content-length" || lower == "connection" || lower == "transfer-encoding" {
                continue;
            }
            if lower == "content-type" {
                tiene_content_type = true;
            }
            resp.push_str(k);
            resp.push_str(": ");
            resp.push_str(v);
            resp.push_str("\r\n");
        }

        if !tiene_content_type {
            resp.push_str("Content-Type: text/plain; charset=utf-8\r\n");
        }
        resp.push_str(&format!("Content-Length: {}\r\n", cuerpo.len()));
        resp.push_str("Connection: close\r\n\r\n");

        flujo
            .write_all(resp.as_bytes())
            .map_err(|e| format!("error enviando cabeceras HTTP: {}", e))?;
        if !cuerpo.is_empty() {
            flujo
                .write_all(cuerpo.as_bytes())
                .map_err(|e| format!("error enviando cuerpo HTTP: {}", e))?;
        }
        let _ = flujo.flush();
        if let Flujo::TlsServidor(ref mut tls) = flujo {
            tls.conn.send_close_notify();
            let _ = tls.conn.complete_io(&mut tls.sock);
        }
        Ok(())
    }

    pub fn http_obtener(
        &mut self,
        url: &str,
        permitidos: &[String],
    ) -> Result<RespuestaHttp, String> {
        self.http_enviar("GET", url, &[], "", permitidos)
    }

    pub fn http_enviar(
        &mut self,
        metodo: &str,
        url: &str,
        cabeceras: &[(String, String)],
        cuerpo: &str,
        permitidos: &[String],
    ) -> Result<RespuestaHttp, String> {
        self.http_enviar_con_timeout(metodo, url, cabeceras, cuerpo, permitidos, 30_000)
    }

    pub fn http_enviar_con_timeout(
        &mut self,
        metodo: &str,
        url: &str,
        cabeceras: &[(String, String)],
        cuerpo: &str,
        permitidos: &[String],
        timeout_ms: i64,
    ) -> Result<RespuestaHttp, String> {
        self.http_enviar_bytes_con_timeout(
            metodo,
            url,
            cabeceras,
            cuerpo.as_bytes(),
            permitidos,
            timeout_ms,
        )
    }

    pub fn http_enviar_bytes_con_timeout(
        &mut self,
        metodo: &str,
        url: &str,
        cabeceras: &[(String, String)],
        cuerpo: &[u8],
        permitidos: &[String],
        timeout_ms: i64,
    ) -> Result<RespuestaHttp, String> {
        if timeout_ms < 0 {
            return Err("timeout_ms de http_enviar no puede ser negativo".to_string());
        }
        let timeout_dur = if timeout_ms == 0 {
            Duration::from_secs(30)
        } else {
            Duration::from_millis(timeout_ms as u64)
        };
        let timeout_connect = timeout_dur.min(Duration::from_secs(15));
        let mut metodo_actual = validar_metodo_http(metodo)?;
        for (k, v) in cabeceras {
            if k.trim().is_empty()
                || k.contains('\r')
                || k.contains('\n')
                || k.contains(':')
                || v.contains('\r')
                || v.contains('\n')
            {
                return Err(format!("cabecera HTTP inválida: '{}'", k));
            }
        }

        let mut url_actual = url.trim().to_string();
        let mut cuerpo_actual = cuerpo.to_vec();
        let mut origen_inicial: Option<(bool, String, u16, bool)> = None;
        let mut cambio_origen = false;

        for _saltos in 0..=MAX_HTTP_REDIRECTS {
            let (es_tls, host, port, path, host_header) = parsear_url_http(&url_actual)?;
            let host_norm = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();

            if let Some(ref orig) = origen_inicial {
                if orig.0 != es_tls || !orig.1.eq_ignore_ascii_case(&host) || orig.2 != port {
                    cambio_origen = true;
                }
                if cambio_origen
                    && !orig.3
                    && es_host_interno_literal(&host_norm)
                    && permitidos.is_empty()
                {
                    return Err(format!(
                        "bloqueo anti-SSRF: redirección HTTP desde origen externo hacia destino interno '{}' bloqueada",
                        host
                    ));
                }
            } else {
                origen_inicial = Some((
                    es_tls,
                    host.clone(),
                    port,
                    es_host_interno_literal(&host_norm),
                ));
            }

            let mut flujo = conectar_flujo_validado(
                &host,
                port,
                &url_actual,
                es_tls,
                permitidos,
                timeout_connect,
                timeout_dur,
            )?;
            let _ = flujo.set_nodelay(true);
            let _ = flujo.set_read_timeout(Some(timeout_dur));
            let _ = flujo.set_write_timeout(Some(timeout_dur));

            let mut tiene_ua = false;
            let mut tiene_accept = false;
            let mut cabeceras_finales: Vec<(String, String)> = Vec::new();
            for (k, v) in cabeceras {
                let kl = k.trim().to_ascii_lowercase();
                if matches!(
                    kl.as_str(),
                    "host"
                        | "connection"
                        | "content-length"
                        | "transfer-encoding"
                        | "accept-encoding"
                ) {
                    continue;
                }
                if cambio_origen
                    && matches!(
                        kl.as_str(),
                        "authorization" | "cookie" | "proxy-authorization"
                    )
                {
                    continue;
                }
                if kl == "user-agent" {
                    tiene_ua = true;
                } else if kl == "accept" {
                    tiene_accept = true;
                }
                cabeceras_finales.push((k.trim().to_string(), v.trim().to_string()));
            }

            let mut req = format!(
                "{} {} HTTP/1.1\r\nHost: {}\r\n",
                metodo_actual, path, host_header
            );
            if !tiene_ua {
                req.push_str(concat!(
                    "User-Agent: Lux/",
                    env!("CARGO_PKG_VERSION"),
                    "\r\n"
                ));
            }
            if !tiene_accept {
                req.push_str("Accept: */*\r\n");
            }
            req.push_str("Accept-Encoding: identity\r\n");
            req.push_str("Connection: close\r\n");
            for (k, v) in &cabeceras_finales {
                req.push_str(&format!("{}: {}\r\n", k, v));
            }
            if !cuerpo_actual.is_empty()
                || matches!(metodo_actual.as_str(), "POST" | "PUT" | "PATCH")
            {
                req.push_str(&format!("Content-Length: {}\r\n", cuerpo_actual.len()));
            }
            req.push_str("\r\n");

            flujo
                .write_all(req.as_bytes())
                .map_err(|e| format!("error enviando petición HTTP a '{}': {}", url_actual, e))?;
            if !cuerpo_actual.is_empty() {
                flujo
                    .write_all(&cuerpo_actual)
                    .map_err(|e| format!("error enviando cuerpo HTTP a '{}': {}", url_actual, e))?;
            }
            flujo
                .flush()
                .map_err(|e| format!("error enviando petición HTTP a '{}': {}", url_actual, e))?;

            let (estado, mapa_cabs, cuerpo_bytes) =
                leer_respuesta_http(&mut flujo, &metodo_actual)?;
            flujo.shutdown(Shutdown::Both);

            if matches!(estado, 301 | 302 | 303 | 307 | 308) {
                if let Some(loc) = mapa_cabs.get("location") {
                    if _saltos == MAX_HTTP_REDIRECTS {
                        return Err(format!(
                            "demasiadas redirecciones HTTP (máximo {})",
                            MAX_HTTP_REDIRECTS
                        ));
                    }
                    url_actual = resolver_location_http(es_tls, &host, port, &path, loc)?;
                    if estado == 303
                        || ((estado == 301 || estado == 302) && metodo_actual == "POST")
                    {
                        metodo_actual = "GET".to_string();
                        cuerpo_actual.clear();
                    }
                    continue;
                }
            }

            return Ok(RespuestaHttp {
                estado,
                cuerpo: String::from_utf8_lossy(&cuerpo_bytes).to_string(),
                cabeceras_json: cabeceras_a_json(&mapa_cabs),
                url_final: url_actual,
            });
        }

        Err(format!(
            "demasiadas redirecciones HTTP (máximo {})",
            MAX_HTTP_REDIRECTS
        ))
    }
}

// ======================== CLIENTE HTTP/HTTPS ========================

fn validar_metodo_http(metodo: &str) -> Result<String, String> {
    let m = metodo.trim().to_ascii_uppercase();
    if matches!(
        m.as_str(),
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
    ) {
        Ok(m)
    } else {
        Err(format!(
            "método HTTP no soportado: '{}' (usa GET, POST, PUT, PATCH, DELETE, HEAD u OPTIONS)",
            metodo
        ))
    }
}

fn leer_exacto_acotado_reader<R: Read>(lector: &mut R, total: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(total.min(65_536));
    let mut chunk = [0u8; 65_536];
    let mut restante = total;
    while restante > 0 {
        let tomar = restante.min(chunk.len());
        lector.read_exact(&mut chunk[..tomar]).map_err(|e| {
            format!(
                "error leyendo payload HTTP/WS ({} bytes restantes): {}",
                restante, e
            )
        })?;
        out.extend_from_slice(&chunk[..tomar]);
        restante -= tomar;
    }
    Ok(out)
}

/// Rechaza URLs con caracteres de control (CR, LF, NUL, ...). El `path` y el host se
/// interpolan después en la línea de petición y en `Host:`; un salto de línea permitiría
/// inyectar cabeceras o una segunda petición. No se imprime la URL original: podría
/// contener justamente esos saltos de línea (inyección en logs).
fn rechazar_url_con_control(url: &str, esquema: &str) -> Result<(), String> {
    if url.chars().any(|c| c.is_control()) {
        return Err(format!(
            "URL {} inválida: contiene caracteres de control (posible inyección de cabeceras)",
            esquema
        ));
    }
    Ok(())
}

pub(crate) fn parsear_url_http(url: &str) -> Result<(bool, String, u16, String, String), String> {
    let u = url.trim();
    rechazar_url_con_control(u, "HTTP")?;
    let sin_frag = match u.find('#') {
        Some(idx) => &u[..idx],
        None => u,
    };
    let (es_tls, puerto_defecto, resto) = if let Some(r) = sin_frag.strip_prefix("https://") {
        (true, 443u16, r)
    } else if let Some(r) = sin_frag.strip_prefix("http://") {
        (false, 80u16, r)
    } else {
        return Err(format!(
            "URL HTTP inválida (debe iniciar con 'http://' o 'https://'): '{}'",
            url
        ));
    };

    let corte = resto.find(['/', '?']);
    let (autoridad, path) = match corte {
        Some(idx) if resto.as_bytes()[idx] == b'?' => {
            (&resto[..idx], format!("/{}", &resto[idx..]))
        }
        Some(idx) => (&resto[..idx], resto[idx..].to_string()),
        None => (resto, "/".to_string()),
    };

    if autoridad.is_empty() {
        return Err(format!("URL HTTP sin host: '{}'", url));
    }
    if autoridad.chars().any(char::is_whitespace) {
        return Err("URL HTTP inválida: el host contiene espacios".to_string());
    }
    // Un espacio sin codificar partiría la línea de petición ("GET /a b HTTP/1.1").
    let path = path.replace(' ', "%20");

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
            puerto_defecto
        };
        (h, p)
    } else if let Some((h, ps)) = autoridad.rsplit_once(':') {
        let p = ps
            .parse::<u16>()
            .map_err(|_| format!("puerto inválido en '{}'", url))?;
        (h.to_string(), p)
    } else {
        (autoridad.to_string(), puerto_defecto)
    };

    if host.is_empty() {
        return Err(format!("URL HTTP sin host: '{}'", url));
    }

    let host_fmt = if host.contains(':') {
        format!("[{}]", host)
    } else {
        host.clone()
    };
    let host_header = if port == puerto_defecto {
        host_fmt
    } else {
        format!("{}:{}", host_fmt, port)
    };

    Ok((es_tls, host, port, path, host_header))
}

fn resolver_location_http(
    es_tls: bool,
    host: &str,
    port: u16,
    path_actual: &str,
    location: &str,
) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("cabecera Location vacía en redirección HTTP".to_string());
    }
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Ok(loc.to_string());
    }
    let esquema = if es_tls { "https" } else { "http" };
    if loc.starts_with("//") {
        return Ok(format!("{}:{}", esquema, loc));
    }
    let puerto_defecto = if es_tls { 443 } else { 80 };
    let host_fmt = if host.contains(':') {
        format!("[{}]", host)
    } else {
        host.to_string()
    };
    let autoridad = if port == puerto_defecto {
        host_fmt
    } else {
        format!("{}:{}", host_fmt, port)
    };
    if loc.starts_with('/') {
        Ok(format!("{}://{}{}", esquema, autoridad, loc))
    } else {
        let sin_query = path_actual.split('?').next().unwrap_or("/");
        let base_dir = match sin_query.rfind('/') {
            Some(idx) => &sin_query[..=idx],
            None => "/",
        };
        Ok(format!("{}://{}{}{}", esquema, autoridad, base_dir, loc))
    }
}

fn leer_linea_http<R: BufRead>(lector: &mut R, limite: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut leidos = 0usize;
    loop {
        let disponible = lector
            .fill_buf()
            .map_err(|e| format!("error leyendo respuesta HTTP: {}", e))?;
        if disponible.is_empty() {
            break;
        }
        if let Some(pos) = disponible.iter().position(|&b| b == b'\n') {
            let tomar = pos + 1;
            leidos += tomar;
            if leidos > limite {
                return Err("línea HTTP excede el tamaño máximo permitido".to_string());
            }
            buf.extend_from_slice(&disponible[..tomar]);
            lector.consume(tomar);
            break;
        }
        let n = disponible.len();
        leidos += n;
        if leidos > limite {
            return Err("línea HTTP excede el tamaño máximo permitido".to_string());
        }
        buf.extend_from_slice(disponible);
        lector.consume(n);
    }
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn razon_http(codigo: u16) -> &'static str {
    match codigo {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "OK",
    }
}

fn escapar_json_http(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn serializar_mapa_json_http(mapa: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in mapa.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escapar_json_http(k));
        out.push_str("\":\"");
        out.push_str(&escapar_json_http(v));
        out.push('"');
    }
    out.push('}');
    out
}

#[allow(clippy::type_complexity)]
fn leer_peticion_http_entrante(
    flujo: &mut Flujo,
) -> Result<(String, String, String, BTreeMap<String, String>, Vec<u8>), String> {
    leer_peticion_http_de(flujo)
}

#[allow(clippy::type_complexity)]
pub(crate) fn leer_peticion_http_de<R: Read>(
    flujo: &mut R,
) -> Result<(String, String, String, BTreeMap<String, String>, Vec<u8>), String> {
    let mut lector = BufReader::new(flujo);
    let mut total_hdr = 0usize;

    let linea_req = leer_linea_http(&mut lector, MAX_HTTP_RESP_HEADER)?;
    total_hdr += linea_req.len();
    let req_trim = linea_req.trim();
    if req_trim.is_empty() {
        return Err("petición HTTP vacía".to_string());
    }

    let mut partes = req_trim.split_whitespace();
    let metodo = partes
        .next()
        .ok_or_else(|| "método HTTP faltante".to_string())?
        .to_ascii_uppercase();
    let objetivo = partes
        .next()
        .ok_or_else(|| "ruta HTTP faltante".to_string())?;
    let proto = partes
        .next()
        .ok_or_else(|| "versión HTTP faltante".to_string())?;
    if !proto.starts_with("HTTP/") {
        return Err(format!("protocolo HTTP inválido: '{}'", proto));
    }

    let (ruta, consulta) = match objetivo.split_once('?') {
        Some((r, q)) => (r.to_string(), q.to_string()),
        None => (objetivo.to_string(), String::new()),
    };

    let mut cabeceras: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let linea = leer_linea_http(&mut lector, MAX_HTTP_RESP_HEADER)?;
        total_hdr += linea.len();
        if total_hdr > MAX_HTTP_RESP_HEADER {
            return Err("cabeceras de petición HTTP demasiado grandes".to_string());
        }
        let t = linea.trim_end_matches(&['\r', '\n'][..]);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            let clave = k.trim().to_ascii_lowercase();
            let valor = v.trim().to_string();
            cabeceras
                .entry(clave)
                .and_modify(|prev| {
                    prev.push_str(", ");
                    prev.push_str(&valor);
                })
                .or_insert(valor);
        }
    }

    let es_chunked = cabeceras
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);

    let cuerpo = if es_chunked {
        leer_cuerpo_chunked(&mut lector)?
    } else if let Some(cl_str) = cabeceras.get("content-length") {
        let cl: usize = cl_str
            .trim()
            .parse()
            .map_err(|_| format!("Content-Length inválido: '{}'", cl_str))?;
        if cl > MAX_HTTP_BODY {
            return Err("cuerpo de petición HTTP excede el límite máximo (16 MB)".to_string());
        }
        leer_exacto_acotado_reader(&mut lector, cl)?
    } else {
        Vec::new()
    };

    Ok((metodo, ruta, consulta, cabeceras, cuerpo))
}

#[allow(clippy::type_complexity)]
fn leer_respuesta_http(
    flujo: &mut Flujo,
    metodo: &str,
) -> Result<(u16, BTreeMap<String, String>, Vec<u8>), String> {
    leer_respuesta_http_de(flujo, metodo)
}

#[allow(clippy::type_complexity)]
pub(crate) fn leer_respuesta_http_de<R: Read>(
    flujo: &mut R,
    metodo: &str,
) -> Result<(u16, BTreeMap<String, String>, Vec<u8>), String> {
    let mut lector = BufReader::new(flujo);
    let mut total_hdr = 0usize;

    let linea_estado = leer_linea_http(&mut lector, MAX_HTTP_RESP_HEADER)?;
    total_hdr += linea_estado.len();
    let estado_trim = linea_estado.trim();
    if estado_trim.is_empty() {
        return Err("respuesta HTTP vacía del servidor".to_string());
    }
    let mut partes_estado = estado_trim.split_whitespace();
    let proto = partes_estado.next().unwrap_or("");
    if !proto.starts_with("HTTP/") {
        return Err(format!("respuesta HTTP inválida: '{}'", estado_trim));
    }
    let estado: u16 = partes_estado
        .next()
        .ok_or_else(|| format!("código de estado HTTP faltante en '{}'", estado_trim))?
        .parse()
        .map_err(|_| format!("código de estado HTTP inválido en '{}'", estado_trim))?;

    let mut cabeceras: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let linea = leer_linea_http(&mut lector, MAX_HTTP_RESP_HEADER)?;
        total_hdr += linea.len();
        if total_hdr > MAX_HTTP_RESP_HEADER {
            return Err("cabeceras de respuesta HTTP demasiado grandes".to_string());
        }
        let t = linea.trim_end_matches(&['\r', '\n'][..]);
        if t.is_empty() {
            break;
        }
        if let Some((k, v)) = t.split_once(':') {
            let clave = k.trim().to_ascii_lowercase();
            let valor = v.trim().to_string();
            cabeceras
                .entry(clave)
                .and_modify(|prev| {
                    prev.push_str(", ");
                    prev.push_str(&valor);
                })
                .or_insert(valor);
        }
    }

    if metodo == "HEAD" || estado == 204 || estado == 304 || (100..200).contains(&estado) {
        return Ok((estado, cabeceras, Vec::new()));
    }

    let es_chunked = cabeceras
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);

    let cuerpo = if es_chunked {
        leer_cuerpo_chunked(&mut lector)?
    } else if let Some(cl_str) = cabeceras.get("content-length") {
        let cl: usize = cl_str
            .trim()
            .parse()
            .map_err(|_| format!("Content-Length inválido: '{}'", cl_str))?;
        if cl > MAX_HTTP_BODY {
            return Err("respuesta HTTP excede el límite máximo permitido (16 MB)".to_string());
        }
        leer_exacto_acotado_reader(&mut lector, cl)?
    } else {
        leer_hasta_eof_http(&mut lector)?
    };

    Ok((estado, cabeceras, cuerpo))
}

fn leer_cuerpo_chunked<R: BufRead>(lector: &mut R) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        let linea = leer_linea_http(lector, 4096)?;
        let hex_str = linea
            .trim_end_matches(&['\r', '\n'][..])
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        if hex_str.is_empty() {
            return Err("bloque chunked HTTP inesperado o vacío".to_string());
        }
        let tam = usize::from_str_radix(hex_str, 16)
            .map_err(|_| format!("tamaño de chunk HTTP inválido: '{}'", hex_str))?;
        if tam == 0 {
            break;
        }
        if body.len().saturating_add(tam) > MAX_HTTP_BODY {
            return Err("respuesta HTTP chunked excede el límite máximo (16 MB)".to_string());
        }
        let chunk_bytes = leer_exacto_acotado_reader(lector, tam)?;
        body.extend_from_slice(&chunk_bytes);
        let _ = leer_linea_http(lector, 256)?;
    }
    Ok(body)
}

fn leer_hasta_eof_http<R: Read>(lector: &mut R) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match lector.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if body.len().saturating_add(n) > MAX_HTTP_BODY {
                    return Err(
                        "respuesta HTTP excede el límite máximo permitido (16 MB)".to_string()
                    );
                }
                body.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("error leyendo cuerpo HTTP: {}", e)),
        }
    }
    Ok(body)
}

pub(crate) fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn cabeceras_a_json(cabs: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{");
    for (i, (k, v)) in cabs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escapar_json(k));
        out.push(':');
        out.push_str(&escapar_json(v));
    }
    out.push('}');
    out
}

// ======================== TLS Y AUXILIARES NO BLOQUEANTES ========================

fn crear_config_tls_cliente() -> Result<Arc<ClientConfig>, String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("error inicializando configuración TLS cliente: {}", e))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn es_ip_interna_restringida(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                // 0.0.0.0/8 ("esta red"): Linux enruta 0.x.y.z hacia el propio host.
                || o[0] == 0
                // 100.64.0.0/10 (CGNAT; incluye el metadata de Alibaba Cloud 100.100.100.200).
                || (o[0] == 100 && (o[1] & 0b1100_0000) == 64)
                // 192.0.0.0/24 (IETF Protocol Assignments).
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                // 240.0.0.0/4 (reservado; 255.255.255.255 ya cae aquí).
                || o[0] >= 240
            // 198.18.0.0/15 NO se bloquea a propósito: los proxies/VPN "fake-IP"
            // (p. ej. Clash en Android) resuelven todos los dominios a ese rango.
        }
        std::net::IpAddr::V6(v6) => {
            // IMPORTANTE: loopback y "::" se evalúan ANTES de cualquier conversión a IPv4.
            // `Ipv6Addr::to_ipv4()` convierte "::1" en 0.0.0.1, que no es loopback IPv4, y
            // dejaba pasar el loopback IPv6 como destino público.
            if v6.is_loopback() || v6.is_unspecified() {
                return true;
            }
            if let Some(v4) = v6.to_ipv4_mapped() {
                return es_ip_interna_restringida(std::net::IpAddr::V4(v4));
            }
            let seg = v6.segments();
            // IPv4-compatible obsoleta (::a.b.c.d): los primeros 96 bits son cero.
            if seg[..6].iter().all(|s| *s == 0) {
                let emb = std::net::Ipv4Addr::from(((seg[6] as u32) << 16) | (seg[7] as u32));
                return es_ip_interna_restringida(std::net::IpAddr::V4(emb));
            }
            // NAT64 64:ff9b::/96 (IPv4 embebida en los últimos 32 bits).
            if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6].iter().all(|s| *s == 0) {
                let emb = std::net::Ipv4Addr::from(((seg[6] as u32) << 16) | (seg[7] as u32));
                return es_ip_interna_restringida(std::net::IpAddr::V4(emb));
            }
            // NAT64 de uso local 64:ff9b:1::/48 (RFC 8215): no es destino público.
            if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0x0001 {
                return true;
            }
            // 6to4 2002::/16: IPv4 embebida en seg[1..3].
            if seg[0] == 0x2002 {
                let emb = std::net::Ipv4Addr::from(((seg[1] as u32) << 16) | (seg[2] as u32));
                return es_ip_interna_restringida(std::net::IpAddr::V4(emb));
            }
            v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] & 0xffc0) == 0xfec0
        }
    }
}

pub(crate) fn validar_ip_resuelta_anti_rebinding(
    host: &str,
    ip: std::net::IpAddr,
) -> Result<(), String> {
    let limpio = host.trim().trim_start_matches('[').trim_end_matches(']');
    if limpio.eq_ignore_ascii_case("localhost") || limpio.parse::<std::net::IpAddr>().is_ok() {
        return Ok(());
    }
    if es_ip_interna_restringida(ip) {
        return Err(format!(
            "bloqueo anti-DNS-rebinding/SSRF: '{}' resolvió a IP interna {}",
            host, ip
        ));
    }
    Ok(())
}

pub(crate) fn resolver_y_validar_direcciones(
    host: &str,
    port: u16,
    etiqueta: &str,
) -> Result<Vec<std::net::SocketAddr>, String> {
    let host_limpio = host.trim().trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<std::net::SocketAddr> = (host_limpio, port)
        .to_socket_addrs()
        .map_err(|e| format!("error resolviendo '{}': {}", etiqueta, e))?
        .collect();
    if addrs.is_empty() {
        return Err(format!(
            "no se resolvió ninguna dirección para '{}'",
            etiqueta
        ));
    }
    for addr in &addrs {
        validar_ip_resuelta_anti_rebinding(host_limpio, addr.ip())?;
    }
    Ok(addrs)
}

pub(crate) fn conectar_tcp_con_timeout(
    host: &str,
    port: u16,
    etiqueta: &str,
) -> Result<TcpStream, String> {
    conectar_tcp_con_limite(host, port, etiqueta, Duration::from_secs(5))
}

fn conectar_tcp_con_limite(
    host: &str,
    port: u16,
    etiqueta: &str,
    limite: Duration,
) -> Result<TcpStream, String> {
    conectar_tcp_resuelto(host, port, etiqueta, limite, true)
}

/// `filtrar_internas = false` solo lo usa el modo `pide red "vpn"` (destinos internos permitidos).
fn conectar_tcp_resuelto(
    host: &str,
    port: u16,
    etiqueta: &str,
    limite: Duration,
    filtrar_internas: bool,
) -> Result<TcpStream, String> {
    let addrs = if filtrar_internas {
        resolver_y_validar_direcciones(host, port, etiqueta)?
    } else {
        let host_limpio = host.trim().trim_start_matches('[').trim_end_matches(']');
        let r: Vec<std::net::SocketAddr> = (host_limpio, port)
            .to_socket_addrs()
            .map_err(|e| format!("error resolviendo '{}': {}", etiqueta, e))?
            .collect();
        if r.is_empty() {
            return Err(format!(
                "no se resolvió ninguna dirección para '{}'",
                etiqueta
            ));
        }
        r
    };

    let mut ultimo_err = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, limite) {
            Ok(s) => return Ok(s),
            Err(e) => ultimo_err = Some(e),
        }
    }
    Err(format!(
        "error al conectar '{}': {}",
        etiqueta,
        ultimo_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

pub(crate) fn conectar_tcp_validado(
    host: &str,
    port: u16,
    etiqueta: &str,
    permitidos: &[String],
    timeout_connect: Duration,
) -> Result<TcpStream, String> {
    validar_destino_red(host, port, permitidos)?;
    conectar_tcp_resuelto(
        host,
        port,
        etiqueta,
        timeout_connect,
        !es_modo_vpn(permitidos),
    )
}

pub(crate) fn conectar_flujo_validado(
    host: &str,
    port: u16,
    etiqueta: &str,
    es_tls: bool,
    permitidos: &[String],
    timeout_connect: Duration,
    timeout_tls: Duration,
) -> Result<Flujo, String> {
    let tcp = conectar_tcp_validado(host, port, etiqueta, permitidos, timeout_connect)?;
    if es_tls {
        envolver_tls_cliente_con_timeout(host, tcp, timeout_tls)
    } else {
        Ok(Flujo::Plano(tcp))
    }
}

fn envolver_tls_cliente_con_timeout(
    host: &str,
    stream: TcpStream,
    timeout: Duration,
) -> Result<Flujo, String> {
    let _ = stream.set_nodelay(true);
    let hs = timeout.min(Duration::from_secs(10));
    let _ = stream.set_read_timeout(Some(hs));
    let _ = stream.set_write_timeout(Some(hs));

    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| format!("nombre de servidor TLS inválido: '{}'", host))?;
    let conn = ClientConnection::new(crear_config_tls_cliente()?, server_name)
        .map_err(|e| format!("error creando sesión TLS cliente: {}", e))?;
    let mut tls = StreamOwned::new(conn, stream);
    while tls.conn.is_handshaking() {
        tls.conn
            .complete_io(&mut tls.sock)
            .map_err(|e| format!("error en handshake TLS con '{}': {}", host, e))?;
    }
    let _ = tls.sock.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = tls.sock.set_write_timeout(Some(Duration::from_secs(15)));
    Ok(Flujo::TlsCliente(Box::new(tls)))
}

fn escribir_todo_nb(flujo: &mut Flujo, mut datos: &[u8]) -> std::io::Result<()> {
    let inicio = Instant::now();
    while !datos.is_empty() {
        match flujo.write(datos) {
            Ok(0) => return Err(std::io::Error::new(ErrorKind::WriteZero, "socket cerrado")),
            Ok(n) => datos = &datos[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if inicio.elapsed() >= Duration::from_secs(30) {
                    return Err(std::io::Error::new(
                        ErrorKind::TimedOut,
                        "timeout de escritura",
                    ));
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
    loop {
        match flujo.flush() {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if inicio.elapsed() >= Duration::from_secs(30) {
                    return Err(std::io::Error::new(ErrorKind::TimedOut, "timeout de flush"));
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
}

fn leer_exacto_nb(flujo: &mut Flujo, mut buf: &mut [u8]) -> std::io::Result<()> {
    let inicio = Instant::now();
    while !buf.is_empty() {
        match flujo.read(buf) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "EOF inesperado",
                ))
            }
            Ok(n) => buf = &mut buf[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                if inicio.elapsed() >= Duration::from_secs(15) {
                    return Err(std::io::Error::new(
                        ErrorKind::TimedOut,
                        "timeout de lectura",
                    ));
                }
                thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn construir_frame(opcode: u8, payload: &[u8], enmascarar: bool) -> Vec<u8> {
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
    frame
}

fn enviar_frame_nb(
    flujo: &mut Flujo,
    opcode: u8,
    payload: &[u8],
    enmascarar: bool,
) -> Result<(), String> {
    let frame = construir_frame(opcode, payload, enmascarar);
    escribir_todo_nb(flujo, &frame)
        .map_err(|e| format!("error enviando frame WebSocket TLS: {}", e))
}

fn leer_frame_nb(flujo: &mut Flujo) -> Result<Option<(bool, u8, Vec<u8>)>, String> {
    let mut hdr = [0u8; 2];
    match flujo.read(&mut hdr[0..1]) {
        Ok(0) => return Err("conexión WebSocket cerrada".to_string()),
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => {
            return Ok(None);
        }
        Err(e) => return Err(format!("error leyendo frame WebSocket TLS: {}", e)),
    }
    leer_exacto_nb(flujo, &mut hdr[1..2])
        .map_err(|e| format!("error leyendo cabecera WebSocket TLS: {}", e))?;

    let fin = (hdr[0] & 0x80) != 0;
    let opcode = hdr[0] & 0x0F;
    let masked = (hdr[1] & 0x80) != 0;
    let len_tag = hdr[1] & 0x7F;

    let payload_len = match len_tag {
        0..=125 => len_tag as usize,
        126 => {
            let mut b = [0u8; 2];
            leer_exacto_nb(flujo, &mut b)
                .map_err(|e| format!("error leyendo longitud WebSocket TLS: {}", e))?;
            u16::from_be_bytes(b) as usize
        }
        127 => {
            let mut b = [0u8; 8];
            leer_exacto_nb(flujo, &mut b)
                .map_err(|e| format!("error leyendo longitud WebSocket TLS: {}", e))?;
            usize::try_from(u64::from_be_bytes(b)).map_err(|_| {
                "frame WebSocket excede el límite máximo permitido (16 MB)".to_string()
            })?
        }
        _ => unreachable!(),
    };

    if payload_len > MAX_FRAME_LEN {
        return Err("frame WebSocket excede el límite máximo permitido (16 MB)".to_string());
    }

    let mask = if masked {
        let mut m = [0u8; 4];
        leer_exacto_nb(flujo, &mut m)
            .map_err(|e| format!("error leyendo máscara WebSocket TLS: {}", e))?;
        Some(m)
    } else {
        None
    };

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        leer_exacto_nb(flujo, &mut payload)
            .map_err(|e| format!("error leyendo payload WebSocket TLS: {}", e))?;
    }

    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i & 3];
        }
    }

    Ok(Some((fin, opcode, payload)))
}

// ======================== SANDBOX DE RED ========================

pub(crate) fn parsear_url_ws(url: &str) -> Result<(bool, String, u16, String, String), String> {
    let u = url.trim();
    rechazar_url_con_control(u, "WebSocket")?;
    let (es_tls, puerto_defecto, resto) = if let Some(r) = u.strip_prefix("wss://") {
        (true, 443u16, r)
    } else if let Some(r) = u.strip_prefix("ws://") {
        (false, 80u16, r)
    } else {
        return Err(format!(
            "URL WebSocket inválida (debe iniciar con 'ws://' o 'wss://'): '{}'",
            url
        ));
    };
    let (autoridad, path) = match resto.find('/') {
        Some(idx) => (&resto[..idx], resto[idx..].to_string()),
        None => (resto, "/".to_string()),
    };
    if autoridad.is_empty() {
        return Err(format!("URL WebSocket sin host: '{}'", url));
    }
    if autoridad.chars().any(char::is_whitespace) {
        return Err("URL WebSocket inválida: el host contiene espacios".to_string());
    }
    let path = path.replace(' ', "%20");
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
            puerto_defecto
        };
        (h, p)
    } else if let Some((h, ps)) = autoridad.rsplit_once(':') {
        let p = ps
            .parse::<u16>()
            .map_err(|_| format!("puerto inválido en '{}'", url))?;
        (h.to_string(), p)
    } else {
        (autoridad.to_string(), puerto_defecto)
    };

    if host.is_empty() {
        return Err(format!("URL WebSocket sin host: '{}'", url));
    }
    Ok((es_tls, host, port, path, autoridad.to_string()))
}

pub(crate) fn parsear_host_puerto(dir: &str) -> Result<(String, u16), String> {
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

pub fn validar_destino_cadena(destino: &str, permitidos: &[String]) -> Result<(), String> {
    let (host, port) = parsear_host_puerto(destino)?;
    validar_destino_red(&host, port, permitidos)
}

fn es_host_interno_literal(host_norm: &str) -> bool {
    let sin_zona = host_norm.split('%').next().unwrap_or(host_norm);
    if sin_zona == "localhost" || sin_zona.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = sin_zona.parse::<std::net::IpAddr>() {
        return es_ip_interna_restringida(ip);
    }
    false
}

/// Destino reservado que activa el modo VPN/túnel: `pide red "vpn"`.
pub(crate) const DESTINO_VPN: &str = "vpn";

/// `true` si la lista de `pide red` contiene el token explícito `vpn`: acceso sin restricción
/// de destino (incluye loopback, redes privadas y metadatos cloud), pensado para túneles
/// WebSocket/TCP, proxies y VPN. Debe solicitarse a propósito; `pide red` solo NO lo concede.
pub(crate) fn es_modo_vpn(permitidos: &[String]) -> bool {
    permitidos
        .iter()
        .any(|p| p.trim().eq_ignore_ascii_case(DESTINO_VPN))
}

/// Validación para ESCUCHAR (bind). `pide red` sin lista solo permite loopback; exponer el
/// servicio a la red exige declarar la dirección (`pide red "0.0.0.0:8080"`) o el modo VPN.
pub(crate) fn validar_destino_escucha(
    host: &str,
    port: u16,
    permitidos: &[String],
) -> Result<(), String> {
    if permitidos.is_empty() {
        let h = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
        let sin_zona = h.split('%').next().unwrap_or(h.as_str());
        let es_loopback = sin_zona == "localhost"
            || sin_zona
                .parse::<std::net::IpAddr>()
                .map(|ip| ip.is_loopback())
                .unwrap_or(false);
        if es_loopback {
            return Ok(());
        }
        return Err(format!(
            "permiso denegado: 'pide red' sin lista solo permite escuchar en loopback; declara 'pide red \"{}:{}\"' o 'pide red \"vpn\"' para exponer '{}'",
            host, port, host
        ));
    }
    validar_destino_red(host, port, permitidos)
}

pub(crate) fn validar_destino_red(
    host: &str,
    port: u16,
    permitidos: &[String],
) -> Result<(), String> {
    if es_modo_vpn(permitidos) {
        return Ok(());
    }
    // `pide red` sin lista equivale a "*": internet pública, sin destinos internos.
    let comodin_implicito = [String::from("*")];
    let permitidos: &[String] = if permitidos.is_empty() {
        &comodin_implicito
    } else {
        permitidos
    };
    let host_norm = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    let mut comodin_coincidio = false;

    for regla in permitidos {
        let r = regla.trim();
        let sin_esq = r
            .strip_prefix("https://")
            .or_else(|| r.strip_prefix("http://"))
            .or_else(|| r.strip_prefix("ws://"))
            .or_else(|| r.strip_prefix("wss://"))
            .or_else(|| r.strip_prefix("mqtt://"))
            .or_else(|| r.strip_prefix("mqtts://"))
            .or_else(|| r.strip_prefix("tls://"))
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

        let puerto_ok = match r_port {
            None | Some("*") | Some("0") => true,
            Some(ps) => ps.parse::<u16>().ok() == Some(port),
        };
        if !puerto_ok {
            continue;
        }
        if r_host == host_norm || ips_equivalentes(&r_host, &host_norm) {
            return Ok(());
        }
        if r_host == "*" {
            comodin_coincidio = true;
        }
    }

    if comodin_coincidio {
        if es_host_interno_literal(&host_norm) {
            return Err(format!(
                "bloqueo anti-SSRF: el comodín '*' no autoriza destinos internos ('{}'); decláralo explícitamente en 'pide red' o usa 'pide red \"vpn\"' para modo túnel/VPN",
                host
            ));
        }
        return Ok(());
    }

    Err(format!(
        "permiso denegado: '{}:{}' no está autorizado por 'pide red' ({})",
        host,
        port,
        permitidos.join(", ")
    ))
}

fn ips_equivalentes(a: &str, b: &str) -> bool {
    let Ok(ip_a) = a.parse::<std::net::IpAddr>() else {
        return false;
    };
    let Ok(ip_b) = b.parse::<std::net::IpAddr>() else {
        return false;
    };
    let canon = |ip: std::net::IpAddr| match ip {
        std::net::IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(std::net::IpAddr::V4)
            .unwrap_or(std::net::IpAddr::V6(v6)),
        otro => otro,
    };
    canon(ip_a) == canon(ip_b)
}

// ======================== PROTOCOLO RFC 6455 ========================

pub(crate) fn leer_cabeceras_http<S: Read>(stream: &mut S) -> Result<String, String> {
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

fn enviar_frame<S: Write>(
    stream: &mut S,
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

pub(crate) fn leer_frame<S: Read>(stream: &mut S) -> Result<(bool, u8, Vec<u8>), String> {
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
            usize::try_from(u64::from_be_bytes(b)).map_err(|_| {
                "frame WebSocket excede el límite máximo permitido (16 MB)".to_string()
            })?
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

    let mut payload = leer_exacto_acotado_reader(stream, payload_len)?;

    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i & 3];
        }
    }

    Ok((fin, opcode, payload))
}

fn recibir_mensaje<S: Read + Write>(stream: &mut S, es_cliente: bool) -> Result<Vec<u8>, String> {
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

    for chunk in msg.as_chunks::<64>().0 {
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

    #[test]
    fn test_v31_anti_dns_rebinding_y_ssrf() {
        use std::net::IpAddr;
        let ip_meta: IpAddr = "169.254.169.254".parse().unwrap();
        let ip_local: IpAddr = "127.0.0.1".parse().unwrap();
        let ip_priv: IpAddr = "10.0.0.5".parse().unwrap();
        let ip_pub: IpAddr = "93.184.216.34".parse().unwrap();

        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_meta).is_err());
        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_local).is_err());
        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_priv).is_err());
        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_pub).is_ok());
        // IP literal y localhost autorizados explícitamente por pide red siguen permitidos
        assert!(validar_ip_resuelta_anti_rebinding("127.0.0.1", ip_local).is_ok());
        assert!(validar_ip_resuelta_anti_rebinding("localhost", ip_local).is_ok());
        let ip_v4_mapped_local: IpAddr = "::ffff:127.0.0.1".parse().unwrap();
        let ip_v4_mapped_meta: IpAddr = "::ffff:169.254.169.254".parse().unwrap();
        let ip_ula: IpAddr = "fc00::1".parse().unwrap();
        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_v4_mapped_local).is_err());
        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_v4_mapped_meta).is_err());
        assert!(validar_ip_resuelta_anti_rebinding("api.externa.com", ip_ula).is_err());
    }

    #[test]
    fn test_v32_ssrf_comodin_bloquea_destinos_internos() {
        let solo_comodin = vec!["*".to_string()];
        assert!(validar_destino_red("169.254.169.254", 80, &solo_comodin).is_err());
        assert!(validar_destino_red("127.0.0.1", 8080, &solo_comodin).is_err());
        assert!(validar_destino_red("localhost", 8080, &solo_comodin).is_err());
        assert!(validar_destino_red("::ffff:169.254.169.254", 80, &solo_comodin).is_err());
        assert!(validar_destino_red("10.0.0.5", 443, &solo_comodin).is_err());
        assert!(validar_destino_red("api.github.com", 443, &solo_comodin).is_ok());

        // Si se autoriza explícitamente además del comodín, el permiso explícito prevalece
        let explicito = vec!["*".to_string(), "127.0.0.1:8080".to_string()];
        assert!(validar_destino_red("127.0.0.1", 8080, &explicito).is_ok());
        assert!(validar_destino_red("169.254.169.254", 80, &explicito).is_err());
    }

    #[test]
    fn test_v471_ssrf_ipv6_mapeado_ula_link_local_y_rutas_salientes() {
        use std::io::{Read, Write};
        use std::net::{IpAddr, TcpListener};
        use std::thread;

        let ips_restringidas = [
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "64:ff9b::169.254.169.254",
            "fd00::1",
            "fe80::1",
            "fec0::1",
            "100.64.0.1",
        ];
        for s in ips_restringidas {
            let ip: IpAddr = s.parse().unwrap();
            assert!(
                es_ip_interna_restringida(ip),
                "{} debe clasificarse como IP interna restringida",
                s
            );
            assert!(
                validar_ip_resuelta_anti_rebinding("servicio.publico.example", ip).is_err(),
                "anti-DNS-rebinding debe rechazar {} para hostname público",
                s
            );
        }

        let comodin = vec!["*".to_string()];
        let mut gestor = GestorRed::default();
        for destino_tcp in [
            "[::ffff:127.0.0.1]:8080",
            "[::ffff:169.254.169.254]:80",
            "[::ffff:10.0.0.1]:443",
            "[fd00::1]:8080",
            "[fe80::1]:8080",
            "[fe80::1%eth0]:8080",
        ] {
            assert!(
                gestor.tcp_conectar(destino_tcp, &comodin).is_err(),
                "tcp_conectar debe bloquear {}",
                destino_tcp
            );
            assert!(
                gestor.tls_conectar(destino_tcp, &comodin).is_err(),
                "tls_conectar debe bloquear {}",
                destino_tcp
            );
            assert!(
                gestor
                    .conectar(&format!("ws://{}/ws", destino_tcp), &comodin)
                    .is_err(),
                "WebSocket ws:// debe bloquear {}",
                destino_tcp
            );
            assert!(
                gestor
                    .http_obtener(&format!("http://{}/", destino_tcp), &comodin)
                    .is_err(),
                "HTTP debe bloquear {}",
                destino_tcp
            );
        }

        // Verificar que una redirección HTTP 302 hacia IPv4-mapped metadata o IP privada se rechaza
        for loc in [
            "http://[::ffff:169.254.169.254]/latest/meta-data",
            "http://[fd00::1]/admin",
        ] {
            let srv = TcpListener::bind("127.0.0.1:0").unwrap();
            let puerto = srv.local_addr().unwrap().port();
            let loc_resp = loc.to_string();
            let h = thread::spawn(move || {
                let (mut sock, _) = srv.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    loc_resp
                );
                let _ = sock.write_all(resp.as_bytes());
            });
            let allow = vec![format!("127.0.0.1:{}", puerto)];
            let err = gestor
                .http_obtener(&format!("http://127.0.0.1:{}/inicio", puerto), &allow)
                .err()
                .expect("redirección hacia IP interna/metadata debe fallar");
            assert!(
                err.contains("permiso denegado")
                    || err.contains("prohibido")
                    || err.contains("bloqueo")
                    || err.contains("no está autorizado"),
                "error inesperado en redirección {}: {}",
                loc,
                err
            );
            h.join().unwrap();

            // También comprobar con comodín '*' + origen explícito autorizado
            let srv2 = TcpListener::bind("127.0.0.1:0").unwrap();
            let puerto2 = srv2.local_addr().unwrap().port();
            let loc_resp2 = loc.to_string();
            let h2 = thread::spawn(move || {
                let (mut sock, _) = srv2.accept().unwrap();
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    loc_resp2
                );
                let _ = sock.write_all(resp.as_bytes());
            });
            let allow_comodin = vec!["*".to_string(), format!("127.0.0.1:{}", puerto2)];
            let err2 = gestor
                .http_obtener(
                    &format!("http://127.0.0.1:{}/inicio", puerto2),
                    &allow_comodin,
                )
                .err()
                .expect("redirección hacia IP interna/metadata bajo comodín debe fallar");
            assert!(
                err2.contains("permiso denegado")
                    || err2.contains("prohibido")
                    || err2.contains("bloqueo")
                    || err2.contains("no está autorizado"),
                "error inesperado en redirección con comodín {}: {}",
                loc,
                err2
            );
            h2.join().unwrap();
        }
    }
}

#[cfg(test)]
mod tests_endurecimiento_v501 {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn ssrf_bloquea_loopback_ipv6_y_rangos_reservados() {
        // "::1" escapaba del filtro: to_ipv4() lo convertía en 0.0.0.1 antes de is_loopback().
        for s in [
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "::127.0.0.1",
            "::2",
            "0.1.2.3",
            "192.0.0.192",
            "240.0.0.1",
            "255.255.255.255",
            "2002:7f00:1::",
            "2002:a9fe:a9fe::",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "fe80::1",
            "fd00::1",
            "100.100.100.200",
            "169.254.169.254",
        ] {
            let ip: IpAddr = s.parse().unwrap();
            assert!(es_ip_interna_restringida(ip), "{} debe ser interna", s);
        }
        for s in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:4700:4700::1111",
            "2002:5db8:d822::1",
            "::ffff:93.184.216.34",
            "64:ff9b::5db8:d822",
            // Rango de proxies fake-IP (Clash, etc.): no se bloquea a propósito.
            "198.18.0.5",
        ] {
            let ip: IpAddr = s.parse().unwrap();
            assert!(!es_ip_interna_restringida(ip), "{} debe ser pública", s);
        }
    }

    #[test]
    fn ssrf_comodin_bloquea_loopback_ipv6_literal() {
        let comodin = vec!["*".to_string()];
        assert!(validar_destino_red("::1", 8080, &comodin).is_err());
        assert!(validar_destino_red("[::1]", 8080, &comodin).is_err());
        assert!(validar_destino_red("0.0.0.0", 8080, &comodin).is_err());
        // Permiso explícito sigue prevaleciendo sobre el comodín.
        let explicito = vec!["*".to_string(), "[::1]:8080".to_string()];
        assert!(validar_destino_red("::1", 8080, &explicito).is_ok());
        let mut gestor = GestorRed::default();
        assert!(gestor.tcp_conectar("[::1]:8080", &comodin).is_err());
        assert!(gestor.http_obtener("http://[::1]:8080/", &comodin).is_err());
    }

    #[test]
    fn urls_http_y_ws_rechazan_caracteres_de_control() {
        for url in [
            "http://ejemplo.com/a HTTP/1.1\r\nHost: evil\r\n\r\nGET /x",
            "http://ejemplo.com/a\nX-Inyectada: 1",
            "http://ejemplo.com/a\0b",
            "http://ejemplo.com\r\nX: 1/",
            "https://ejemplo.com/ruta?q=1\r\n",
        ] {
            // `trim()` quita saltos solo en los extremos; los internos deben rechazarse.
            let r = parsear_url_http(url);
            let interno = url.trim().chars().any(|c| c.is_control());
            assert_eq!(r.is_err(), interno, "http: {:?}", url);
        }
        assert!(parsear_url_http("http://ejemplo.com/a\r\nX: 1").is_err());
        assert!(parsear_url_http("http://ejemplo.com/a\x7fb").is_err());
        assert!(parsear_url_ws("ws://ejemplo.com/a\r\nX: 1").is_err());
        assert!(parsear_url_ws("wss://ejemplo.com\r\nX: 1/ws").is_err());
        // El mensaje no debe repetir la URL con los saltos de línea (inyección en logs).
        let e = parsear_url_http("http://ejemplo.com/a\r\nX: 1").unwrap_err();
        assert!(!e.contains('\r') && !e.contains('\n'));
    }

    #[test]
    fn urls_http_y_ws_codifican_espacios_en_el_path() {
        let (_, host, port, path, _) =
            parsear_url_http("http://ejemplo.com/historia de guate?q=a b").unwrap();
        assert_eq!((host.as_str(), port), ("ejemplo.com", 80));
        assert_eq!(path, "/historia%20de%20guate?q=a%20b");
        let (_, _, _, path_ws, _) = parsear_url_ws("ws://ejemplo.com/chat sala").unwrap();
        assert_eq!(path_ws, "/chat%20sala");
        assert!(parsear_url_http("http://ejem plo.com/").is_err());
        assert!(parsear_url_ws("ws://ejem plo.com/").is_err());
        // Una URL normal no cambia.
        let (_, _, _, p, hh) =
            parsear_url_http("https://es.wikipedia.org:443/w/api.php?a=1").unwrap();
        assert_eq!(p, "/w/api.php?a=1");
        assert_eq!(hh, "es.wikipedia.org");
    }
}

#[cfg(test)]
mod tests_red_segura_v502 {
    use super::*;
    use std::net::TcpListener;

    fn lista(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pide_red_sin_lista_es_internet_publica_y_bloquea_internas() {
        let vacia: Vec<String> = Vec::new();
        for (host, puerto) in [
            ("127.0.0.1", 80),
            ("localhost", 80),
            ("::1", 80),
            ("[::1]", 80),
            ("192.168.1.10", 22),
            ("10.0.0.5", 22),
            ("169.254.169.254", 80),
            ("100.100.100.200", 80),
            ("0.0.0.0", 80),
        ] {
            assert!(
                validar_destino_red(host, puerto, &vacia).is_err(),
                "{}:{} debe bloquearse con 'pide red' sin lista",
                host,
                puerto
            );
        }
        for host in ["93.184.216.34", "ejemplo.com", "es.wikipedia.org"] {
            assert!(validar_destino_red(host, 443, &vacia).is_ok(), "{}", host);
        }
    }

    #[test]
    fn modo_vpn_explicito_permite_destinos_internos() {
        assert!(!es_modo_vpn(&[]));
        assert!(!es_modo_vpn(&lista(&["*"])));
        assert!(!es_modo_vpn(&lista(&["vpn:443"])));
        for token in ["vpn", " VPN ", "Vpn"] {
            let permitidos = lista(&[token]);
            assert!(es_modo_vpn(&permitidos), "{:?}", token);
            for (host, puerto) in [
                ("127.0.0.1", 22),
                ("::1", 22),
                ("192.168.1.10", 8080),
                ("169.254.169.254", 80),
                ("ejemplo.com", 443),
            ] {
                assert!(
                    validar_destino_red(host, puerto, &permitidos).is_ok(),
                    "{}:{} con {:?}",
                    host,
                    puerto,
                    token
                );
            }
        }
    }

    #[test]
    fn listas_explicitas_no_cambian() {
        let l = lista(&["127.0.0.1:8080"]);
        assert!(validar_destino_red("127.0.0.1", 8080, &l).is_ok());
        assert!(validar_destino_red("127.0.0.1", 9090, &l).is_err());
        assert!(validar_destino_red("ejemplo.com", 443, &l).is_err());
        let comodin = lista(&["*"]);
        assert!(validar_destino_red("ejemplo.com", 443, &comodin).is_ok());
        assert!(validar_destino_red("127.0.0.1", 80, &comodin).is_err());
    }

    #[test]
    fn escuchar_sin_lista_solo_en_loopback() {
        let vacia: Vec<String> = Vec::new();
        for host in ["127.0.0.1", "localhost", "::1", "[::1]"] {
            assert!(
                validar_destino_escucha(host, 8080, &vacia).is_ok(),
                "{}",
                host
            );
        }
        for host in ["0.0.0.0", "::", "192.168.1.10", "ejemplo.com"] {
            let e = validar_destino_escucha(host, 8080, &vacia).unwrap_err();
            assert!(
                e.contains("loopback") && e.contains("vpn"),
                "{}: {}",
                host,
                e
            );
        }
        assert!(validar_destino_escucha("0.0.0.0", 8080, &lista(&["0.0.0.0:8080"])).is_ok());
        assert!(validar_destino_escucha("0.0.0.0", 9999, &lista(&["0.0.0.0:8080"])).is_err());
        assert!(validar_destino_escucha("0.0.0.0", 8080, &lista(&["vpn"])).is_ok());
    }

    #[test]
    fn conexion_real_a_loopback_requiere_vpn_o_destino_explicito() {
        let oyente = TcpListener::bind("127.0.0.1:0").expect("bind");
        let puerto = oyente.local_addr().unwrap().port();
        let destino = format!("127.0.0.1:{}", puerto);
        let mut gestor = GestorRed::default();

        let sin_lista: Vec<String> = Vec::new();
        let e = gestor.tcp_conectar(&destino, &sin_lista).unwrap_err();
        assert!(e.contains("anti-SSRF"), "{}", e);
        assert!(gestor.tcp_conectar(&destino, &lista(&["*"])).is_err());
        assert!(gestor.tcp_conectar(&destino, &lista(&["vpn"])).is_ok());
        assert!(gestor
            .tcp_conectar(&destino, &lista(&[destino.as_str()]))
            .is_ok());
    }
}
