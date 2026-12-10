use crate::red::{
    conectar_tcp_con_timeout, envolver_tls_cliente, escapar_json, parsear_host_puerto,
    validar_destino_red, Flujo,
};
use std::collections::{HashMap, HashSet, VecDeque};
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LwtMqtt {
    pub topico: String,
    pub mensaje: String,
    pub qos: u8,
    pub retenido: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcionesConexionMqtt {
    pub keepalive_seg: u16,
    pub sesion_limpia: bool,
    pub lwt: Option<LwtMqtt>,
}

impl Default for OpcionesConexionMqtt {
    fn default() -> Self {
        Self {
            keepalive_seg: KEEP_ALIVE_SEGUNDOS,
            sesion_limpia: true,
            lwt: None,
        }
    }
}

struct ClienteMqtt {
    flujo: Option<Flujo>,
    url: String,
    cliente_id: String,
    usuario: String,
    clave: String,
    opciones: OpcionesConexionMqtt,
    suscripciones: Vec<(String, u8)>,
    ultimo_contacto: Instant,
    esperando_pingresp: Option<Instant>,
    siguiente_paquete_id: u16,
    cola: VecDeque<MensajeMqtt>,
}

impl ClienteMqtt {
    fn asignar_paquete_id(&mut self) -> u16 {
        let id = self.siguiente_paquete_id;
        self.siguiente_paquete_id = if id == u16::MAX { 1 } else { id + 1 };
        id
    }

    fn marcar_desconectado(&mut self) {
        if let Some(mut f) = self.flujo.take() {
            f.shutdown(Shutdown::Both);
        }
        self.esperando_pingresp = None;
    }

    fn enviar_paquete(&mut self, id: i64, pkt: &[u8]) -> Result<(), String> {
        let res = {
            let flujo = self.flujo.as_mut().ok_or_else(|| {
                format!(
                    "cliente MQTT {} desconectado; intenta mqtt_reconectar({})",
                    id, id
                )
            })?;
            escribir_paquete(flujo, pkt)
        };
        if let Err(e) = res {
            self.marcar_desconectado();
            return Err(e);
        }
        self.ultimo_contacto = Instant::now();
        Ok(())
    }

    fn leer_paquete_actualizado(
        &mut self,
        id: i64,
        timeout_primer_byte: Option<Duration>,
    ) -> Result<Option<(u8, Vec<u8>)>, String> {
        let res = {
            let flujo = self.flujo.as_mut().ok_or_else(|| {
                format!(
                    "cliente MQTT {} desconectado; intenta mqtt_reconectar({})",
                    id, id
                )
            })?;
            leer_paquete(flujo, timeout_primer_byte)
        };
        match res {
            Ok(Some(pkt)) => {
                self.ultimo_contacto = Instant::now();
                Ok(Some(pkt))
            }
            Ok(None) => Ok(None),
            Err(e) => {
                self.marcar_desconectado();
                Err(e)
            }
        }
    }

    fn procesar_publish(&mut self, cab: u8, cuerpo: &[u8]) -> Result<MensajeMqtt, String> {
        let res = {
            let flujo = self
                .flujo
                .as_mut()
                .ok_or_else(|| "cliente MQTT desconectado".to_string())?;
            procesar_publish_entrante(flujo, cab, cuerpo)
        };
        match res {
            Ok(msg) => {
                self.ultimo_contacto = Instant::now();
                Ok(msg)
            }
            Err(e) => {
                self.marcar_desconectado();
                Err(e)
            }
        }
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
        self.conectar_opciones(url, cliente_id, usuario, clave, "", permitidos)
    }

    pub fn conectar_opciones(
        &mut self,
        url: &str,
        cliente_id: &str,
        usuario: &str,
        clave: &str,
        opciones_json: &str,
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

        let opciones = parsear_opciones_mqtt_json(opciones_json)?;
        let (es_tls, host, port) = parsear_url_mqtt(url)?;
        validar_destino_red(&host, port, permitidos)?;

        let cid_efectivo = if cliente_id.trim().is_empty() {
            let ns = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u32;
            format!("lux-{}-{:08x}", self.siguiente_id + 1, ns)
        } else {
            cliente_id.to_string()
        };

        let flujo = abrir_y_autenticar_flujo(
            url,
            es_tls,
            &host,
            port,
            &cid_efectivo,
            usuario,
            clave,
            &opciones,
        )?;

        self.siguiente_id += 1;
        let id = self.siguiente_id;
        self.clientes.insert(
            id,
            ClienteMqtt {
                flujo: Some(flujo),
                url: url.to_string(),
                cliente_id: cid_efectivo,
                usuario: usuario.to_string(),
                clave: clave.to_string(),
                opciones,
                suscripciones: Vec::new(),
                ultimo_contacto: Instant::now(),
                esperando_pingresp: None,
                siguiente_paquete_id: 1,
                cola: VecDeque::new(),
            },
        );
        Ok(id)
    }

    pub fn reconectar(&mut self, id: i64, permitidos: &[String]) -> Result<bool, String> {
        let (url, cid, usuario, clave, opciones, suscripciones) = {
            let cliente = self
                .clientes
                .get(&id)
                .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;
            (
                cliente.url.clone(),
                cliente.cliente_id.clone(),
                cliente.usuario.clone(),
                cliente.clave.clone(),
                cliente.opciones.clone(),
                cliente.suscripciones.clone(),
            )
        };

        let (es_tls, host, port) = parsear_url_mqtt(&url)?;
        validar_destino_red(&host, port, permitidos)?;

        if let Some(cliente) = self.clientes.get_mut(&id) {
            cliente.marcar_desconectado();
        }

        let nuevo_flujo = match abrir_y_autenticar_flujo(
            &url, es_tls, &host, port, &cid, &usuario, &clave, &opciones,
        ) {
            Ok(f) => f,
            Err(e) => {
                if e.contains("bloqueo anti-DNS-rebinding/SSRF") {
                    return Err(e);
                }
                return Ok(false);
            }
        };

        let cliente = self
            .clientes
            .get_mut(&id)
            .ok_or_else(|| format!("cliente MQTT {} no existe", id))?;
        cliente.flujo = Some(nuevo_flujo);
        cliente.cola.clear();
        cliente.ultimo_contacto = Instant::now();
        cliente.esperando_pingresp = None;

        for (topico, qos) in &suscripciones {
            if enviar_suscripcion(cliente, id, topico, *qos).is_err() {
                cliente.marcar_desconectado();
                return Ok(false);
            }
        }
        Ok(true)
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
        cliente.enviar_paquete(id, &pkt)?;

        if let Some(pid) = paquete_id {
            let ack = esperar_ack(cliente, id, TIPO_PUBACK, Some(pid), "PUBACK")?;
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

        let qos_u8 = qos as u8;
        enviar_suscripcion(cliente, id, filtro_tema, qos_u8)?;

        if let Some((_, existing_qos)) = cliente
            .suscripciones
            .iter_mut()
            .find(|(t, _)| t == filtro_tema)
        {
            *existing_qos = qos_u8;
        } else {
            cliente.suscripciones.push((filtro_tema.to_string(), qos_u8));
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
        cliente.enviar_paquete(id, &pkt)?;

        let ack = esperar_ack(cliente, id, TIPO_UNSUBACK, Some(pid), "UNSUBACK")?;
        if ack.len() != 2 {
            return Err("paquete UNSUBACK MQTT malformado".to_string());
        }
        cliente.suscripciones.retain(|(t, _)| t != filtro_tema);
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
        if cliente.flujo.is_none() {
            return Err(format!(
                "cliente MQTT {} desconectado; intenta mqtt_reconectar({})",
                id, id
            ));
        }

        let dur = Duration::from_millis((timeout_ms as u64).max(1));
        let keepalive_seg = cliente.opciones.keepalive_seg;
        let umbral_ping = (keepalive_seg > 0).then(|| {
            Duration::from_millis((u64::from(keepalive_seg) * 1000 * 3) / 4)
                .max(Duration::from_millis(1))
        });
        let ping_timeout = Duration::from_secs(u64::from(keepalive_seg))
            .clamp(Duration::from_millis(500), DEFAULT_IO_TIMEOUT);
        let inicio = Instant::now();

        loop {
            let transcurrido = inicio.elapsed();
            if transcurrido >= dur {
                return Ok(None);
            }

            if let Some(umbral) = umbral_ping {
                if cliente.esperando_pingresp.is_none()
                    && cliente.ultimo_contacto.elapsed() >= umbral
                {
                    cliente.enviar_paquete(id, &[TIPO_PINGREQ << 4, 0x00])?;
                    cliente.esperando_pingresp = Some(Instant::now());
                }
            }

            let restante = (dur - transcurrido).max(Duration::from_millis(1));
            let corte = if let Some(umbral) = umbral_ping {
                if let Some(t_ping) = cliente.esperando_pingresp {
                    let ping_restante = ping_timeout.saturating_sub(t_ping.elapsed());
                    restante.min(ping_restante.max(Duration::from_millis(1)))
                } else {
                    let hasta_ping = umbral.saturating_sub(cliente.ultimo_contacto.elapsed());
                    restante.min(hasta_ping.max(Duration::from_millis(1)))
                }
            } else {
                restante
            };

            match cliente.leer_paquete_actualizado(id, Some(corte))? {
                None => {
                    if let Some(t_ping) = cliente.esperando_pingresp {
                        if t_ping.elapsed() >= ping_timeout {
                            cliente.marcar_desconectado();
                            return Err(
                                "timeout esperando PINGRESP del servidor MQTT (keepalive expirado)"
                                    .to_string(),
                            );
                        }
                    }
                    continue;
                }
                Some((cab, cuerpo)) => match cab >> 4 {
                    TIPO_PUBLISH => {
                        let msg = cliente.procesar_publish(cab, &cuerpo)?;
                        return Ok(Some(msg.a_json()));
                    }
                    TIPO_PINGRESP => {
                        if (cab & 0x0F) != 0 || !cuerpo.is_empty() {
                            cliente.marcar_desconectado();
                            return Err("paquete PINGRESP MQTT malformado".to_string());
                        }
                        cliente.esperando_pingresp = None;
                        continue;
                    }
                    otro => {
                        cliente.marcar_desconectado();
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

        cliente.enviar_paquete(id, &[TIPO_PINGREQ << 4, 0x00])?;
        let resp = esperar_ack(cliente, id, TIPO_PINGRESP, None, "PINGRESP")?;
        if !resp.is_empty() {
            return Err("paquete PINGRESP MQTT malformado".to_string());
        }
        cliente.esperando_pingresp = None;
        Ok(true)
    }

    pub fn cerrar(&mut self, id: i64) -> bool {
        let Some(mut cliente) = self.clientes.remove(&id) else {
            return false;
        };
        if let Some(mut flujo) = cliente.flujo.take() {
            cerrar_flujo_ordenado(&mut flujo);
        }
        true
    }

    pub fn cerrar_todos(&mut self) {
        let clientes: Vec<ClienteMqtt> = self.clientes.drain().map(|(_, c)| c).collect();
        for mut cliente in clientes {
            if let Some(mut flujo) = cliente.flujo.take() {
                cerrar_flujo_ordenado(&mut flujo);
            }
        }
    }
}

pub fn construir_paquete_connect(
    cliente_id: &str,
    usuario: &str,
    clave: &str,
    opciones: &OpcionesConexionMqtt,
) -> Result<Vec<u8>, String> {
    if usuario.is_empty() && !clave.is_empty() {
        return Err("MQTT: no se puede especificar clave sin usuario".to_string());
    }
    let mut flags = 0u8;
    if opciones.sesion_limpia {
        flags |= 0x02;
    }
    if let Some(ref lwt) = opciones.lwt {
        if lwt.qos > 1 {
            return Err(format!(
                "QoS LWT MQTT no soportado: {} (solo se admite 0 o 1)",
                lwt.qos
            ));
        }
        flags |= 0x04;
        flags |= (lwt.qos & 0x03) << 3;
        if lwt.retenido {
            flags |= 0x20;
        }
    }
    if !usuario.is_empty() {
        flags |= 0x80;
    }
    if !clave.is_empty() {
        flags |= 0x40;
    }

    let lwt_len = opciones
        .lwt
        .as_ref()
        .map_or(0, |w| 4 + w.topico.len() + w.mensaje.len());
    let mut cuerpo =
        Vec::with_capacity(16 + cliente_id.len() + lwt_len + usuario.len() + clave.len());
    cuerpo.extend_from_slice(&[
        0x00,
        0x04,
        b'M',
        b'Q',
        b'T',
        b'T',
        0x04, // MQTT 3.1.1
        flags,
        (opciones.keepalive_seg >> 8) as u8,
        (opciones.keepalive_seg & 0xFF) as u8,
    ]);
    // Orden §3.1.3: Client Identifier -> Will Topic -> Will Message -> User Name -> Password
    escribir_texto_mqtt(&mut cuerpo, cliente_id)?;
    if let Some(ref lwt) = opciones.lwt {
        escribir_texto_mqtt(&mut cuerpo, &lwt.topico)?;
        escribir_texto_mqtt(&mut cuerpo, &lwt.mensaje)?;
    }
    if !usuario.is_empty() {
        escribir_texto_mqtt(&mut cuerpo, usuario)?;
    }
    if !clave.is_empty() {
        escribir_texto_mqtt(&mut cuerpo, clave)?;
    }

    construir_paquete(TIPO_CONNECT << 4, &cuerpo)
}

#[allow(clippy::too_many_arguments)]
fn abrir_y_autenticar_flujo(
    url: &str,
    es_tls: bool,
    host: &str,
    port: u16,
    cliente_id: &str,
    usuario: &str,
    clave: &str,
    opciones: &OpcionesConexionMqtt,
) -> Result<Flujo, String> {
    let tcp = conectar_tcp_con_timeout(host, port, url)?;
    let mut flujo = if es_tls {
        envolver_tls_cliente(host, tcp)?
    } else {
        let _ = tcp.set_nodelay(true);
        Flujo::Plano(tcp)
    };
    let _ = flujo.set_read_timeout(Some(DEFAULT_IO_TIMEOUT));
    let _ = flujo.set_write_timeout(Some(DEFAULT_IO_TIMEOUT));

    let pkt = construir_paquete_connect(cliente_id, usuario, clave, opciones)?;
    escribir_paquete(&mut flujo, &pkt)?;

    let (cab, resp) = leer_paquete(&mut flujo, None)?
        .ok_or_else(|| "timeout esperando CONNACK del servidor MQTT".to_string())?;
    if (cab >> 4) != TIPO_CONNACK || (cab & 0x0F) != 0 || resp.len() != 2 {
        return Err("respuesta CONNACK MQTT malformada".to_string());
    }
    validar_codigo_connack(resp[1])?;
    Ok(flujo)
}

fn enviar_suscripcion(
    cliente: &mut ClienteMqtt,
    id: i64,
    filtro_tema: &str,
    qos: u8,
) -> Result<(), String> {
    let pid = cliente.asignar_paquete_id();
    let mut cuerpo = Vec::with_capacity(5 + filtro_tema.len());
    cuerpo.extend_from_slice(&pid.to_be_bytes());
    escribir_texto_mqtt(&mut cuerpo, filtro_tema)?;
    cuerpo.push(qos);

    let pkt = construir_paquete((TIPO_SUBSCRIBE << 4) | 0x02, &cuerpo)?;
    cliente.enviar_paquete(id, &pkt)?;

    let ack = esperar_ack(cliente, id, TIPO_SUBACK, Some(pid), "SUBACK")?;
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
    Ok(())
}

pub fn parsear_opciones_mqtt_json(raw: &str) -> Result<OpcionesConexionMqtt, String> {
    let recortado = raw.trim();
    if recortado.is_empty() {
        return Ok(OpcionesConexionMqtt::default());
    }

    let mut parser = ParserOpcionesJson::nuevo(recortado);
    parser.saltar_espacios();
    parser.consumir_char('{', "las opciones MQTT deben ser un objeto JSON")?;
    parser.saltar_espacios();

    let mut opts = OpcionesConexionMqtt::default();
    let mut lwt_topico: Option<String> = None;
    let mut lwt_mensaje: Option<String> = None;
    let mut lwt_qos: Option<u8> = None;
    let mut lwt_retenido: Option<bool> = None;
    let mut claves_vistas = HashSet::new();

    if !parser.siguiente_es('}') {
        loop {
            parser.saltar_espacios();
            let clave = parser.leer_cadena()?;
            if !claves_vistas.insert(clave.clone()) {
                return Err(format!("opción MQTT duplicada en JSON: '{}'", clave));
            }
            parser.saltar_espacios();
            parser.consumir_char(':', "se esperaba ':' después de clave JSON en opciones MQTT")?;
            parser.saltar_espacios();

            match clave.as_str() {
                "keepalive_seg" => {
                    let v = parser.leer_entero("keepalive_seg")?;
                    if !(0..=i64::from(u16::MAX)).contains(&v) {
                        return Err(format!(
                            "keepalive_seg MQTT inválido: {} (debe estar en 0..=65535)",
                            v
                        ));
                    }
                    opts.keepalive_seg = v as u16;
                }
                "sesion_limpia" => {
                    opts.sesion_limpia = parser.leer_booleano("sesion_limpia")?;
                }
                "lwt_topico" => {
                    let topico = parser.leer_cadena()?;
                    if topico.trim().is_empty() || topico.contains('+') || topico.contains('#') {
                        return Err(format!(
                            "lwt_topico MQTT inválido: '{}' (debe ser no vacío y sin comodines +/#)",
                            topico
                        ));
                    }
                    lwt_topico = Some(topico);
                }
                "lwt_mensaje" => {
                    lwt_mensaje = Some(parser.leer_cadena()?);
                }
                "lwt_qos" => {
                    let q = parser.leer_entero("lwt_qos")?;
                    if !(0..=1).contains(&q) {
                        return Err(format!(
                            "lwt_qos MQTT no soportado: {} (solo se admite 0 o 1)",
                            q
                        ));
                    }
                    lwt_qos = Some(q as u8);
                }
                "lwt_retenido" => {
                    lwt_retenido = Some(parser.leer_booleano("lwt_retenido")?);
                }
                otro => {
                    return Err(format!("opción MQTT desconocida en JSON: '{}'", otro));
                }
            }

            parser.saltar_espacios();
            if parser.intentar_char(',') {
                continue;
            }
            break;
        }
    }

    parser.saltar_espacios();
    parser.consumir_char('}', "se esperaba '}' al final de las opciones MQTT JSON")?;
    parser.saltar_espacios();
    if !parser.terminado() {
        return Err("contenido extra inesperado tras objeto JSON de opciones MQTT".to_string());
    }

    if let Some(topico) = lwt_topico {
        opts.lwt = Some(LwtMqtt {
            topico,
            mensaje: lwt_mensaje.unwrap_or_default(),
            qos: lwt_qos.unwrap_or(0),
            retenido: lwt_retenido.unwrap_or(false),
        });
    } else if lwt_mensaje.is_some() || lwt_qos.is_some() || lwt_retenido.is_some() {
        return Err(
            "opciones LWT (lwt_mensaje/lwt_qos/lwt_retenido) requieren especificar 'lwt_topico' no vacío"
                .to_string(),
        );
    }

    Ok(opts)
}

struct ParserOpcionesJson<'a> {
    bytes: &'a [u8],
    src: &'a str,
    pos: usize,
}

impl<'a> ParserOpcionesJson<'a> {
    fn nuevo(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            src,
            pos: 0,
        }
    }

    fn terminado(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn saltar_espacios(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn siguiente_es(&self, c: char) -> bool {
        self.src[self.pos..].starts_with(c)
    }

    fn intentar_char(&mut self, c: char) -> bool {
        if self.siguiente_es(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn consumir_char(&mut self, esperado: char, msg: &str) -> Result<(), String> {
        if self.intentar_char(esperado) {
            Ok(())
        } else {
            Err(msg.to_string())
        }
    }

    fn leer_booleano(&mut self, campo: &str) -> Result<bool, String> {
        if self.src[self.pos..].starts_with("true") {
            self.pos += 4;
            Ok(true)
        } else if self.src[self.pos..].starts_with("false") {
            self.pos += 5;
            Ok(false)
        } else {
            Err(format!("se esperaba un booleano JSON para '{}'", campo))
        }
    }

    fn leer_entero(&mut self, campo: &str) -> Result<i64, String> {
        let inicio = self.pos;
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'-' {
            self.pos += 1;
        }
        let digitos_inicio = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == digitos_inicio {
            return Err(format!("se esperaba un entero JSON para '{}'", campo));
        }
        if self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b'.' | b'e' | b'E')
        {
            return Err(format!(
                "se esperaba un entero sin decimales para '{}'",
                campo
            ));
        }
        self.src[inicio..self.pos]
            .parse::<i64>()
            .map_err(|_| format!("entero fuera de rango para '{}'", campo))
    }

    fn leer_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("escape \\u incompleto en JSON de opciones MQTT".to_string());
        }
        let hex = &self.src[self.pos..self.pos + 4];
        self.pos += 4;
        u16::from_str_radix(hex, 16)
            .map_err(|_| format!("escape \\u inválida en JSON: '\\u{}'", hex))
    }

    fn leer_cadena(&mut self) -> Result<String, String> {
        self.consumir_char('"', "se esperaba cadena JSON entre comillas dobles")?;
        let mut out = String::new();
        while !self.terminado() {
            let resto = &self.src[self.pos..];
            let Some(ch) = resto.chars().next() else {
                break;
            };
            self.pos += ch.len_utf8();
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.src[self.pos..]
                        .chars()
                        .next()
                        .ok_or_else(|| "escape incompleto en cadena JSON".to_string())?;
                    self.pos += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let u1 = self.leer_hex4()?;
                            if (0xD800..=0xDBFF).contains(&u1) {
                                if !self.src[self.pos..].starts_with("\\u") {
                                    return Err("par subrogado \\u inválido en JSON".to_string());
                                }
                                self.pos += 2;
                                let u2 = self.leer_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&u2) {
                                    return Err("par subrogado \\u inválido en JSON".to_string());
                                }
                                let code = 0x10000
                                    + (((u32::from(u1) - 0xD800) << 10)
                                        | (u32::from(u2) - 0xDC00));
                                let dec = char::from_u32(code).ok_or_else(|| {
                                    "punto de código Unicode inválido en JSON".to_string()
                                })?;
                                out.push(dec);
                            } else {
                                let dec = char::from_u32(u32::from(u1)).ok_or_else(|| {
                                    "punto de código Unicode inválido en JSON".to_string()
                                })?;
                                out.push(dec);
                            }
                        }
                        otro => {
                            return Err(format!("escape JSON inválido: '\\{}'", otro));
                        }
                    }
                }
                c if (c as u32) < 0x20 => {
                    return Err("carácter de control sin escapar en cadena JSON".to_string());
                }
                c => out.push(c),
            }
        }
        Err("cadena JSON sin cerrar en opciones MQTT".to_string())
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
    id: i64,
    tipo_esperado: u8,
    id_esperado: Option<u16>,
    nombre_paquete: &str,
) -> Result<Vec<u8>, String> {
    loop {
        let (cab, cuerpo) = cliente
            .leer_paquete_actualizado(id, None)?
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
                let msg = cliente.procesar_publish(cab, &cuerpo)?;
                encolar_mensaje(&mut cliente.cola, msg)?;
            }
            TIPO_PINGRESP => {
                if (cab & 0x0F) != 0 || !cuerpo.is_empty() {
                    return Err("paquete PINGRESP MQTT malformado".to_string());
                }
                cliente.esperando_pingresp = None;
                continue;
            }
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

    #[test]
    fn test_connect_lwt_bytes_exactos() {
        let json = r#"{
            "keepalive_seg": 120,
            "sesion_limpia": false,
            "lwt_topico": "estado/gw",
            "lwt_mensaje": "offline",
            "lwt_qos": 1,
            "lwt_retenido": true
        }"#;
        let opts = parsear_opciones_mqtt_json(json).expect("parsear opciones LWT");
        assert_eq!(opts.keepalive_seg, 120);
        assert!(!opts.sesion_limpia);
        assert_eq!(
            opts.lwt,
            Some(LwtMqtt {
                topico: "estado/gw".to_string(),
                mensaje: "offline".to_string(),
                qos: 1,
                retenido: true,
            })
        );

        let pkt = construir_paquete_connect("cli-lwt", "usr", "pw", &opts)
            .expect("construir CONNECT con LWT");

        // Orden estricto §3.1.3:
        // Protocol Name (MQTT) + Level (4) + Flags (0xEC) + KeepAlive (120 = 0x0078)
        // + ClientID ("cli-lwt") + WillTopic ("estado/gw") + WillMsg ("offline")
        // + User ("usr") + Password ("pw")
        let mut cuerpo_esperado = vec![
            0x00, 0x04, b'M', b'Q', b'T', b'T', // Protocol Name
            0x04, // Protocol Level 3.1.1
            0xEC, // Connect Flags: User(1), Pass(1), WillRetain(1), WillQoS(01), WillFlag(1), CleanSession(0), Res(0)
            0x00, 0x78, // Keep Alive = 120s BE
        ];
        cuerpo_esperado.extend_from_slice(&[0x00, 0x07]);
        cuerpo_esperado.extend_from_slice(b"cli-lwt");
        cuerpo_esperado.extend_from_slice(&[0x00, 0x09]);
        cuerpo_esperado.extend_from_slice(b"estado/gw");
        cuerpo_esperado.extend_from_slice(&[0x00, 0x07]);
        cuerpo_esperado.extend_from_slice(b"offline");
        cuerpo_esperado.extend_from_slice(&[0x00, 0x03]);
        cuerpo_esperado.extend_from_slice(b"usr");
        cuerpo_esperado.extend_from_slice(&[0x00, 0x02]);
        cuerpo_esperado.extend_from_slice(b"pw");

        let mut pkt_esperado = vec![0x10, cuerpo_esperado.len() as u8];
        pkt_esperado.extend_from_slice(&cuerpo_esperado);
        assert_eq!(pkt, pkt_esperado);

        // Verificar Clean Session=1, LWT QoS=0, Retain=0 y mensaje por defecto ""
        let opts_min =
            parsear_opciones_mqtt_json(r#"{"lwt_topico":"gw/caido"}"#).expect("LWT mínimo");
        assert_eq!(opts_min.keepalive_seg, 60);
        assert!(opts_min.sesion_limpia);
        let pkt_min =
            construir_paquete_connect("c1", "", "", &opts_min).expect("CONNECT LWT mínimo");
        // Byte 9 del paquete (cabecera fija 2 bytes + 7 bytes antes de flags): Connect Flags = 0x06 (WillFlag + CleanSession)
        assert_eq!(pkt_min[9], 0x06);
        assert_eq!(&pkt_min[10..12], &[0x00, 0x3C]); // 60s BE
        assert_eq!(&pkt_min[12..], b"\x00\x02c1\x00\x08gw/caido\x00\x00");

        // "" y "{}" devuelven defaults
        assert_eq!(
            parsear_opciones_mqtt_json("").unwrap(),
            OpcionesConexionMqtt::default()
        );
        assert_eq!(
            parsear_opciones_mqtt_json("  { }  ").unwrap(),
            OpcionesConexionMqtt::default()
        );
    }

    #[test]
    fn test_opciones_mqtt_json_invalido_rechazado() {
        let casos_invalidos = [
            r#"{"lwt_qos": 2, "lwt_topico": "a/b"}"#,
            r#"{"lwt_qos": -1, "lwt_topico": "a/b"}"#,
            r#"{"keepalive_seg": 70000}"#,
            r#"{"keepalive_seg": -1}"#,
            r#"{"lwt_mensaje": "sin topico"}"#,
            r#"{"lwt_qos": 1}"#,
            r#"{"lwt_retenido": true}"#,
            r#"{"lwt_topico": ""}"#,
            r#"{"lwt_topico": "sensores/+"}"#,
            r#"{"lwt_topico": "sensores/#"}"#,
            r#"{"desconocida": 1}"#,
            r#"{"sesion_limpia": "true"}"#,
            r#"{"keepalive_seg": 10.5}"#,
            r#"{"keepalive_seg": 10, "keepalive_seg": 20}"#,
            r#"[]"#,
            r#"{"keepalive_seg": 10"#,
        ];

        for raw in casos_invalidos {
            assert!(
                parsear_opciones_mqtt_json(raw).is_err(),
                "debió rechazar opciones inválidas: {}",
                raw
            );
        }

        let mut gestor = GestorMqtt::default();
        let err = gestor
            .conectar_opciones(
                "mqtt://127.0.0.1:1883",
                "c",
                "",
                "",
                r#"{"lwt_qos": 2, "lwt_topico": "a/b"}"#,
                &["127.0.0.1".to_string()],
            )
            .expect_err("conectar_opciones debe rechazar opciones inválidas");
        assert!(err.contains("lwt_qos"), "err: {}", err);
    }

    #[test]
    fn test_keepalive_automatico_pingreq_pingresp_en_recibir() {
        // Caso 1: PINGREQ enviado al 75% de keepalive_seg=1 (750ms), PINGRESP consumido y PUBLISH entregado
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock ka");
        let port = listener.local_addr().unwrap().port();

        let h = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (cab, body) = mock_leer_paquete(&mut s);
            assert_eq!(cab, 0x10);
            assert_eq!(body[7], 0x02); // Clean Session
            assert_eq!(&body[8..10], &[0x00, 0x01]); // keepalive = 1s
            mock_enviar_paquete(&mut s, 0x20, &[0x00, 0x00]);

            let (cab_ping, body_ping) = mock_leer_paquete(&mut s);
            assert_eq!(cab_ping, 0xC0);
            assert!(body_ping.is_empty());
            mock_enviar_paquete(&mut s, 0xD0, &[]);

            thread::sleep(Duration::from_millis(80));
            let mut pub_body = Vec::new();
            escribir_texto_mqtt(&mut pub_body, "sensor/ka").unwrap();
            pub_body.extend_from_slice(b"latido-ok");
            mock_enviar_paquete(&mut s, 0x30, &pub_body);

            let (cab_disc, _) = mock_leer_paquete(&mut s);
            assert_eq!(cab_disc, 0xE0);
        });

        let permitidos = vec!["127.0.0.1".to_string()];
        let mut gestor = GestorMqtt::default();
        let id = gestor
            .conectar_opciones(
                &format!("mqtt://127.0.0.1:{}", port),
                "c-ka",
                "",
                "",
                r#"{"keepalive_seg": 1}"#,
                &permitidos,
            )
            .expect("conectar keepalive");

        let recibido = gestor
            .recibir(id, 2500)
            .expect("recibir con keepalive")
            .expect("PUBLISH tras PINGRESP");
        assert!(recibido.contains("latido-ok"), "recibido: {}", recibido);
        assert!(gestor.cerrar(id));
        h.join().unwrap();

        // Caso 2: broker cierra socket al recibir PINGREQ -> propagar desconexión limpia
        let listener2 = TcpListener::bind("127.0.0.1:0").expect("bind mock ka drop");
        let port2 = listener2.local_addr().unwrap().port();
        let h2 = thread::spawn(move || {
            let (mut s, _) = listener2.accept().unwrap();
            let _ = mock_leer_paquete(&mut s);
            mock_enviar_paquete(&mut s, 0x20, &[0x00, 0x00]);
            let (cab_ping, _) = mock_leer_paquete(&mut s);
            assert_eq!(cab_ping, 0xC0);
            let _ = s.shutdown(Shutdown::Both);
        });

        let id2 = gestor
            .conectar_opciones(
                &format!("mqtt://127.0.0.1:{}", port2),
                "c-ka-drop",
                "",
                "",
                r#"{"keepalive_seg": 1}"#,
                &permitidos,
            )
            .expect("conectar ka drop");
        let err_ka = gestor
            .recibir(id2, 2500)
            .expect_err("corte tras PINGREQ debe reportar error de desconexión");
        assert!(err_ka.contains("cerrada"), "err: {}", err_ka);
        assert!(gestor.cerrar(id2));
        h2.join().unwrap();
    }

    #[test]
    fn test_reconectar_con_estado_y_reintentos() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock reconn");
        let port = listener.local_addr().unwrap().port();

        let h = thread::spawn(move || {
            // Conexión 1: CONNECT con LWT + 3 SUBSCRIBE + 1 UNSUBSCRIBE + corte abrupto
            let (mut s1, _) = listener.accept().unwrap();
            let (cab1, body1) = mock_leer_paquete(&mut s1);
            assert_eq!(cab1, 0x10);
            assert_eq!(body1[7], 0x2C); // WillRetain(0x20) + WillQoS1(0x08) + WillFlag(0x04), CleanSession=0
            mock_enviar_paquete(&mut s1, 0x20, &[0x00, 0x00]);

            for expected in [("t/uno", 0u8), ("t/dos", 1u8), ("t/quitar", 0u8)] {
                let (cab_s, body_s) = mock_leer_paquete(&mut s1);
                assert_eq!(cab_s, 0x82);
                let mut pos = 2;
                assert_eq!(leer_texto_mqtt(&body_s, &mut pos).unwrap(), expected.0);
                assert_eq!(body_s[pos], expected.1);
                mock_enviar_paquete(&mut s1, 0x90, &[body_s[0], body_s[1], expected.1]);
            }

            let (cab_u, body_u) = mock_leer_paquete(&mut s1);
            assert_eq!(cab_u, 0xA2);
            let mut pos_u = 2;
            assert_eq!(leer_texto_mqtt(&body_u, &mut pos_u).unwrap(), "t/quitar");
            mock_enviar_paquete(&mut s1, 0xB0, &body_u[0..2]);

            // Corte simulado desde el broker
            let _ = s1.shutdown(Shutdown::Both);
            drop(s1);

            // Conexión 2: fallo transitorio (broker cierra antes de enviar CONNACK)
            let (s2, _) = listener.accept().unwrap();
            let _ = s2.shutdown(Shutdown::Both);
            drop(s2);

            // Conexión 3: recuperación limpia -> CONNECT + re-suscripción t/uno y t/dos + PUBLISH
            let (mut s3, _) = listener.accept().unwrap();
            let (cab3, body3) = mock_leer_paquete(&mut s3);
            assert_eq!(cab3, 0x10);
            assert_eq!(body3, body1, "CONNECT al reconectar debe preservar LWT/opciones");
            mock_enviar_paquete(&mut s3, 0x20, &[0x00, 0x00]);

            for expected in [("t/uno", 0u8), ("t/dos", 1u8)] {
                let (cab_s, body_s) = mock_leer_paquete(&mut s3);
                assert_eq!(cab_s, 0x82);
                let mut pos = 2;
                assert_eq!(leer_texto_mqtt(&body_s, &mut pos).unwrap(), expected.0);
                assert_eq!(body_s[pos], expected.1);
                mock_enviar_paquete(&mut s3, 0x90, &[body_s[0], body_s[1], expected.1]);
            }

            let mut pub_body = Vec::new();
            escribir_texto_mqtt(&mut pub_body, "t/dos").unwrap();
            pub_body.extend_from_slice(b"post-reconectar");
            mock_enviar_paquete(&mut s3, 0x30, &pub_body);

            let (cab_disc, _) = mock_leer_paquete(&mut s3);
            assert_eq!(cab_disc, 0xE0);
        });

        let permitidos = vec!["127.0.0.1".to_string()];
        let mut gestor = GestorMqtt::default();
        let id = gestor
            .conectar_opciones(
                &format!("mqtt://127.0.0.1:{}", port),
                "cli-reconn",
                "",
                "",
                r#"{"keepalive_seg": 30, "sesion_limpia": false, "lwt_topico": "estado/cli", "lwt_mensaje": "offline", "lwt_qos": 1, "lwt_retenido": true}"#,
                &permitidos,
            )
            .expect("conectar inicial");

        assert!(gestor.suscribir(id, "t/uno", 0).unwrap());
        assert!(gestor.suscribir(id, "t/dos", 1).unwrap());
        assert!(gestor.suscribir(id, "t/quitar", 0).unwrap());
        assert!(gestor.desuscribir(id, "t/quitar").unwrap());

        // Detectar corte desde el broker
        assert!(gestor.recibir(id, 500).is_err());

        // Violación de allowlist al reconectar debe dar Err
        let err_pol = gestor
            .reconectar(id, &["otro.broker".to_string()])
            .expect_err("violación de allowlist al reconectar debe dar error");
        assert!(!err_pol.is_empty());

        // Primer reintento: broker aún no responde -> false, pero conserva sesión y suscripciones
        assert!(!gestor.reconectar(id, &permitidos).unwrap());

        // Segundo reintento: broker disponible -> true + re-suscripciones automáticas
        assert!(gestor.reconectar(id, &permitidos).unwrap());

        let msg = gestor
            .recibir(id, 1000)
            .expect("recibir post-reconectar")
            .expect("mensaje en tópico re-suscrito");
        assert!(msg.contains("post-reconectar"), "msg: {}", msg);

        assert!(gestor.cerrar(id));
        // Reconectar una sesión cerrada explícitamente debe devolver Err
        assert!(gestor.reconectar(id, &permitidos).is_err());
        h.join().unwrap();

        // Verificar fallo ECONNREFUSED directo al reconectar contra puerto cerrado
        let listener_cerrado = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto_cerrado = listener_cerrado.local_addr().unwrap().port();
        let h_cerrado = thread::spawn(move || {
            let (mut s, _) = listener_cerrado.accept().unwrap();
            let _ = mock_leer_paquete(&mut s);
            mock_enviar_paquete(&mut s, 0x20, &[0x00, 0x00]);
            drop(s);
            drop(listener_cerrado);
        });
        let id_c = gestor
            .conectar(
                &format!("mqtt://127.0.0.1:{}", puerto_cerrado),
                "cli-cerrado",
                "",
                "",
                &permitidos,
            )
            .unwrap();
        h_cerrado.join().unwrap();
        assert!(!gestor.reconectar(id_c, &permitidos).unwrap());
        assert!(gestor.cerrar(id_c));
    }
}
