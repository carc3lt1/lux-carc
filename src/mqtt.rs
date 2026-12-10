use crate::red::{
    conectar_tcp_con_timeout, envolver_tls_cliente, escapar_json, parsear_host_puerto,
    validar_destino_red, Flujo,
};
use std::collections::{HashMap, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const MAX_PAQUETE_MQTT: usize = 4 * 1024 * 1024;
pub const MAX_CLIENTES_MQTT: usize = 32;
pub const MAX_COLA_MENSAJES: usize = 1024;

const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(30);
const KEEP_ALIVE_SEGUNDOS: u16 = 60;

const TIPO_CONNECT: u8 = 1;
const TIPO_CONNACK: u8 = 2;
const TIPO_PUBLISH: u8 = 3;
const TIPO_PUBACK: u8 = 4;
const TIPO_SUBSCRIBE: u8 = 8;
const TIPO_SUBACK: u8 = 9;
const TIPO_UNSUBSCRIBE: u8 = 10;
const TIPO_UNSUBACK: u8 = 11;
const TIPO_PINGREQ: u8 = 12;
const TIPO_PINGRESP: u8 = 13;
const TIPO_DISCONNECT: u8 = 14;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MensajeMqtt {
    pub tema: String,
    pub mensaje: String,
    pub qos: u8,
    pub retenido: bool,
}

impl MensajeMqtt {
    pub fn a_json(&self) -> String {
        format!(
            "{{\"tema\":{},\"mensaje\":{},\"qos\":{},\"retenido\":{}}}",
            escapar_json(&self.tema),
            escapar_json(&self.mensaje),
            self.qos,
            if self.retenido { "true" } else { "false" }
        )
    }
}

struct ClienteMqtt {
    flujo: Flujo,
    siguiente_paquete_id: u16,
    cola: VecDeque<MensajeMqtt>,
}

impl ClienteMqtt {
    fn asignar_paquete_id(&mut self) -> u16 {
        let id = self.siguiente_paquete_id;
        self.siguiente_paquete_id = if id == u16::MAX { 1 } else { id + 1 };
        id
    }
}

#[derive(Default)]
pub struct GestorMqtt {
    siguiente_id: i64,
    clientes: HashMap<i64, ClienteMqtt>,
}

impl Drop for GestorMqtt {
    fn drop(&mut self) {
        self.cerrar_todos();
    }
}

impl GestorMqtt {
    pub fn conectar(
        &mut self,
        url: &str,
        cliente_id: &str,
        usuario: &str,
        clave: &str,
        permitidos: &[String],
    ) -> Result<i64, String> {
        if self.clientes.len() >= MAX_CLIENTES_MQTT {
            return Err(format!(
                "límite de clientes MQTT activos alcanzado (máximo {})",
                MAX_CLIENTES_MQTT
            ));
        }
        if usuario.is_empty() && !clave.is_empty() {
            return Err("MQTT: no se puede especificar clave sin usuario".to_string());
        }

        let (es_tls, host, port) = parsear_url_mqtt(url)?;
        validar_destino_red(&host, port, permitidos)?;

        let tcp = conectar_tcp_con_timeout(&host, port, url)?;
        let mut flujo = if es_tls {
            envolver_tls_cliente(&host, tcp)?
        } else {
            let _ = tcp.set_nodelay(true);
            Flujo::Plano(tcp)
        };
        let _ = flujo.set_read_timeout(Some(DEFAULT_IO_TIMEOUT));
        let _ = flujo.set_write_timeout(Some(DEFAULT_IO_TIMEOUT));

        let cid_efectivo = if cliente_id.trim().is_empty() {
            let ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u32;
            format!("lux-{}-{:08x}", self.siguiente_id + 1, ns)
        } else {
            cliente_id.to_string()
        };

        let mut flags = 0x02u8; // Clean Session = 1
        if !usuario.is_empty() {
            flags |= 0x80;
        }
        if !clave.is_empty() {
            flags |= 0x40;
        }

        let mut cuerpo = Vec::with_capacity(16 + cid_efectivo.len() + usuario.len() + clave.len());
        cuerpo.extend_from_slice(&[
            0x00,
            0x04,
            b'M',
            b'Q',
            b'T',
            b'T',
            0x04, // MQTT 3.1.1
            flags,
            (KEEP_ALIVE_SEGUNDOS >> 8) as u8,
            (KEEP_ALIVE_SEGUNDOS & 0xFF) as u8,
        ]);
        escribir_texto_mqtt(&mut cuerpo, &cid_efectivo)?;
        if !usuario.is_empty() {
            escribir_texto_mqtt(&mut cuerpo, usuario)?;
        }
        if !clave.is_empty() {
            escribir_texto_mqtt(&mut cuerpo, clave)?;
        }

        let pkt = construir_paquete(TIPO_CONNECT << 4, &cuerpo)?;
        escribir_paquete(&mut flujo, &pkt)?;

        let (cab, resp) = leer_paquete(&mut flujo, None)?
            .ok_or_else(|| "timeout esperando CONNACK del servidor MQTT".to_string())?;
        if (cab >> 4) != TIPO_CONNACK || (cab & 0x0F) != 0 || resp.len() != 2 {
            return Err("respuesta CONNACK MQTT malformada".to_string());
        }
        validar_codigo_connack(resp[1])?;

        self.siguiente_id += 1;
        let id = self.siguiente_id;
        self.clientes.insert(
            id,
            ClienteMqtt {
                flujo,
                siguiente_paquete_id: 1,
                cola: VecDeque::new(),
            },
        );
        Ok(id)
    }

    pub fn publicar(&mut self, id: i64, tema: &str, mensaje: &str) -> Result<bool, String> {
        self.publicar_opciones(id, tema, mensaje, 0, false)
    }

    pub fn publicar_opciones(
        &mut self,
        id: i64,
        tema: &str,
        mensaje: &str,
        qos: i64,
        retenido: bool,
    ) -> Result<bool, String> {
        if !(0..=1).contains(&qos) {
            return Err(format!(
                "QoS MQTT no soportado: {} (solo se admite 0 o 1)",
                qos
            ));
        }
        if tema.is_empty() || tema.contains('+') || tema.contains('#') {
            return Err(format!("tema MQTT inválido para publicar: '{}'", tema));
        }

        let cliente = self
            .clientes
            .get_mut(&id)
            .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;

        let qos_u8 = qos as u8;
        let paquete_id = if qos_u8 > 0 {
            Some(cliente.asignar_paquete_id())
        } else {
            None
        };

        let mut cuerpo = Vec::with_capacity(2 + tema.len() + 2 + mensaje.len());
        escribir_texto_mqtt(&mut cuerpo, tema)?;
        if let Some(pid) = paquete_id {
            cuerpo.extend_from_slice(&pid.to_be_bytes());
        }
        cuerpo.extend_from_slice(mensaje.as_bytes());

        let banderas = (qos_u8 << 1) | u8::from(retenido);
        let pkt = construir_paquete((TIPO_PUBLISH << 4) | banderas, &cuerpo)?;
        escribir_paquete(&mut cliente.flujo, &pkt)?;

        if let Some(pid) = paquete_id {
            let ack = esperar_ack(cliente, TIPO_PUBACK, Some(pid), "PUBACK")?;
            if ack.len() != 2 {
                return Err("paquete PUBACK MQTT malformado".to_string());
            }
        }
        Ok(true)
    }

    pub fn suscribir(&mut self, id: i64, filtro_tema: &str, qos: i64) -> Result<bool, String> {
        if !(0..=1).contains(&qos) {
            return Err(format!(
                "QoS MQTT no soportado para suscripción: {} (solo se admite 0 o 1)",
                qos
            ));
        }
        if filtro_tema.is_empty() {
            return Err("el filtro de tema MQTT no puede estar vacío".to_string());
        }

        let cliente = self
            .clientes
            .get_mut(&id)
            .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;

        let pid = cliente.asignar_paquete_id();
        let mut cuerpo = Vec::with_capacity(5 + filtro_tema.len());
        cuerpo.extend_from_slice(&pid.to_be_bytes());
        escribir_texto_mqtt(&mut cuerpo, filtro_tema)?;
        cuerpo.push(qos as u8);

        let pkt = construir_paquete((TIPO_SUBSCRIBE << 4) | 0x02, &cuerpo)?;
        escribir_paquete(&mut cliente.flujo, &pkt)?;

        let ack = esperar_ack(cliente, TIPO_SUBACK, Some(pid), "SUBACK")?;
        if ack.len() < 3 {
            return Err("paquete SUBACK MQTT malformado".to_string());
        }
        let codigo = ack[2];
        if codigo == 0x80 || codigo > 0x02 {
            return Err(format!(
                "suscripción MQTT a '{}' rechazada por el broker (código 0x{:02x})",
                filtro_tema, codigo
            ));
        }
        Ok(true)
    }

    pub fn desuscribir(&mut self, id: i64, filtro_tema: &str) -> Result<bool, String> {
        if filtro_tema.is_empty() {
            return Err("el filtro de tema MQTT no puede estar vacío".to_string());
        }

        let cliente = self
            .clientes
            .get_mut(&id)
            .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;

        let pid = cliente.asignar_paquete_id();
        let mut cuerpo = Vec::with_capacity(4 + filtro_tema.len());
        cuerpo.extend_from_slice(&pid.to_be_bytes());
        escribir_texto_mqtt(&mut cuerpo, filtro_tema)?;

        let pkt = construir_paquete((TIPO_UNSUBSCRIBE << 4) | 0x02, &cuerpo)?;
        escribir_paquete(&mut cliente.flujo, &pkt)?;

        let ack = esperar_ack(cliente, TIPO_UNSUBACK, Some(pid), "UNSUBACK")?;
        if ack.len() != 2 {
            return Err("paquete UNSUBACK MQTT malformado".to_string());
        }
        Ok(true)
    }

    pub fn recibir(&mut self, id: i64, timeout_ms: i64) -> Result<Option<String>, String> {
        if timeout_ms < 0 {
            return Err("timeout_ms de mqtt_recibir no puede ser negativo".to_string());
        }
        let cliente = self
            .clientes
            .get_mut(&id)
            .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;

        if let Some(msg) = cliente.cola.pop_front() {
            return Ok(Some(msg.a_json()));
        }

        let dur = Duration::from_millis((timeout_ms as u64).max(1));
        let inicio = Instant::now();
        loop {
            let transcurrido = inicio.elapsed();
            if transcurrido >= dur {
                return Ok(None);
            }
            let restante = (dur - transcurrido).max(Duration::from_millis(1));
            match leer_paquete(&mut cliente.flujo, Some(restante))? {
                None => return Ok(None),
                Some((cab, cuerpo)) => match cab >> 4 {
                    TIPO_PUBLISH => {
                        let msg = procesar_publish_entrante(&mut cliente.flujo, cab, &cuerpo)?;
                        return Ok(Some(msg.a_json()));
                    }
                    TIPO_PINGRESP => continue,
                    otro => {
                        return Err(format!(
                            "paquete MQTT inesperado (tipo 0x{:02x}) al esperar mensaje",
                            otro
                        ));
                    }
                },
            }
        }
    }

    pub fn ping(&mut self, id: i64) -> Result<bool, String> {
        let cliente = self
            .clientes
            .get_mut(&id)
            .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;

        escribir_paquete(&mut cliente.flujo, &[TIPO_PINGREQ << 4, 0x00])?;
        let resp = esperar_ack(cliente, TIPO_PINGRESP, None, "PINGRESP")?;
        if !resp.is_empty() {
            return Err("paquete PINGRESP MQTT malformado".to_string());
        }
        Ok(true)
    }

    pub fn cerrar(&mut self, id: i64) -> bool {
        let Some(mut cliente) = self.clientes.remove(&id) else {
            return false;
        };
        cerrar_flujo_ordenado(&mut cliente.flujo);
        true
    }

    pub fn cerrar_todos(&mut self) {
        let clientes: Vec<ClienteMqtt> = self.clientes.drain().map(|(_, c)| c).collect();
        for mut cliente in clientes {
            cerrar_flujo_ordenado(&mut cliente.flujo);
        }
    }
}

fn cerrar_flujo_ordenado(flujo: &mut Flujo) {
    let _ = flujo.set_write_timeout(Some(Duration::from_millis(500)));
    let _ = flujo.write_all(&[TIPO_DISCONNECT << 4, 0x00]);
    let _ = flujo.flush();
    flujo.shutdown(Shutdown::Both);
}

pub fn parsear_url_mqtt(url: &str) -> Result<(bool, String, u16), String> {
    let u = url.trim();
    let (es_tls, puerto_defecto, resto) = if let Some(r) = u.strip_prefix("mqtts://") {
        (true, 8883u16, r)
    } else if let Some(r) = u.strip_prefix("tls://") {
        (true, 8883u16, r)
    } else if let Some(r) = u.strip_prefix("mqtt://") {
        (false, 1883u16, r)
    } else {
        let (host, port) = parsear_host_puerto(u)?;
        return Ok((false, host, port));
    };

    let autoridad = match resto.split_once('/') {
        Some((aut, path)) => {
            if !path.is_empty() {
                return Err(format!("URL MQTT no debe incluir ruta: '{}'", url));
            }
            aut
        }
        None => resto,
    };

    if autoridad.is_empty() {
        return Err(format!("URL MQTT sin host: '{}'", url));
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
        } else if cola.is_empty() {
            puerto_defecto
        } else {
            return Err(format!("autoridad MQTT inválida en '{}'", url));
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

    if host.trim().is_empty() {
        return Err(format!("URL MQTT sin host: '{}'", url));
    }
    Ok((es_tls, host.trim().to_string(), port))
}

pub fn codificar_remaining_length(mut len: usize) -> Result<Vec<u8>, String> {
    if len > MAX_PAQUETE_MQTT {
        return Err(format!(
            "paquete MQTT excede el límite máximo de {} bytes ({})",
            MAX_PAQUETE_MQTT, len
        ));
    }
    let mut out = Vec::with_capacity(4);
    loop {
        let mut byte = (len % 128) as u8;
        len /= 128;
        if len > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    Ok(out)
}

fn avanzar_remaining_length(
    b: u8,
    idx: usize,
    mult: &mut usize,
    valor: &mut usize,
) -> Result<bool, String> {
    *valor = valor
        .checked_add(((b & 0x7F) as usize) * (*mult))
        .ok_or_else(|| "desbordamiento en Remaining Length MQTT".to_string())?;
    if *valor > MAX_PAQUETE_MQTT {
        return Err(format!(
            "paquete MQTT excede el límite máximo de {} bytes",
            MAX_PAQUETE_MQTT
        ));
    }
    if (b & 0x80) == 0 {
        return Ok(true);
    }
    if idx == 3 {
        return Err("Remaining Length MQTT malformado: supera 4 bytes".to_string());
    }
    *mult *= 128;
    Ok(false)
}

#[cfg(test)]
pub fn decodificar_remaining_length(bytes: &[u8]) -> Result<(usize, usize), String> {
    let mut mult: usize = 1;
    let mut valor: usize = 0;
    for i in 0..4 {
        let b = *bytes
            .get(i)
            .ok_or_else(|| "Remaining Length MQTT incompleto".to_string())?;
        if avanzar_remaining_length(b, i, &mut mult, &mut valor)? {
            return Ok((valor, i + 1));
        }
    }
    Err("Remaining Length MQTT malformado".to_string())
}

fn escribir_texto_mqtt(buf: &mut Vec<u8>, texto: &str) -> Result<(), String> {
    if texto.len() > u16::MAX as usize {
        return Err(format!(
            "cadena MQTT excede {} bytes ({})",
            u16::MAX,
            texto.len()
        ));
    }
    buf.extend_from_slice(&(texto.len() as u16).to_be_bytes());
    buf.extend_from_slice(texto.as_bytes());
    Ok(())
}

fn leer_texto_mqtt(datos: &[u8], pos: &mut usize) -> Result<String, String> {
    if *pos + 2 > datos.len() {
        return Err("cadena MQTT truncada (falta longitud u16)".to_string());
    }
    let len = u16::from_be_bytes([datos[*pos], datos[*pos + 1]]) as usize;
    *pos += 2;
    if *pos + len > datos.len() {
        return Err("cadena MQTT truncada (excede tamaño de paquete)".to_string());
    }
    let s = std::str::from_utf8(&datos[*pos..*pos + len])
        .map_err(|_| "cadena MQTT contiene UTF-8 inválido".to_string())?;
    *pos += len;
    Ok(s.to_string())
}

fn construir_paquete(tipo_y_banderas: u8, cuerpo: &[u8]) -> Result<Vec<u8>, String> {
    let rl = codificar_remaining_length(cuerpo.len())?;
    let total = 1 + rl.len() + cuerpo.len();
    if total > MAX_PAQUETE_MQTT {
        return Err(format!(
            "paquete MQTT excede el límite máximo de {} bytes",
            MAX_PAQUETE_MQTT
        ));
    }
    let mut pkt = Vec::with_capacity(total);
    pkt.push(tipo_y_banderas);
    pkt.extend_from_slice(&rl);
    pkt.extend_from_slice(cuerpo);
    Ok(pkt)
}

fn escribir_paquete(flujo: &mut Flujo, pkt: &[u8]) -> Result<(), String> {
    flujo
        .write_all(pkt)
        .and_then(|_| flujo.flush())
        .map_err(|e| format!("error enviando paquete MQTT: {}", e))
}

fn leer_paquete(
    flujo: &mut Flujo,
    timeout_primer_byte: Option<Duration>,
) -> Result<Option<(u8, Vec<u8>)>, String> {
    if let Some(dur) = timeout_primer_byte {
        let _ = flujo.set_read_timeout(Some(dur));
    }
    let mut cab = [0u8; 1];
    let n = match flujo.read(&mut cab) {
        Ok(n) => n,
        Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => {
            if timeout_primer_byte.is_some() {
                let _ = flujo.set_read_timeout(Some(DEFAULT_IO_TIMEOUT));
                return Ok(None);
            }
            return Err("timeout leyendo cabecera MQTT".to_string());
        }
        Err(e) => {
            if timeout_primer_byte.is_some() {
                let _ = flujo.set_read_timeout(Some(DEFAULT_IO_TIMEOUT));
            }
            return Err(format!("error leyendo cabecera MQTT: {}", e));
        }
    };
    if timeout_primer_byte.is_some() {
        let _ = flujo.set_read_timeout(Some(DEFAULT_IO_TIMEOUT));
    }
    if n == 0 {
        return Err("conexión MQTT cerrada por el servidor".to_string());
    }

    let mut mult: usize = 1;
    let mut remaining_len: usize = 0;
    let mut b_rl = [0u8; 1];
    for i in 0..4 {
        flujo
            .read_exact(&mut b_rl)
            .map_err(|e| format!("error leyendo Remaining Length MQTT: {}", e))?;
        if avanzar_remaining_length(b_rl[0], i, &mut mult, &mut remaining_len)? {
            break;
        }
    }

    let mut cuerpo = vec![0u8; remaining_len];
    if remaining_len > 0 {
        flujo
            .read_exact(&mut cuerpo)
            .map_err(|e| format!("error leyendo cuerpo de paquete MQTT: {}", e))?;
    }
    Ok(Some((cab[0], cuerpo)))
}

fn validar_codigo_connack(codigo: u8) -> Result<(), String> {
    match codigo {
        0x00 => Ok(()),
        0x01 => Err("CONNACK rechazado (0x01): versión de protocolo no soportada".to_string()),
        0x02 => Err("CONNACK rechazado (0x02): identificador de cliente rechazado".to_string()),
        0x03 => Err("CONNACK rechazado (0x03): servidor MQTT no disponible".to_string()),
        0x04 => Err("CONNACK rechazado (0x04): usuario o contraseña inválidos".to_string()),
        0x05 => Err("CONNACK rechazado (0x05): conexión no autorizada".to_string()),
        otro => Err(format!(
            "CONNACK rechazado con código desconocido (0x{:02x})",
            otro
        )),
    }
}

fn procesar_publish_entrante(
    flujo: &mut Flujo,
    cab: u8,
    cuerpo: &[u8],
) -> Result<MensajeMqtt, String> {
    let qos = (cab >> 1) & 0x03;
    if qos > 1 {
        return Err(format!("PUBLISH entrante con QoS no soportado: {}", qos));
    }
    let retenido = (cab & 0x01) != 0;
    let mut pos = 0usize;
    let tema = leer_texto_mqtt(cuerpo, &mut pos)?;
    let packet_id = if qos == 1 {
        if pos + 2 > cuerpo.len() {
            return Err("PUBLISH QoS 1 truncado (falta packet_id)".to_string());
        }
        let pid = u16::from_be_bytes([cuerpo[pos], cuerpo[pos + 1]]);
        pos += 2;
        if pid == 0 {
            return Err("PUBLISH QoS 1 con packet_id 0 inválido".to_string());
        }
        Some(pid)
    } else {
        None
    };

    let mensaje = String::from_utf8_lossy(&cuerpo[pos..]).into_owned();
    if let Some(pid) = packet_id {
        let puback = [TIPO_PUBACK << 4, 0x02, (pid >> 8) as u8, (pid & 0xFF) as u8];
        escribir_paquete(flujo, &puback)?;
    }

    Ok(MensajeMqtt {
        tema,
        mensaje,
        qos,
        retenido,
    })
}

fn encolar_mensaje(cola: &mut VecDeque<MensajeMqtt>, msg: MensajeMqtt) -> Result<(), String> {
    if cola.len() >= MAX_COLA_MENSAJES {
        return Err(format!(
            "cola de mensajes MQTT llena (máximo {})",
            MAX_COLA_MENSAJES
        ));
    }
    cola.push_back(msg);
    Ok(())
}

fn esperar_ack(
    cliente: &mut ClienteMqtt,
    tipo_esperado: u8,
    id_esperado: Option<u16>,
    nombre_paquete: &str,
) -> Result<Vec<u8>, String> {
    loop {
        let (cab, cuerpo) = leer_paquete(&mut cliente.flujo, None)?
            .ok_or_else(|| format!("timeout esperando {} MQTT", nombre_paquete))?;
        let tipo = cab >> 4;
        if tipo == tipo_esperado {
            if (cab & 0x0F) != 0 {
                return Err(format!(
                    "banderas inválidas en paquete {} MQTT",
                    nombre_paquete
                ));
            }
            if let Some(pid_esp) = id_esperado {
                if cuerpo.len() < 2 {
                    return Err(format!("paquete {} MQTT truncado", nombre_paquete));
                }
                let pid_rec = u16::from_be_bytes([cuerpo[0], cuerpo[1]]);
                if pid_rec != pid_esp {
                    return Err(format!(
                        "packet_id inesperado en {}: esperado {}, recibido {}",
                        nombre_paquete, pid_esp, pid_rec
                    ));
                }
            }
            return Ok(cuerpo);
        }
        match tipo {
            TIPO_PUBLISH => {
                let msg = procesar_publish_entrante(&mut cliente.flujo, cab, &cuerpo)?;
                encolar_mensaje(&mut cliente.cola, msg)?;
            }
            TIPO_PINGRESP => continue,
            otro => {
                return Err(format!(
                    "paquete MQTT inesperado (tipo 0x{:02x}) esperando {}",
                    otro, nombre_paquete
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    fn mock_leer_paquete(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut cab = [0u8; 1];
        stream.read_exact(&mut cab).expect("leer cabecera mock");
        let mut mult = 1usize;
        let mut rem = 0usize;
        let mut b = [0u8; 1];
        for _ in 0..4 {
            stream.read_exact(&mut b).expect("leer rl mock");
            rem += ((b[0] & 0x7F) as usize) * mult;
            if (b[0] & 0x80) == 0 {
                break;
            }
            mult *= 128;
        }
        let mut body = vec![0u8; rem];
        if rem > 0 {
            stream.read_exact(&mut body).expect("leer cuerpo mock");
        }
        (cab[0], body)
    }

    fn mock_enviar_paquete(stream: &mut TcpStream, cab: u8, body: &[u8]) {
        let pkt = construir_paquete(cab, body).expect("construir paquete mock");
        stream.write_all(&pkt).expect("escribir mock");
        stream.flush().expect("flush mock");
    }

    #[test]
    fn test_remaining_length_casos_limite() {
        let casos = [
            (0usize, vec![0x00]),
            (127, vec![0x7F]),
            (128, vec![0x80, 0x01]),
            (16_383, vec![0xFF, 0x7F]),
            (16_384, vec![0x80, 0x80, 0x01]),
            (MAX_PAQUETE_MQTT, vec![0x80, 0x80, 0x80, 0x02]),
        ];

        for (valor, esperado) in casos {
            let cod = codificar_remaining_length(valor).expect("codificar límite válido");
            assert_eq!(cod, esperado, "codificación incorrecta para {}", valor);
            let (dec, usados) =
                decodificar_remaining_length(&cod).expect("decodificar límite válido");
            assert_eq!(dec, valor);
            assert_eq!(usados, cod.len());
        }

        // 5º byte malformado (4º byte con bit de continuación 0x80)
        let malformado = [0x80u8, 0x80, 0x80, 0x80, 0x01];
        assert!(decodificar_remaining_length(&malformado).is_err());

        // Paquete mayor al límite MAX_PAQUETE_MQTT
        assert!(codificar_remaining_length(MAX_PAQUETE_MQTT + 1).is_err());
        let sobre_limite = codificar_remaining_length_raw_para_test(MAX_PAQUETE_MQTT + 1);
        assert!(decodificar_remaining_length(&sobre_limite).is_err());
    }

    fn codificar_remaining_length_raw_para_test(mut len: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut b = (len % 128) as u8;
            len /= 128;
            if len > 0 {
                b |= 0x80;
            }
            out.push(b);
            if len == 0 {
                break;
            }
        }
        out
    }

    #[test]
    fn test_parsear_url_mqtt_y_json() {
        assert_eq!(
            parsear_url_mqtt("mqtt://broker.local").unwrap(),
            (false, "broker.local".to_string(), 1883)
        );
        assert_eq!(
            parsear_url_mqtt("mqtts://broker.local").unwrap(),
            (true, "broker.local".to_string(), 8883)
        );
        assert_eq!(
            parsear_url_mqtt("tls://broker.local:9883").unwrap(),
            (true, "broker.local".to_string(), 9883)
        );
        assert_eq!(
            parsear_url_mqtt("127.0.0.1:1884").unwrap(),
            (false, "127.0.0.1".to_string(), 1884)
        );
        assert_eq!(
            parsear_url_mqtt("mqtt://[::1]:1885").unwrap(),
            (false, "::1".to_string(), 1885)
        );

        let msg = MensajeMqtt {
            tema: "casa/\"sala\"".to_string(),
            mensaje: "linea1\nlinea2".to_string(),
            qos: 1,
            retenido: true,
        };
        assert_eq!(
            msg.a_json(),
            "{\"tema\":\"casa/\\\"sala\\\"\",\"mensaje\":\"linea1\\nlinea2\",\"qos\":1,\"retenido\":true}"
        );
    }

    #[test]
    fn test_mqtt_connect_anonimo_auth_y_rechazo_0x05() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();

        let h = thread::spawn(move || {
            // 1. Anónimo (client_id autogenerado)
            let (mut s1, _) = listener.accept().unwrap();
            let (cab1, body1) = mock_leer_paquete(&mut s1);
            assert_eq!(cab1, 0x10);
            assert_eq!(&body1[0..6], b"\x00\x04MQTT");
            assert_eq!(body1[6], 0x04);
            assert_eq!(body1[7], 0x02); // Clean Session, sin user/pass
            assert_eq!(u16::from_be_bytes([body1[8], body1[9]]), 60);
            let mut pos = 10;
            let cid1 = leer_texto_mqtt(&body1, &mut pos).unwrap();
            assert!(!cid1.is_empty());
            assert_eq!(pos, body1.len());
            mock_enviar_paquete(&mut s1, 0x20, &[0x00, 0x00]);
            let (cab_disc1, _) = mock_leer_paquete(&mut s1);
            assert_eq!(cab_disc1, 0xE0);

            // 2. Con usuario y clave
            let (mut s2, _) = listener.accept().unwrap();
            let (cab2, body2) = mock_leer_paquete(&mut s2);
            assert_eq!(cab2, 0x10);
            assert_eq!(body2[7], 0xC2); // user + pass + clean session
            let mut pos2 = 10;
            assert_eq!(leer_texto_mqtt(&body2, &mut pos2).unwrap(), "cli-auth");
            assert_eq!(leer_texto_mqtt(&body2, &mut pos2).unwrap(), "alice");
            assert_eq!(leer_texto_mqtt(&body2, &mut pos2).unwrap(), "secreto");
            mock_enviar_paquete(&mut s2, 0x20, &[0x00, 0x00]);
            let (cab_disc2, _) = mock_leer_paquete(&mut s2);
            assert_eq!(cab_disc2, 0xE0);

            // 3. Rechazo CONNACK 0x05
            let (mut s3, _) = listener.accept().unwrap();
            let (cab3, _) = mock_leer_paquete(&mut s3);
            assert_eq!(cab3, 0x10);
            mock_enviar_paquete(&mut s3, 0x20, &[0x00, 0x05]);
        });

        let permitidos = vec![format!("127.0.0.1:{}", port)];
        let mut gestor = GestorMqtt::default();

        let id1 = gestor
            .conectar(&format!("mqtt://127.0.0.1:{}", port), "", "", "", &permitidos)
            .expect("connect anónimo");
        assert!(gestor.cerrar(id1));

        let id2 = gestor
            .conectar(
                &format!("127.0.0.1:{}", port),
                "cli-auth",
                "alice",
                "secreto",
                &permitidos,
            )
            .expect("connect auth");
        assert!(gestor.cerrar(id2));

        let err = gestor
            .conectar(
                &format!("mqtt://127.0.0.1:{}", port),
                "cli-deny",
                "bob",
                "mal",
                &permitidos,
            )
            .unwrap_err();
        assert!(err.contains("0x05"), "error inesperado: {}", err);

        h.join().unwrap();
    }

    #[test]
    fn test_mqtt_subscribe_retenido_antes_de_suback() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();

        let h = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (cab, _) = mock_leer_paquete(&mut s);
            assert_eq!(cab, 0x10);
            mock_enviar_paquete(&mut s, 0x20, &[0x00, 0x00]);

            // SUBSCRIBE 1: envía PUBLISH retenido ANTES del SUBACK
            let (cab_sub, body_sub) = mock_leer_paquete(&mut s);
            assert_eq!(cab_sub, 0x82);
            let pid = u16::from_be_bytes([body_sub[0], body_sub[1]]);
            let mut pos = 2;
            let filtro = leer_texto_mqtt(&body_sub, &mut pos).unwrap();
            assert_eq!(filtro, "sensores/temp");
            assert_eq!(body_sub[pos], 1);

            let mut pub_body = Vec::new();
            escribir_texto_mqtt(&mut pub_body, "sensores/temp").unwrap();
            pub_body.extend_from_slice(b"24.5");
            // QoS 0, RETAIN = 1 -> 0x31
            mock_enviar_paquete(&mut s, 0x31, &pub_body);
            // Ahora SUBACK
            mock_enviar_paquete(&mut s, 0x90, &[body_sub[0], body_sub[1], 0x01]);
            assert_ne!(pid, 0);

            // SUBSCRIBE 2: broker rechaza con 0x80
            let (cab_sub2, body_sub2) = mock_leer_paquete(&mut s);
            assert_eq!(cab_sub2, 0x82);
            mock_enviar_paquete(&mut s, 0x90, &[body_sub2[0], body_sub2[1], 0x80]);

            let (cab_disc, _) = mock_leer_paquete(&mut s);
            assert_eq!(cab_disc, 0xE0);
        });

        let permitidos = vec!["127.0.0.1".to_string()];
        let mut gestor = GestorMqtt::default();
        let id = gestor
            .conectar(&format!("mqtt://127.0.0.1:{}", port), "c-sub", "", "", &permitidos)
            .unwrap();

        assert!(gestor.suscribir(id, "sensores/temp", 1).unwrap());
        let recibido = gestor
            .recibir(id, 50)
            .unwrap()
            .expect("mensaje retenido encolado antes de SUBACK");
        assert_eq!(
            recibido,
            "{\"tema\":\"sensores/temp\",\"mensaje\":\"24.5\",\"qos\":0,\"retenido\":true}"
        );

        let err_sub = gestor.suscribir(id, "prohibido/#", 0).unwrap_err();
        assert!(err_sub.contains("0x80"), "error: {}", err_sub);

        assert!(gestor.cerrar(id));
        h.join().unwrap();
    }

    #[test]
    fn test_mqtt_publish_qos0_qos1_y_entrante_qos1() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();

        let h = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = mock_leer_paquete(&mut s);
            mock_enviar_paquete(&mut s, 0x20, &[0x00, 0x00]);

            // PUBLISH QoS 0
            let (cab_p0, body_p0) = mock_leer_paquete(&mut s);
            assert_eq!(cab_p0, 0x30);
            let mut pos0 = 0;
            assert_eq!(leer_texto_mqtt(&body_p0, &mut pos0).unwrap(), "t/q0");
            assert_eq!(&body_p0[pos0..], b"hola0");

            // PUBLISH QoS 1 con RETAIN=1
            let (cab_p1, body_p1) = mock_leer_paquete(&mut s);
            assert_eq!(cab_p1, 0x33); // DUP=0, QoS=1, RETAIN=1
            let mut pos1 = 0;
            assert_eq!(leer_texto_mqtt(&body_p1, &mut pos1).unwrap(), "t/q1");
            let pid1 = u16::from_be_bytes([body_p1[pos1], body_p1[pos1 + 1]]);
            pos1 += 2;
            assert_eq!(&body_p1[pos1..], b"hola1");
            mock_enviar_paquete(&mut s, 0x40, &pid1.to_be_bytes());

            // Broker envía PUBLISH QoS 1 entrante con packet_id = 42
            let mut in_body = Vec::new();
            escribir_texto_mqtt(&mut in_body, "cmd/sistema").unwrap();
            in_body.extend_from_slice(&42u16.to_be_bytes());
            in_body.extend_from_slice(b"reiniciar");
            mock_enviar_paquete(&mut s, 0x32, &in_body);

            // El cliente debe responder PUBACK(42)
            let (cab_ack, body_ack) = mock_leer_paquete(&mut s);
            assert_eq!(cab_ack, 0x40);
            assert_eq!(body_ack, 42u16.to_be_bytes());

            let (cab_disc, _) = mock_leer_paquete(&mut s);
            assert_eq!(cab_disc, 0xE0);
        });

        let permitidos = vec!["127.0.0.1".to_string()];
        let mut gestor = GestorMqtt::default();
        let id = gestor
            .conectar(&format!("mqtt://127.0.0.1:{}", port), "c-pub", "", "", &permitidos)
            .unwrap();

        assert!(gestor.publicar(id, "t/q0", "hola0").unwrap());
        assert!(gestor
            .publicar_opciones(id, "t/q1", "hola1", 1, true)
            .unwrap());

        let msg = gestor.recibir(id, 500).unwrap().expect("PUBLISH entrante");
        assert_eq!(
            msg,
            "{\"tema\":\"cmd/sistema\",\"mensaje\":\"reiniciar\",\"qos\":1,\"retenido\":false}"
        );

        assert!(gestor.cerrar(id));
        h.join().unwrap();
    }

    #[test]
    fn test_mqtt_unsubscribe_ping_timeout_y_disconnect() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
        let port = listener.local_addr().unwrap().port();

        let h = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = mock_leer_paquete(&mut s);
            mock_enviar_paquete(&mut s, 0x20, &[0x00, 0x00]);

            // UNSUBSCRIBE -> UNSUBACK
            let (cab_unsub, body_unsub) = mock_leer_paquete(&mut s);
            assert_eq!(cab_unsub, 0xA2);
            let mut pos = 2;
            assert_eq!(leer_texto_mqtt(&body_unsub, &mut pos).unwrap(), "logs/#");
            mock_enviar_paquete(&mut s, 0xB0, &body_unsub[0..2]);

            // PINGREQ -> PINGRESP
            let (cab_ping, body_ping) = mock_leer_paquete(&mut s);
            assert_eq!(cab_ping, 0xC0);
            assert!(body_ping.is_empty());
            mock_enviar_paquete(&mut s, 0xD0, &[]);

            // DISCONNECT limpio
            let (cab_disc, body_disc) = mock_leer_paquete(&mut s);
            assert_eq!(cab_disc, 0xE0);
            assert!(body_disc.is_empty());
        });

        let permitidos = vec!["127.0.0.1".to_string()];
        let mut gestor = GestorMqtt::default();
        let id = gestor
            .conectar(&format!("mqtt://127.0.0.1:{}", port), "c-misc", "", "", &permitidos)
            .unwrap();

        assert!(gestor.desuscribir(id, "logs/#").unwrap());
        assert!(gestor.ping(id).unwrap());
        assert_eq!(gestor.recibir(id, 50).unwrap(), None);
        assert!(gestor.cerrar(id));
        assert!(!gestor.cerrar(id));

        h.join().unwrap();
    }
}
