#![allow(dead_code)]

use crate::luxnet::{
    responder_handshake, HandshakeCliente, IdentidadLux, SaludoInicio, SaludoRespuesta,
    SesionLuxNet, TAM_CLAVE_PUB, TAM_SALUDO_INICIO, TAM_SALUDO_RESPUESTA,
};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub const MAGIA_LXP: &[u8; 4] = b"LXP1";
const AAD_LXP: &[u8] = b"LXP/1";
pub const MAX_TRAMA_LXP: usize = 4 * 1024 * 1024 + 1024; // 4 MiB + cabecera/tag

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum VerboLxp {
    Obtener = 1,
    Enviar = 2,
    Suscribir = 3,
    Invocar = 4,
}

impl VerboLxp {
    pub fn desde_u8(v: u8) -> Result<Self, String> {
        match v {
            1 => Ok(Self::Obtener),
            2 => Ok(Self::Enviar),
            3 => Ok(Self::Suscribir),
            4 => Ok(Self::Invocar),
            _ => Err(format!("Verbo LXP/1 desconocido: {}", v)),
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Self::Obtener => "OBTENER",
            Self::Enviar => "ENVIAR",
            Self::Suscribir => "SUSCRIBIR",
            Self::Invocar => "INVOCAR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EstadoLxp {
    Ok = 20,
    Evento = 21,
    FinFlujo = 22,
    PeticionInvalida = 40,
    NoAutorizado = 41,
    NoEncontrado = 44,
    ErrorInterno = 50,
}

impl EstadoLxp {
    pub fn desde_u8(v: u8) -> Result<Self, String> {
        match v {
            20 => Ok(Self::Ok),
            21 => Ok(Self::Evento),
            22 => Ok(Self::FinFlujo),
            40 => Ok(Self::PeticionInvalida),
            41 => Ok(Self::NoAutorizado),
            44 => Ok(Self::NoEncontrado),
            50 => Ok(Self::ErrorInterno),
            _ => Err(format!("Código de estado LXP/1 desconocido: {}", v)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeticionLxp {
    pub id_flujo: u32,
    pub verbo: VerboLxp,
    pub ruta: String,
    pub tipo_contenido: String,
    pub cuerpo: Vec<u8>,
}

impl PeticionLxp {
    pub fn obtener(id_flujo: u32, ruta: impl Into<String>) -> Self {
        Self {
            id_flujo,
            verbo: VerboLxp::Obtener,
            ruta: ruta.into(),
            tipo_contenido: String::new(),
            cuerpo: Vec::new(),
        }
    }

    pub fn enviar(
        id_flujo: u32,
        ruta: impl Into<String>,
        tipo_contenido: impl Into<String>,
        cuerpo: Vec<u8>,
    ) -> Self {
        Self {
            id_flujo,
            verbo: VerboLxp::Enviar,
            ruta: ruta.into(),
            tipo_contenido: tipo_contenido.into(),
            cuerpo,
        }
    }

    pub fn suscribir(id_flujo: u32, ruta: impl Into<String>) -> Self {
        Self {
            id_flujo,
            verbo: VerboLxp::Suscribir,
            ruta: ruta.into(),
            tipo_contenido: String::new(),
            cuerpo: Vec::new(),
        }
    }

    pub fn invocar(
        id_flujo: u32,
        ruta: impl Into<String>,
        tipo_contenido: impl Into<String>,
        cuerpo: Vec<u8>,
    ) -> Self {
        Self {
            id_flujo,
            verbo: VerboLxp::Invocar,
            ruta: ruta.into(),
            tipo_contenido: tipo_contenido.into(),
            cuerpo,
        }
    }

    pub fn serializar(&self) -> Result<Vec<u8>, String> {
        let mut out =
            Vec::with_capacity(13 + self.ruta.len() + self.tipo_contenido.len() + self.cuerpo.len());
        out.extend_from_slice(&self.id_flujo.to_le_bytes());
        out.push(self.verbo as u8);
        escribir_str_u16(&mut out, &self.ruta)?;
        escribir_str_u16(&mut out, &self.tipo_contenido)?;
        escribir_bytes_u32(&mut out, &self.cuerpo)?;
        Ok(out)
    }

    pub fn deserializar(buf: &[u8]) -> Result<Self, String> {
        let mut pos = 0usize;
        let id_flujo = leer_u32(buf, &mut pos)?;
        let verbo = VerboLxp::desde_u8(leer_u8(buf, &mut pos)?)?;
        let ruta = leer_str_u16(buf, &mut pos)?;
        let tipo_contenido = leer_str_u16(buf, &mut pos)?;
        let cuerpo = leer_bytes_u32(buf, &mut pos)?;
        if pos != buf.len() {
            return Err("Bytes sobrantes al final de PeticionLxp".to_string());
        }
        Ok(Self {
            id_flujo,
            verbo,
            ruta,
            tipo_contenido,
            cuerpo,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespuestaLxp {
    pub id_flujo: u32,
    pub estado: EstadoLxp,
    pub tipo_contenido: String,
    pub cuerpo: Vec<u8>,
}

impl RespuestaLxp {
    pub fn ok(id_flujo: u32, tipo_contenido: impl Into<String>, cuerpo: Vec<u8>) -> Self {
        Self {
            id_flujo,
            estado: EstadoLxp::Ok,
            tipo_contenido: tipo_contenido.into(),
            cuerpo,
        }
    }

    pub fn evento(id_flujo: u32, tipo_contenido: impl Into<String>, cuerpo: Vec<u8>) -> Self {
        Self {
            id_flujo,
            estado: EstadoLxp::Evento,
            tipo_contenido: tipo_contenido.into(),
            cuerpo,
        }
    }

    pub fn fin_flujo(id_flujo: u32) -> Self {
        Self {
            id_flujo,
            estado: EstadoLxp::FinFlujo,
            tipo_contenido: String::new(),
            cuerpo: Vec::new(),
        }
    }

    pub fn error(id_flujo: u32, estado: EstadoLxp, mensaje: impl Into<String>) -> Self {
        Self {
            id_flujo,
            estado,
            tipo_contenido: "text/plain".to_string(),
            cuerpo: mensaje.into().into_bytes(),
        }
    }

    pub fn serializar(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(11 + self.tipo_contenido.len() + self.cuerpo.len());
        out.extend_from_slice(&self.id_flujo.to_le_bytes());
        out.push(self.estado as u8);
        escribir_str_u16(&mut out, &self.tipo_contenido)?;
        escribir_bytes_u32(&mut out, &self.cuerpo)?;
        Ok(out)
    }

    pub fn deserializar(buf: &[u8]) -> Result<Self, String> {
        let mut pos = 0usize;
        let id_flujo = leer_u32(buf, &mut pos)?;
        let estado = EstadoLxp::desde_u8(leer_u8(buf, &mut pos)?)?;
        let tipo_contenido = leer_str_u16(buf, &mut pos)?;
        let cuerpo = leer_bytes_u32(buf, &mut pos)?;
        if pos != buf.len() {
            return Err("Bytes sobrantes al final de RespuestaLxp".to_string());
        }
        Ok(Self {
            id_flujo,
            estado,
            tipo_contenido,
            cuerpo,
        })
    }
}

// ==================== TRANSPORTE CIFRADO LXP/1 SOBRE TCP ====================

pub struct CanalLxp {
    stream: TcpStream,
    sesion: SesionLuxNet,
}

impl CanalLxp {
    pub fn conectar(
        endpoint: &str,
        identidad_local: &IdentidadLux,
        servidor_esperado: Option<&[u8; TAM_CLAVE_PUB]>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let stream = if let Some(relay_addr) = endpoint.strip_prefix("relay://") {
            let destino = servidor_esperado.ok_or_else(|| {
                "Se requiere la clave pública del servidor para conectar por relay://".to_string()
            })?;
            crate::relay::conectar_por_relay(relay_addr, destino, timeout)?
        } else {
            let addr = endpoint
                .to_socket_addrs()
                .map_err(|e| format!("No se pudo resolver endpoint '{}': {}", endpoint, e))?
                .next()
                .ok_or_else(|| format!("Endpoint '{}' sin direcciones resolubles", endpoint))?;
            TcpStream::connect_timeout(&addr, timeout)
                .map_err(|e| format!("Error conectando a '{}': {}", endpoint, e))?
        };
        Self::conectar_sobre_stream(stream, identidad_local, servidor_esperado, timeout)
    }

    pub fn conectar_sobre_stream(
        mut stream: TcpStream,
        identidad_local: &IdentidadLux,
        servidor_esperado: Option<&[u8; TAM_CLAVE_PUB]>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let (hs, saludo_inicio) = HandshakeCliente::iniciar(identidad_local)?;
        let mut cabecera = Vec::with_capacity(MAGIA_LXP.len() + TAM_SALUDO_INICIO);
        cabecera.extend_from_slice(MAGIA_LXP);
        cabecera.extend_from_slice(&saludo_inicio.serializar());
        stream
            .write_all(&cabecera)
            .and_then(|_| stream.flush())
            .map_err(|e| format!("Error enviando saludo LXP/1: {}", e))?;

        let mut magia_rx = [0u8; 4];
        stream
            .read_exact(&mut magia_rx)
            .map_err(|e| format!("Error leyendo cabecera LXP/1 del servidor: {}", e))?;
        if &magia_rx != MAGIA_LXP {
            return Err("Protocolo remoto incompatible (cabecera distinta de LXP1)".to_string());
        }

        let mut resp_bytes = [0u8; TAM_SALUDO_RESPUESTA];
        stream
            .read_exact(&mut resp_bytes)
            .map_err(|e| format!("Error leyendo SaludoRespuesta LXP/1: {}", e))?;
        let saludo_resp = SaludoRespuesta::deserializar(&resp_bytes)?;
        let sesion = hs.completar(&saludo_resp, servidor_esperado)?;

        Ok(Self { stream, sesion })
    }

    pub fn aceptar(
        mut stream: TcpStream,
        identidad_servidor: &IdentidadLux,
        cliente_esperado: Option<&[u8; TAM_CLAVE_PUB]>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let mut magia_rx = [0u8; 4];
        stream
            .read_exact(&mut magia_rx)
            .map_err(|e| format!("Error leyendo cabecera LXP/1 entrante: {}", e))?;
        if &magia_rx != MAGIA_LXP {
            return Err("Cabecera de cliente incompatible con LXP1".to_string());
        }

        let mut inicio_bytes = [0u8; TAM_SALUDO_INICIO];
        stream
            .read_exact(&mut inicio_bytes)
            .map_err(|e| format!("Error leyendo SaludoInicio LXP/1: {}", e))?;
        let saludo_inicio = SaludoInicio::deserializar(&inicio_bytes)?;

        let (saludo_resp, sesion) =
            responder_handshake(identidad_servidor, &saludo_inicio, cliente_esperado)?;

        let mut salida = Vec::with_capacity(MAGIA_LXP.len() + TAM_SALUDO_RESPUESTA);
        salida.extend_from_slice(MAGIA_LXP);
        salida.extend_from_slice(&saludo_resp.serializar());
        stream
            .write_all(&salida)
            .and_then(|_| stream.flush())
            .map_err(|e| format!("Error enviando SaludoRespuesta LXP/1: {}", e))?;

        Ok(Self { stream, sesion })
    }

    pub fn par_remoto(&self) -> &[u8; TAM_CLAVE_PUB] {
        self.sesion.par_remoto()
    }

    pub fn par_remoto_id(&self) -> String {
        self.sesion.par_remoto_id()
    }

    fn enviar_trama_cifrada(&mut self, plano: &[u8]) -> Result<(), String> {
        let cifrado = self.sesion.cifrar(AAD_LXP, plano)?;
        if cifrado.len() > MAX_TRAMA_LXP {
            return Err(format!(
                "Trama LXP/1 excede límite ({} > {} bytes)",
                cifrado.len(),
                MAX_TRAMA_LXP
            ));
        }
        let len = u32::try_from(cifrado.len())
            .map_err(|_| "Longitud de trama LXP/1 fuera de rango".to_string())?
            .to_le_bytes();
        self.stream
            .write_all(&len)
            .and_then(|_| self.stream.write_all(&cifrado))
            .and_then(|_| self.stream.flush())
            .map_err(|e| format!("Error enviando trama cifrada LXP/1: {}", e))
    }

    fn recibir_trama_cifrada(&mut self) -> Result<Vec<u8>, String> {
        let mut len_buf = [0u8; 4];
        self.stream
            .read_exact(&mut len_buf)
            .map_err(|e| format!("Error leyendo tamaño de trama LXP/1: {}", e))?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_TRAMA_LXP {
            return Err(format!("Tamaño de trama LXP/1 inválido: {} bytes", len));
        }
        let mut buf = vec![0u8; len];
        self.stream
            .read_exact(&mut buf)
            .map_err(|e| format!("Error leyendo cuerpo de trama LXP/1: {}", e))?;
        self.sesion.descifrar(AAD_LXP, &buf)
    }

    pub fn enviar_peticion(&mut self, peticion: &PeticionLxp) -> Result<(), String> {
        let plano = peticion.serializar()?;
        self.enviar_trama_cifrada(&plano)
    }

    pub fn recibir_peticion(&mut self) -> Result<PeticionLxp, String> {
        let plano = self.recibir_trama_cifrada()?;
        PeticionLxp::deserializar(&plano)
    }

    pub fn enviar_respuesta(&mut self, respuesta: &RespuestaLxp) -> Result<(), String> {
        let plano = respuesta.serializar()?;
        self.enviar_trama_cifrada(&plano)
    }

    pub fn recibir_respuesta(&mut self) -> Result<RespuestaLxp, String> {
        let plano = self.recibir_trama_cifrada()?;
        RespuestaLxp::deserializar(&plano)
    }

    pub fn solicitar(&mut self, peticion: &PeticionLxp) -> Result<RespuestaLxp, String> {
        self.enviar_peticion(peticion)?;
        self.recibir_respuesta()
    }

    pub fn dividir(self) -> Result<(EmisorLxp, ReceptorLxp), String> {
        let stream_rx = self
            .stream
            .try_clone()
            .map_err(|e| format!("Error clonando socket LXP/1 para full-duplex: {}", e))?;
        let (tx_ses, rx_ses) = self.sesion.dividir();
        Ok((
            EmisorLxp {
                stream: self.stream,
                sesion: tx_ses,
            },
            ReceptorLxp {
                stream: stream_rx,
                sesion: rx_ses,
            },
        ))
    }
}

pub struct EmisorLxp {
    stream: TcpStream,
    sesion: crate::luxnet::EmisorSesionLuxNet,
}

impl EmisorLxp {
    fn enviar_trama_cifrada(&mut self, plano: &[u8]) -> Result<(), String> {
        let cifrado = self.sesion.cifrar(AAD_LXP, plano)?;
        if cifrado.len() > MAX_TRAMA_LXP {
            return Err(format!(
                "Trama LXP/1 excede límite ({} > {} bytes)",
                cifrado.len(),
                MAX_TRAMA_LXP
            ));
        }
        let len = u32::try_from(cifrado.len())
            .map_err(|_| "Longitud de trama LXP/1 fuera de rango".to_string())?
            .to_le_bytes();
        self.stream
            .write_all(&len)
            .and_then(|_| self.stream.write_all(&cifrado))
            .and_then(|_| self.stream.flush())
            .map_err(|e| format!("Error enviando trama cifrada LXP/1: {}", e))
    }

    pub fn enviar_peticion(&mut self, peticion: &PeticionLxp) -> Result<(), String> {
        let plano = peticion.serializar()?;
        self.enviar_trama_cifrada(&plano)
    }

    pub fn enviar_respuesta(&mut self, respuesta: &RespuestaLxp) -> Result<(), String> {
        let plano = respuesta.serializar()?;
        self.enviar_trama_cifrada(&plano)
    }

    pub fn cerrar(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

pub struct ReceptorLxp {
    stream: TcpStream,
    sesion: crate::luxnet::ReceptorSesionLuxNet,
}

impl ReceptorLxp {
    pub fn par_remoto_id(&self) -> String {
        self.sesion.par_remoto_id()
    }

    fn recibir_trama_timeout(&mut self, timeout_ms: u64) -> Result<Option<Vec<u8>>, String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let mut pfd = libc::pollfd {
                fd: self.stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let espera = i32::try_from(timeout_ms).unwrap_or(i32::MAX);
            loop {
                let rc = unsafe { libc::poll(&mut pfd, 1, espera) };
                if rc == 0 {
                    return Ok(None);
                }
                if rc < 0 {
                    let err = std::io::Error::last_os_error();
                    if err.kind() == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(format!("Error en poll() LXP/1: {}", err));
                }
                break;
            }
            let _ = self.stream.set_read_timeout(Some(Duration::from_secs(10)));
        }

        #[cfg(not(unix))]
        {
            let _ = self
                .stream
                .set_read_timeout(Some(Duration::from_millis(timeout_ms.max(1))));
        }

        let mut len_buf = [0u8; 4];
        match self.stream.read_exact(&mut len_buf) {
            Ok(()) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(None);
            }
            Err(e) => return Err(format!("Conexión LXP/1 cerrada o interrumpida: {}", e)),
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_TRAMA_LXP {
            return Err(format!("Tamaño de trama LXP/1 inválido: {} bytes", len));
        }

        #[cfg(not(unix))]
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(10)));

        let mut buf = vec![0u8; len];
        self.stream
            .read_exact(&mut buf)
            .map_err(|e| format!("Error leyendo cuerpo de trama LXP/1: {}", e))?;
        self.sesion.descifrar(AAD_LXP, &buf).map(Some)
    }

    pub fn recibir_peticion_timeout(
        &mut self,
        timeout_ms: u64,
    ) -> Result<Option<PeticionLxp>, String> {
        match self.recibir_trama_timeout(timeout_ms)? {
            Some(plano) => PeticionLxp::deserializar(&plano).map(Some),
            None => Ok(None),
        }
    }

    pub fn recibir_respuesta_timeout(
        &mut self,
        timeout_ms: u64,
    ) -> Result<Option<RespuestaLxp>, String> {
        match self.recibir_trama_timeout(timeout_ms)? {
            Some(plano) => RespuestaLxp::deserializar(&plano).map(Some),
            None => Ok(None),
        }
    }
}

// ==================== GESTOR LUXNET PARA EL RUNTIME WASM ====================

struct ColaAceptados {
    cola: std::sync::Mutex<std::collections::VecDeque<CanalLxp>>,
    condvar: std::sync::Condvar,
}

impl ColaAceptados {
    fn nueva() -> Self {
        Self {
            cola: std::sync::Mutex::new(std::collections::VecDeque::new()),
            condvar: std::sync::Condvar::new(),
        }
    }

    fn empujar(&self, canal: CanalLxp) {
        let mut q = self.cola.lock().unwrap();
        q.push_back(canal);
        self.condvar.notify_one();
    }

    fn despertar_todos(&self) {
        self.condvar.notify_all();
    }

    fn esperar(&self, detener: &AtomicBool, timeout_ms: u64) -> Option<CanalLxp> {
        let mut q = self.cola.lock().unwrap();
        if let Some(c) = q.pop_front() {
            return Some(c);
        }
        if timeout_ms == 0 || detener.load(Ordering::Relaxed) {
            return None;
        }
        let limite = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        while q.is_empty() && !detener.load(Ordering::Relaxed) {
            let ahora = std::time::Instant::now();
            if ahora >= limite {
                break;
            }
            let restante = limite.saturating_duration_since(ahora);
            let (guard, res) = self.condvar.wait_timeout(q, restante).unwrap();
            q = guard;
            if res.timed_out() {
                break;
            }
        }
        q.pop_front()
    }
}

struct EscuchaLuxNet {
    puerto_local: u16,
    detener: Arc<AtomicBool>,
    aceptados: Arc<ColaAceptados>,
}

impl Drop for EscuchaLuxNet {
    fn drop(&mut self) {
        self.detener.store(true, Ordering::Relaxed);
        self.aceptados.despertar_todos();
    }
}

struct ConexionLuxNet {
    emisor: Arc<std::sync::Mutex<EmisorLxp>>,
    receptor: Arc<std::sync::Mutex<ReceptorLxp>>,
    ultimo_cuerpo_rx: Arc<std::sync::Mutex<Vec<u8>>>,
}

fn ruta_lux_home_runtime() -> std::path::PathBuf {
    if let Some(custom) = std::env::var_os("LUX_HOME") {
        return std::path::PathBuf::from(custom);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(home).join(".lux");
    }
    std::path::PathBuf::from(".lux")
}

fn cargar_identidad_runtime() -> Result<IdentidadLux, String> {
    let ruta = ruta_lux_home_runtime().join("identidad.key");
    if ruta.exists() {
        if let Ok(id) = IdentidadLux::cargar_de_archivo(&ruta) {
            return Ok(id);
        }
    }
    IdentidadLux::generar()
}

fn resolver_destino_luxnet(destino: &str) -> Result<(String, Option<[u8; TAM_CLAVE_PUB]>), String> {
    let d = destino.trim();
    if d.is_empty() {
        return Err("Destino LuxNet vacío".to_string());
    }
    if let Some(idx) = d.find("/@") {
        if d.starts_with("relay://") {
            let ep = &d[..idx];
            let id_parte = &d[idx + 1..];
            let id_limpio = id_parte.split('/').next().unwrap_or(id_parte);
            let dir = crate::luxnet::DireccionLuxNet::parsear(&format!("lux://{}/", id_limpio))?;
            let res = dir.resolver(&crate::luxnet::LibretaLux::nueva())?;
            return Ok((ep.to_string(), Some(res.clave_publica)));
        }
    }
    if let Some(resto) = d.strip_prefix("lux://") {
        if let Some(sin_arroba) = resto.strip_prefix('@') {
            if let Some(idx) = sin_arroba.find('@') {
                let id_hex = &sin_arroba[..idx];
                let ep = sin_arroba[idx + 1..].trim_end_matches('/');
                let dir = crate::luxnet::DireccionLuxNet::parsear(&format!("lux://@{}/", id_hex))?;
                let res = dir.resolver(&crate::luxnet::LibretaLux::nueva())?;
                return Ok((ep.to_string(), Some(res.clave_publica)));
            }
        }
        let dir = crate::luxnet::DireccionLuxNet::parsear(d)?;
        let ruta_libreta = ruta_lux_home_runtime().join("libreta.luxdns");
        let libreta = if ruta_libreta.exists() {
            crate::luxnet::LibretaLux::cargar_de_archivo(&ruta_libreta)?
        } else {
            crate::luxnet::LibretaLux::nueva()
        };
        let res = dir.resolver(&libreta)?;
        let ep = res.endpoint.ok_or_else(|| {
            format!(
                "No se conoce el endpoint para '{}'. Usa 'lux://@id@host:puerto' o regístralo en 'lux libreta'",
                d
            )
        })?;
        return Ok((ep, Some(res.clave_publica)));
    }
    Ok((d.to_string(), None))
}

pub struct EventoEntradaSala {
    pub conn_id: i64,
    pub par: String,
    pub peticion: Option<PeticionLxp>,
    pub desconectado: bool,
    pub error: String,
}

struct ColaEntradaSala {
    cola: std::sync::Mutex<std::collections::VecDeque<EventoEntradaSala>>,
    condvar: std::sync::Condvar,
}

impl ColaEntradaSala {
    fn nueva() -> Self {
        Self {
            cola: std::sync::Mutex::new(std::collections::VecDeque::new()),
            condvar: std::sync::Condvar::new(),
        }
    }

    fn empujar(&self, ev: EventoEntradaSala) {
        let mut q = self.cola.lock().unwrap();
        q.push_back(ev);
        self.condvar.notify_one();
    }

    fn despertar_todos(&self) {
        self.condvar.notify_all();
    }

    fn esperar(&self, timeout_ms: u64) -> Option<EventoEntradaSala> {
        let mut q = self.cola.lock().unwrap();
        if let Some(ev) = q.pop_front() {
            return Some(ev);
        }
        if timeout_ms == 0 {
            return None;
        }
        let limite = std::time::Instant::now() + Duration::from_millis(timeout_ms);
        while q.is_empty() {
            let ahora = std::time::Instant::now();
            if ahora >= limite {
                break;
            }
            let restante = limite.saturating_duration_since(ahora);
            let (guard, res) = self.condvar.wait_timeout(q, restante).unwrap();
            q = guard;
            if res.timed_out() {
                break;
            }
        }
        q.pop_front()
    }
}

struct MensajeDifusion {
    tipo_contenido: Arc<str>,
    datos: Arc<Vec<u8>>,
}

struct SuscriptorSala {
    conn_id: i64,
    tx_salida: std::sync::mpsc::SyncSender<MensajeDifusion>,
    detener: Arc<AtomicBool>,
    vivo: Arc<AtomicBool>,
}

struct SalaLuxNet {
    suscriptores: std::sync::Mutex<Vec<SuscriptorSala>>,
    entrada: Arc<ColaEntradaSala>,
}

impl SalaLuxNet {
    fn nueva() -> Self {
        Self {
            suscriptores: std::sync::Mutex::new(Vec::new()),
            entrada: Arc::new(ColaEntradaSala::nueva()),
        }
    }

    fn expulsar(&self, conn_id: i64) -> bool {
        let mut lista = self.suscriptores.lock().unwrap();
        let antes = lista.len();
        lista.retain(|s| {
            if s.conn_id == conn_id {
                s.detener.store(true, Ordering::Relaxed);
                s.vivo.store(false, Ordering::Relaxed);
                false
            } else {
                true
            }
        });
        lista.len() < antes
    }
}

impl Drop for SalaLuxNet {
    fn drop(&mut self) {
        if let Ok(mut lista) = self.suscriptores.lock() {
            for s in lista.iter() {
                s.detener.store(true, Ordering::Relaxed);
                s.vivo.store(false, Ordering::Relaxed);
            }
            lista.clear();
        }
        self.entrada.despertar_todos();
    }
}

pub struct GestorLuxNet {
    identidad: Arc<IdentidadLux>,
    siguiente_id: std::sync::atomic::AtomicI64,
    escuchas: std::sync::Mutex<std::collections::HashMap<i64, Arc<EscuchaLuxNet>>>,
    conexiones: std::sync::Mutex<std::collections::HashMap<i64, Arc<ConexionLuxNet>>>,
    salas: std::sync::Mutex<std::collections::HashMap<String, Arc<SalaLuxNet>>>,
}

impl GestorLuxNet {
    pub fn por_defecto() -> Arc<Self> {
        let identidad = cargar_identidad_runtime()
            .or_else(|_| IdentidadLux::generar())
            .expect("No se pudo inicializar identidad Ed25519 en tiempo de ejecución");
        Arc::new(Self {
            identidad: Arc::new(identidad),
            siguiente_id: std::sync::atomic::AtomicI64::new(1),
            escuchas: std::sync::Mutex::new(std::collections::HashMap::new()),
            conexiones: std::sync::Mutex::new(std::collections::HashMap::new()),
            salas: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    pub fn mi_id(&self) -> String {
        self.identidad.id()
    }

    fn asignar_id(&self) -> i64 {
        self.siguiente_id
            .fetch_add(1, Ordering::Relaxed)
    }

    pub fn escuchar(&self, direccion: &str) -> Result<i64, String> {
        let d = direccion.trim();
        let detener = Arc::new(AtomicBool::new(false));
        let aceptados = Arc::new(ColaAceptados::nueva());

        let puerto_local = if let Some(relay_addr) = d.strip_prefix("relay://") {
            // Verificar conectividad inmediata abriendo la primera ranura y mantener 3 ranuras paralelas
            let mut primera_opt = Some(crate::relay::abrir_ranura_servidor(
                relay_addr,
                &self.identidad,
                Duration::from_secs(5),
            )?);
            for slot_idx in 0..3usize {
                let relay_str = relay_addr.to_string();
                let id_srv = Arc::clone(&self.identidad);
                let det = Arc::clone(&detener);
                let cola = Arc::clone(&aceptados);
                let mut ranura_actual = if slot_idx == 0 { primera_opt.take() } else { None };
                thread::Builder::new()
                    .name(format!("luxnet-rt-relay-{}", slot_idx))
                    .spawn(move || {
                    while !det.load(Ordering::Relaxed) {
                        let mut stream = match ranura_actual.take() {
                            Some(s) => s,
                            None => match crate::relay::abrir_ranura_servidor(
                                &relay_str,
                                &id_srv,
                                Duration::from_secs(5),
                            ) {
                                Ok(s) => s,
                                Err(_) => {
                                    thread::sleep(Duration::from_millis(100));
                                    continue;
                                }
                            },
                        };
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                        let mut listo = false;
                        let mut aviso = [0u8; 1];
                        while !det.load(Ordering::Relaxed) {
                            match stream.read_exact(&mut aviso) {
                                Ok(()) if aviso[0] == crate::relay::ESTADO_EMPAREJADO => {
                                    listo = true;
                                    break;
                                }
                                Ok(()) => break,
                                Err(e)
                                    if matches!(
                                        e.kind(),
                                        std::io::ErrorKind::WouldBlock
                                            | std::io::ErrorKind::TimedOut
                                    ) =>
                                {
                                    continue;
                                }
                                Err(_) => break,
                            }
                        }
                        if listo && !det.load(Ordering::Relaxed) {
                            let id_c = Arc::clone(&id_srv);
                            let cola_c = Arc::clone(&cola);
                            let _ = thread::spawn(move || {
                                if let Ok(canal) = CanalLxp::aceptar(
                                    stream,
                                    &id_c,
                                    None,
                                    Duration::from_secs(10),
                                ) {
                                    cola_c.empujar(canal);
                                }
                            });
                        }
                    }
                    })
                    .map_err(|e| format!("Error iniciando hilo relay LuxNet: {}", e))?;
            }
            0
        } else {
            let listener = TcpListener::bind(d)
                .map_err(|e| format!("No se pudo escuchar LuxNet en '{}': {}", d, e))?;
            let puerto = listener
                .local_addr()
                .map_err(|e| format!("Error obteniendo puerto local LuxNet: {}", e))?
                .port();
            listener
                .set_nonblocking(true)
                .map_err(|e| format!("Error configurando listener LuxNet no bloqueante: {}", e))?;
            let id_srv = Arc::clone(&self.identidad);
            let det = Arc::clone(&detener);
            let cola = Arc::clone(&aceptados);
            thread::Builder::new()
                .name("luxnet-rt-tcp".to_string())
                .spawn(move || {
                    while !det.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let _ = stream.set_nonblocking(false);
                                let id_c = Arc::clone(&id_srv);
                                let cola_c = Arc::clone(&cola);
                                let _ = thread::spawn(move || {
                                    if let Ok(canal) = CanalLxp::aceptar(
                                        stream,
                                        &id_c,
                                        None,
                                        Duration::from_secs(10),
                                    ) {
                                        cola_c.empujar(canal);
                                    }
                                });
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(5));
                            }
                            Err(_) => break,
                        }
                    }
                })
                .map_err(|e| format!("Error iniciando hilo TCP LuxNet: {}", e))?;
            puerto
        };

        let id = self.asignar_id();
        self.escuchas.lock().unwrap().insert(
            id,
            Arc::new(EscuchaLuxNet {
                puerto_local,
                detener,
                aceptados,
            }),
        );
        Ok(id)
    }

    pub fn puerto(&self, srv_id: i64) -> Result<u16, String> {
        let esc = self
            .escuchas
            .lock()
            .unwrap()
            .get(&srv_id)
            .cloned()
            .ok_or_else(|| format!("Servidor LuxNet #{} no encontrado", srv_id))?;
        Ok(esc.puerto_local)
    }

    fn registrar_canal(&self, canal: CanalLxp) -> Result<i64, String> {
        let (emisor, receptor) = canal.dividir()?;
        let id = self.asignar_id();
        self.conexiones.lock().unwrap().insert(
            id,
            Arc::new(ConexionLuxNet {
                emisor: Arc::new(std::sync::Mutex::new(emisor)),
                receptor: Arc::new(std::sync::Mutex::new(receptor)),
                ultimo_cuerpo_rx: Arc::new(std::sync::Mutex::new(Vec::new())),
            }),
        );
        Ok(id)
    }

    pub fn aceptar(&self, srv_id: i64, timeout_ms: u64) -> Result<i64, String> {
        let esc = self
            .escuchas
            .lock()
            .unwrap()
            .get(&srv_id)
            .cloned()
            .ok_or_else(|| format!("Servidor LuxNet #{} no encontrado", srv_id))?;
        match esc.aceptados.esperar(&esc.detener, timeout_ms) {
            Some(canal) => self.registrar_canal(canal),
            None => Ok(0),
        }
    }

    pub fn conectar(&self, destino: &str, timeout_ms: u64) -> Result<i64, String> {
        let (endpoint, pub_esperada) = resolver_destino_luxnet(destino)?;
        let canal = CanalLxp::conectar(
            &endpoint,
            &self.identidad,
            pub_esperada.as_ref(),
            Duration::from_millis(timeout_ms.max(500)),
        )?;
        self.registrar_canal(canal)
    }

    fn obtener_conexion(&self, conn_id: i64) -> Result<Arc<ConexionLuxNet>, String> {
        self.conexiones
            .lock()
            .unwrap()
            .get(&conn_id)
            .cloned()
            .ok_or_else(|| format!("Conexión LuxNet #{} no encontrada", conn_id))
    }

    pub fn enviar_peticion(
        &self,
        conn_id: i64,
        verbo_str: &str,
        id_flujo: u32,
        ruta: &str,
        tipo_contenido: &str,
        datos: Vec<u8>,
    ) -> Result<(), String> {
        let verbo = match verbo_str.trim().to_ascii_uppercase().as_str() {
            "OBTENER" | "GET" => VerboLxp::Obtener,
            "ENVIAR" | "SEND" => VerboLxp::Enviar,
            "SUSCRIBIR" | "SUB" => VerboLxp::Suscribir,
            "INVOCAR" | "RPC" => VerboLxp::Invocar,
            otro => {
                return Err(format!(
                    "Verbo LXP/1 inválido '{}'. Usa OBTENER, ENVIAR, SUSCRIBIR o INVOCAR",
                    otro
                ))
            }
        };
        let pet = PeticionLxp {
            verbo,
            id_flujo,
            ruta: ruta.to_string(),
            tipo_contenido: tipo_contenido.to_string(),
            cuerpo: datos,
        };
        let conn = self.obtener_conexion(conn_id)?;
        let mut emisor = conn.emisor.lock().unwrap();
        emisor.enviar_peticion(&pet)
    }

    pub fn recibir_peticion(
        &self,
        conn_id: i64,
        timeout_ms: u64,
    ) -> Result<Option<(String, PeticionLxp)>, String> {
        let conn = self.obtener_conexion(conn_id)?;
        let mut receptor = conn.receptor.lock().unwrap();
        let par = receptor.par_remoto_id();
        match receptor.recibir_peticion_timeout(timeout_ms)? {
            Some(pet) => {
                *conn.ultimo_cuerpo_rx.lock().unwrap() = pet.cuerpo.clone();
                Ok(Some((par, pet)))
            }
            None => Ok(None),
        }
    }

    pub fn responder(
        &self,
        conn_id: i64,
        id_flujo: u32,
        codigo: u8,
        tipo_contenido: &str,
        datos: Vec<u8>,
    ) -> Result<(), String> {
        let estado = EstadoLxp::desde_u8(codigo)?;
        let resp = RespuestaLxp {
            estado,
            id_flujo,
            tipo_contenido: tipo_contenido.to_string(),
            cuerpo: datos,
        };
        let conn = self.obtener_conexion(conn_id)?;
        let mut emisor = conn.emisor.lock().unwrap();
        emisor.enviar_respuesta(&resp)
    }

    pub fn recibir_respuesta(
        &self,
        conn_id: i64,
        timeout_ms: u64,
    ) -> Result<Option<(String, RespuestaLxp)>, String> {
        let conn = self.obtener_conexion(conn_id)?;
        let mut receptor = conn.receptor.lock().unwrap();
        let par = receptor.par_remoto_id();
        match receptor.recibir_respuesta_timeout(timeout_ms)? {
            Some(resp) => {
                *conn.ultimo_cuerpo_rx.lock().unwrap() = resp.cuerpo.clone();
                Ok(Some((par, resp)))
            }
            None => Ok(None),
        }
    }

    pub fn ultimo_cuerpo_bytes(&self, conn_id: i64) -> Result<Vec<u8>, String> {
        let conn = self.obtener_conexion(conn_id)?;
        let bytes = conn.ultimo_cuerpo_rx.lock().unwrap().clone();
        Ok(bytes)
    }

    fn obtener_o_crear_sala(&self, nombre: &str) -> Arc<SalaLuxNet> {
        let clave = nombre.trim().to_string();
        let mut mapa = self.salas.lock().unwrap();
        mapa.entry(clave)
            .or_insert_with(|| Arc::new(SalaLuxNet::nueva()))
            .clone()
    }

    pub fn sala_unir(&self, nombre_sala: &str, conn_id: i64, id_flujo: u32) -> Result<bool, String> {
        let conn = self.obtener_conexion(conn_id)?;
        let sala = self.obtener_o_crear_sala(nombre_sala);
        {
            let mut lista = sala.suscriptores.lock().unwrap();
            lista.retain(|s| s.vivo.load(Ordering::Relaxed));
            if lista.iter().any(|s| s.conn_id == conn_id) {
                return Ok(false);
            }
        }

        let detener = Arc::new(AtomicBool::new(false));
        let vivo = Arc::new(AtomicBool::new(true));
        let (tx_salida, rx_salida) = std::sync::mpsc::sync_channel::<MensajeDifusion>(128);

        let emisor_tx = Arc::clone(&conn.emisor);
        let det_tx = Arc::clone(&detener);
        let vivo_tx = Arc::clone(&vivo);
        thread::Builder::new()
            .name(format!("luxnet-sala-tx-{}", conn_id))
            .spawn(move || {
                while !det_tx.load(Ordering::Relaxed) {
                    match rx_salida.recv_timeout(Duration::from_millis(50)) {
                        Ok(msg) => {
                            let resp = RespuestaLxp {
                                estado: EstadoLxp::Evento,
                                id_flujo,
                                tipo_contenido: msg.tipo_contenido.to_string(),
                                cuerpo: (*msg.datos).clone(),
                            };
                            let fallo = match emisor_tx.lock() {
                                Ok(mut em) => em.enviar_respuesta(&resp).is_err(),
                                Err(_) => true,
                            };
                            if fallo {
                                vivo_tx.store(false, Ordering::Relaxed);
                                break;
                            }
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                vivo_tx.store(false, Ordering::Relaxed);
            })
            .map_err(|e| format!("Error iniciando hilo emisor de sala LuxNet: {}", e))?;

        let receptor_rx = Arc::clone(&conn.receptor);
        let ultimo_rx = Arc::clone(&conn.ultimo_cuerpo_rx);
        let cola_rx = Arc::clone(&sala.entrada);
        let det_rx = Arc::clone(&detener);
        let vivo_rx = Arc::clone(&vivo);
        thread::Builder::new()
            .name(format!("luxnet-sala-rx-{}", conn_id))
            .spawn(move || {
                while !det_rx.load(Ordering::Relaxed) && vivo_rx.load(Ordering::Relaxed) {
                    let res = match receptor_rx.lock() {
                        Ok(mut rec) => {
                            let par = rec.par_remoto_id();
                            rec.recibir_peticion_timeout(50).map(|opt| (par, opt))
                        }
                        Err(_) => Err("Receptor LXP/1 bloqueado".to_string()),
                    };
                    match res {
                        Ok((par, Some(pet))) => {
                            if let Ok(mut buf) = ultimo_rx.lock() {
                                *buf = pet.cuerpo.clone();
                            }
                            cola_rx.empujar(EventoEntradaSala {
                                conn_id,
                                par,
                                peticion: Some(pet),
                                desconectado: false,
                                error: String::new(),
                            });
                        }
                        Ok((_, None)) => continue,
                        Err(e) => {
                            vivo_rx.store(false, Ordering::Relaxed);
                            if !det_rx.load(Ordering::Relaxed) {
                                cola_rx.empujar(EventoEntradaSala {
                                    conn_id,
                                    par: String::new(),
                                    peticion: None,
                                    desconectado: true,
                                    error: e,
                                });
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("Error iniciando hilo receptor de sala LuxNet: {}", e))?;

        sala.suscriptores.lock().unwrap().push(SuscriptorSala {
            conn_id,
            tx_salida,
            detener,
            vivo,
        });
        Ok(true)
    }

    pub fn sala_salir(&self, nombre_sala: &str, conn_id: i64) -> bool {
        let sala = self.salas.lock().unwrap().get(nombre_sala.trim()).cloned();
        match sala {
            Some(s) => s.expulsar(conn_id),
            None => false,
        }
    }

    pub fn sala_difundir(&self, nombre_sala: &str, tipo_contenido: &str, datos: Vec<u8>) -> usize {
        let sala = match self.salas.lock().unwrap().get(nombre_sala.trim()).cloned() {
            Some(s) => s,
            None => return 0,
        };
        let tipo_arc: Arc<str> = Arc::from(tipo_contenido);
        let datos_arc = Arc::new(datos);
        let mut enviados = 0usize;
        let mut lista = sala.suscriptores.lock().unwrap();
        lista.retain(|s| {
            if !s.vivo.load(Ordering::Relaxed) {
                return false;
            }
            let msg = MensajeDifusion {
                tipo_contenido: Arc::clone(&tipo_arc),
                datos: Arc::clone(&datos_arc),
            };
            match s.tx_salida.try_send(msg) {
                Ok(()) => {
                    enviados += 1;
                    true
                }
                Err(_) => {
                    s.detener.store(true, Ordering::Relaxed);
                    s.vivo.store(false, Ordering::Relaxed);
                    false
                }
            }
        });
        enviados
    }

    pub fn sala_recibir(&self, nombre_sala: &str, timeout_ms: u64) -> Option<EventoEntradaSala> {
        let sala = self.obtener_o_crear_sala(nombre_sala);
        let ev = sala.entrada.esperar(timeout_ms)?;
        if ev.desconectado {
            sala.expulsar(ev.conn_id);
        }
        Some(ev)
    }

    pub fn sala_contar(&self, nombre_sala: &str) -> usize {
        let sala = match self.salas.lock().unwrap().get(nombre_sala.trim()).cloned() {
            Some(s) => s,
            None => return 0,
        };
        let mut lista = sala.suscriptores.lock().unwrap();
        lista.retain(|s| s.vivo.load(Ordering::Relaxed));
        lista.len()
    }

    pub fn cerrar(&self, handle_id: i64) -> bool {
        if let Some(esc) = self.escuchas.lock().unwrap().remove(&handle_id) {
            esc.detener.store(true, Ordering::Relaxed);
            esc.aceptados.despertar_todos();
            return true;
        }
        let salas_activas: Vec<Arc<SalaLuxNet>> =
            self.salas.lock().unwrap().values().cloned().collect();
        for s in salas_activas {
            s.expulsar(handle_id);
        }
        if let Some(conn) = self.conexiones.lock().unwrap().remove(&handle_id) {
            if let Ok(em) = conn.emisor.lock() {
                em.cerrar();
            }
            return true;
        }
        false
    }
}

// ==================== SERVIDOR CONCURRENTE LXP/1 ====================

pub type ManejadorLxp = Arc<dyn Fn(&str, PeticionLxp) -> Vec<RespuestaLxp> + Send + Sync>;

pub struct ServidorLxp {
    direccion_local: SocketAddr,
    detener: Arc<AtomicBool>,
}

impl ServidorLxp {
    pub fn iniciar(
        bind_addr: &str,
        identidad: Arc<IdentidadLux>,
        manejador: ManejadorLxp,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind(bind_addr)
            .map_err(|e| format!("No se pudo iniciar servidor LXP/1 en '{}': {}", bind_addr, e))?;
        let direccion_local = listener
            .local_addr()
            .map_err(|e| format!("Error obteniendo dirección local LXP/1: {}", e))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("Error configurando listener LXP/1 no bloqueante: {}", e))?;

        let detener = Arc::new(AtomicBool::new(false));
        let detener_hilo = Arc::clone(&detener);

        thread::Builder::new()
            .name("luxnet-lxp-srv".to_string())
            .spawn(move || {
                while !detener_hilo.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let id_srv = Arc::clone(&identidad);
                            let handler = Arc::clone(&manejador);
                            let _ = thread::spawn(move || {
                                if let Ok(mut canal) = CanalLxp::aceptar(
                                    stream,
                                    &id_srv,
                                    None,
                                    Duration::from_secs(10),
                                ) {
                                    let par_id = canal.par_remoto_id();
                                    while let Ok(pet) = canal.recibir_peticion() {
                                        let respuestas = handler(&par_id, pet);
                                        for resp in respuestas {
                                            if canal.enviar_respuesta(&resp).is_err() {
                                                return;
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })
            .map_err(|e| format!("Error lanzando hilo del servidor LXP/1: {}", e))?;

        Ok(Self {
            direccion_local,
            detener,
        })
    }

    pub fn direccion_local(&self) -> SocketAddr {
        self.direccion_local
    }

    pub fn detener(&self) {
        self.detener.store(true, Ordering::Relaxed);
    }
}

impl Drop for ServidorLxp {
    fn drop(&mut self) {
        self.detener();
    }
}

// ==================== HELPERS DE SERIALIZACIÓN BINARIA ====================

fn escribir_str_u16(out: &mut Vec<u8>, s: &str) -> Result<(), String> {
    let len = u16::try_from(s.len())
        .map_err(|_| format!("Cadena demasiado larga para LXP/1 ({} bytes)", s.len()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn escribir_bytes_u32(out: &mut Vec<u8>, b: &[u8]) -> Result<(), String> {
    let len = u32::try_from(b.len())
        .map_err(|_| format!("Cuerpo demasiado grande para LXP/1 ({} bytes)", b.len()))?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

fn leer_u8(buf: &[u8], pos: &mut usize) -> Result<u8, String> {
    let v = *buf
        .get(*pos)
        .ok_or_else(|| "Trama LXP/1 truncada (u8)".to_string())?;
    *pos += 1;
    Ok(v)
}

fn leer_u16(buf: &[u8], pos: &mut usize) -> Result<u16, String> {
    let fin = pos
        .checked_add(2)
        .ok_or_else(|| "Desbordamiento de índice LXP/1".to_string())?;
    if fin > buf.len() {
        return Err("Trama LXP/1 truncada (u16)".to_string());
    }
    let mut arr = [0u8; 2];
    arr.copy_from_slice(&buf[*pos..fin]);
    *pos = fin;
    Ok(u16::from_le_bytes(arr))
}

fn leer_u32(buf: &[u8], pos: &mut usize) -> Result<u32, String> {
    let fin = pos
        .checked_add(4)
        .ok_or_else(|| "Desbordamiento de índice LXP/1".to_string())?;
    if fin > buf.len() {
        return Err("Trama LXP/1 truncada (u32)".to_string());
    }
    let mut arr = [0u8; 4];
    arr.copy_from_slice(&buf[*pos..fin]);
    *pos = fin;
    Ok(u32::from_le_bytes(arr))
}

fn leer_str_u16(buf: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = leer_u16(buf, pos)? as usize;
    let fin = pos
        .checked_add(len)
        .ok_or_else(|| "Desbordamiento de longitud UTF-8 en LXP/1".to_string())?;
    if fin > buf.len() {
        return Err("Trama LXP/1 truncada (cadena)".to_string());
    }
    let s = String::from_utf8(buf[*pos..fin].to_vec())
        .map_err(|_| "Cadena UTF-8 inválida en trama LXP/1".to_string())?;
    *pos = fin;
    Ok(s)
}

fn leer_bytes_u32(buf: &[u8], pos: &mut usize) -> Result<Vec<u8>, String> {
    let len = leer_u32(buf, pos)? as usize;
    let fin = pos
        .checked_add(len)
        .ok_or_else(|| "Desbordamiento de cuerpo binario en LXP/1".to_string())?;
    if fin > buf.len() {
        return Err("Trama LXP/1 truncada (cuerpo)".to_string());
    }
    let out = buf[*pos..fin].to_vec();
    *pos = fin;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::luxnet::{DireccionLuxNet, LibretaLux};

    #[test]
    fn test_v36_lxp_serializacion_peticion_y_respuesta() {
        let pet = PeticionLxp::invocar(
            7,
            "/proc/calc",
            "application/json",
            br#"{"op":"sumar","a":2,"b":3}"#.to_vec(),
        );
        let raw = pet.serializar().unwrap();
        let dec = PeticionLxp::deserializar(&raw).unwrap();
        assert_eq!(pet, dec);
        assert_eq!(dec.verbo.nombre(), "INVOCAR");

        let resp = RespuestaLxp::ok(7, "application/json", br#"{"res":5}"#.to_vec());
        let raw_r = resp.serializar().unwrap();
        let dec_r = RespuestaLxp::deserializar(&raw_r).unwrap();
        assert_eq!(resp, dec_r);

        // Rechazo de trama truncada y verbo desconocido
        assert!(PeticionLxp::deserializar(&raw[..5]).is_err());
        let mut malo = raw.clone();
        malo[4] = 99;
        assert!(PeticionLxp::deserializar(&malo).is_err());
    }

    #[test]
    fn test_v36_lxp_tcp_obtener_enviar_invocar_y_pinning() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let otra_id = IdentidadLux::generar().unwrap();

        let manejador: ManejadorLxp = Arc::new(|par_id, pet| match (pet.verbo, pet.ruta.as_str()) {
            (VerboLxp::Obtener, "/inicio") => vec![RespuestaLxp::ok(
                pet.id_flujo,
                "text/lux",
                format!("# Hola {}\nBienvenido a LXP/1", par_id).into_bytes(),
            )],
            (VerboLxp::Enviar, "/notas") => vec![RespuestaLxp::ok(
                pet.id_flujo,
                "text/plain",
                format!("recibido:{} bytes", pet.cuerpo.len()).into_bytes(),
            )],
            (VerboLxp::Invocar, "/eco") => vec![RespuestaLxp::ok(
                pet.id_flujo,
                pet.tipo_contenido,
                pet.cuerpo,
            )],
            _ => vec![RespuestaLxp::error(
                pet.id_flujo,
                EstadoLxp::NoEncontrado,
                "Ruta no encontrada",
            )],
        });

        let srv = ServidorLxp::iniciar("127.0.0.1:0", Arc::clone(&srv_id), manejador).unwrap();
        let ep = srv.direccion_local().to_string();

        // Conexión persistente con pinning exacto del servidor
        let mut canal = CanalLxp::conectar(
            &ep,
            &cli_id,
            Some(srv_id.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(canal.par_remoto_id(), srv_id.id());

        let r1 = canal.solicitar(&PeticionLxp::obtener(1, "/inicio")).unwrap();
        assert_eq!(r1.estado, EstadoLxp::Ok);
        assert!(String::from_utf8(r1.cuerpo).unwrap().contains(&cli_id.id()));

        let r2 = canal
            .solicitar(&PeticionLxp::enviar(
                2,
                "/notas",
                "text/plain",
                b"nota cifrada".to_vec(),
            ))
            .unwrap();
        assert_eq!(r2.cuerpo, b"recibido:12 bytes");

        let r3 = canal
            .solicitar(&PeticionLxp::invocar(
                3,
                "/eco",
                "application/octet-stream",
                vec![0xDE, 0xAD, 0xBE, 0xEF],
            ))
            .unwrap();
        assert_eq!(r3.cuerpo, vec![0xDE, 0xAD, 0xBE, 0xEF]);

        // Pinning contra una identidad distinta debe fallar en el handshake
        let err = CanalLxp::conectar(
            &ep,
            &cli_id,
            Some(otra_id.clave_publica()),
            Duration::from_secs(3),
        )
        .err()
        .expect("pinning con otra identidad debe fallar");
        assert!(err.contains("Identidad remota no coincide"));
    }

    #[test]
    fn test_v36_lxp_suscribir_flujo_eventos_multiplexado() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();

        let manejador: ManejadorLxp = Arc::new(|_, pet| {
            if pet.verbo == VerboLxp::Suscribir && pet.ruta == "/eventos/solar" {
                vec![
                    RespuestaLxp::evento(pet.id_flujo, "text/plain", b"panel=120W".to_vec()),
                    RespuestaLxp::evento(pet.id_flujo, "text/plain", b"bateria=94%".to_vec()),
                    RespuestaLxp::fin_flujo(pet.id_flujo),
                ]
            } else {
                vec![RespuestaLxp::error(
                    pet.id_flujo,
                    EstadoLxp::NoEncontrado,
                    "Canal inexistente",
                )]
            }
        });

        let srv = ServidorLxp::iniciar("127.0.0.1:0", Arc::clone(&srv_id), manejador).unwrap();
        let mut canal = CanalLxp::conectar(
            &srv.direccion_local().to_string(),
            &cli_id,
            Some(srv_id.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();

        canal
            .enviar_peticion(&PeticionLxp::suscribir(42, "/eventos/solar"))
            .unwrap();

        let mut eventos = Vec::new();
        loop {
            let resp = canal.recibir_respuesta().unwrap();
            assert_eq!(resp.id_flujo, 42);
            match resp.estado {
                EstadoLxp::Evento => eventos.push(String::from_utf8(resp.cuerpo).unwrap()),
                EstadoLxp::FinFlujo => break,
                otro => panic!("Estado inesperado en suscripción: {:?}", otro),
            }
        }
        assert_eq!(eventos, vec!["panel=120W", "bateria=94%"]);
    }

    #[test]
    fn test_v36_lxp_resolver_libreta_y_conectar() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();

        let manejador: ManejadorLxp = Arc::new(|_, pet| {
            vec![RespuestaLxp::ok(
                pet.id_flujo,
                "text/plain",
                format!("OK {}", pet.ruta).into_bytes(),
            )]
        });

        let srv = ServidorLxp::iniciar("127.0.0.1:0", Arc::clone(&srv_id), manejador).unwrap();
        let ep = srv.direccion_local().to_string();

        // Registro soberano firmado en la libreta local
        let mut libreta = LibretaLux::nueva();
        let reg = srv_id.firmar_registro("mi-casa.lux", &ep, 60_000).unwrap();
        libreta.registrar(reg).unwrap();

        // Resolver lux://mi-casa.lux/estado y conectar con pinning automático
        let dir = DireccionLuxNet::parsear("lux://mi-casa.lux/estado").unwrap();
        let resuelto = dir.resolver(&libreta).unwrap();
        let mut canal = CanalLxp::conectar(
            resuelto.endpoint.as_deref().unwrap(),
            &cli_id,
            Some(&resuelto.clave_publica),
            Duration::from_secs(3),
        )
        .unwrap();

        let resp = canal
            .solicitar(&PeticionLxp::obtener(1, &resuelto.ruta))
            .unwrap();
        assert_eq!(resp.estado, EstadoLxp::Ok);
        assert_eq!(resp.cuerpo, b"OK /estado");
    }

    #[test]
    fn test_v37_lxp_canal_full_duplex_concurrente() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let srv_id_bg = Arc::clone(&srv_id);
        let hilo_srv = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let canal = CanalLxp::aceptar(stream, &srv_id_bg, None, Duration::from_secs(3)).unwrap();
            let (mut tx, mut rx) = canal.dividir().unwrap();

            // Hilo emisor de eventos de pantalla en paralelo con recepción de teclas
            let h_emit = thread::spawn(move || {
                for n in 0u8..5 {
                    let resp = RespuestaLxp::evento(
                        1,
                        "application/vnd.lux.lmdf",
                        vec![b'F', n, 0xAA, 0xBB],
                    );
                    tx.enviar_respuesta(&resp).unwrap();
                    thread::sleep(Duration::from_millis(5));
                }
                tx.enviar_respuesta(&RespuestaLxp::fin_flujo(1)).unwrap();
            });

            let mut teclas = Vec::new();
            for _ in 0..3 {
                let pet = rx.recibir_peticion_timeout(2000).unwrap().unwrap();
                assert_eq!(pet.verbo, VerboLxp::Enviar);
                teclas.push(String::from_utf8(pet.cuerpo).unwrap());
            }
            h_emit.join().unwrap();
            teclas
        });

        let canal_cli = CanalLxp::conectar(
            &addr,
            &cli_id,
            Some(srv_id.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();
        let (mut tx_cli, mut rx_cli) = canal_cli.dividir().unwrap();

        let h_teclas = thread::spawn(move || {
            for k in ["UP", "DOWN", "ENTER"] {
                tx_cli
                    .enviar_peticion(&PeticionLxp::enviar(2, "/entrada", "text/plain", k.as_bytes().to_vec()))
                    .unwrap();
                thread::sleep(Duration::from_millis(4));
            }
        });

        let mut frames = 0usize;
        loop {
            let resp = rx_cli.recibir_respuesta_timeout(2000).unwrap().unwrap();
            if resp.estado == EstadoLxp::FinFlujo {
                break;
            }
            assert_eq!(resp.estado, EstadoLxp::Evento);
            assert_eq!(resp.cuerpo.len(), 4);
            frames += 1;
        }
        h_teclas.join().unwrap();
        let teclas = hilo_srv.join().unwrap();
        assert_eq!(frames, 5);
        assert_eq!(teclas, vec!["UP", "DOWN", "ENTER"]);
    }

    #[test]
    fn test_v38_receptor_poll_no_bloqueante_0ms() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let srv_id_bg = Arc::clone(&srv_id);
        let h = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let canal = CanalLxp::aceptar(stream, &srv_id_bg, None, Duration::from_secs(3)).unwrap();
            let (_tx, mut rx) = canal.dividir().unwrap();

            let t0 = std::time::Instant::now();
            assert!(rx.recibir_peticion_timeout(0).unwrap().is_none());
            assert!(t0.elapsed() < Duration::from_millis(50));

            let pet = rx.recibir_peticion_timeout(2000).unwrap().unwrap();
            String::from_utf8(pet.cuerpo).unwrap()
        });

        let canal_cli = CanalLxp::conectar(
            &addr,
            &cli_id,
            Some(srv_id.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();
        let (mut tx_cli, _rx_cli) = canal_cli.dividir().unwrap();
        thread::sleep(Duration::from_millis(40));
        tx_cli
            .enviar_peticion(&PeticionLxp::enviar(1, "/entrada", "text/plain", b"PING0".to_vec()))
            .unwrap();

        assert_eq!(h.join().unwrap(), "PING0");
    }

    #[test]
    fn test_v38_sala_difusion_multicliente_y_desconexion() {
        let gestor_srv = GestorLuxNet::por_defecto();
        let gestor_c1 = GestorLuxNet::por_defecto();
        let gestor_c2 = GestorLuxNet::por_defecto();

        let srv = gestor_srv.escuchar("127.0.0.1:0").unwrap();
        let puerto = gestor_srv.puerto(srv).unwrap();
        let dest = format!("127.0.0.1:{}", puerto);

        let c1 = gestor_c1.conectar(&dest, 3000).unwrap();
        let s1 = gestor_srv.aceptar(srv, 3000).unwrap();
        let c2 = gestor_c2.conectar(&dest, 3000).unwrap();
        let s2 = gestor_srv.aceptar(srv, 3000).unwrap();

        assert!(gestor_srv.sala_unir("vnc", s1, 1).unwrap());
        assert!(gestor_srv.sala_unir("vnc", s2, 1).unwrap());
        assert_eq!(gestor_srv.sala_contar("vnc"), 2);

        // Difundir delta a ambos visores en paralelo
        let enviados = gestor_srv.sala_difundir("vnc", "application/vnd.lux.lmdf", b"DELTA1".to_vec());
        assert_eq!(enviados, 2);

        let (_, r1) = gestor_c1.recibir_respuesta(c1, 2000).unwrap().unwrap();
        let (_, r2) = gestor_c2.recibir_respuesta(c2, 2000).unwrap().unwrap();
        assert_eq!(r1.cuerpo, b"DELTA1");
        assert_eq!(r2.cuerpo, b"DELTA1");

        // Ambos visores envían teclas y el servidor las recibe multiplexadas
        gestor_c1.enviar_peticion(c1, "ENVIAR", 2, "/entrada", "text/plain", b"TECLA:A".to_vec()).unwrap();
        gestor_c2.enviar_peticion(c2, "ENVIAR", 2, "/entrada", "text/plain", b"TECLA:B".to_vec()).unwrap();

        let mut recibidas = Vec::new();
        for _ in 0..2 {
            let ev = gestor_srv.sala_recibir("vnc", 2000).unwrap();
            assert!(!ev.desconectado);
            recibidas.push(String::from_utf8(ev.peticion.unwrap().cuerpo).unwrap());
        }
        recibidas.sort();
        assert_eq!(recibidas, vec!["TECLA:A", "TECLA:B"]);

        // Cliente 1 se desconecta: sala lo purga y cliente 2 sigue recibiendo
        gestor_c1.cerrar(c1);
        let ev_desc = gestor_srv.sala_recibir("vnc", 2000).unwrap();
        assert!(ev_desc.desconectado);
        assert_eq!(ev_desc.conn_id, s1);
        assert_eq!(gestor_srv.sala_contar("vnc"), 1);

        let env2 = gestor_srv.sala_difundir("vnc", "application/vnd.lux.lmdf", b"DELTA2".to_vec());
        assert_eq!(env2, 1);
        let (_, r2b) = gestor_c2.recibir_respuesta(c2, 2000).unwrap().unwrap();
        assert_eq!(r2b.cuerpo, b"DELTA2");

        gestor_c2.cerrar(c2);
        gestor_srv.cerrar(s1);
        gestor_srv.cerrar(s2);
        gestor_srv.cerrar(srv);
    }
}
