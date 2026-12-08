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
}
