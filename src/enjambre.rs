#![allow(dead_code)]

use crate::ast::Capacidades;
use crate::caja_negra::SnapshotMemoria;
use ring::hmac;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIA_SWARM: &[u8; 10] = b"LUXSWARM01";
const MAX_TAMANO_PAQUETE: usize = 32 * 1024 * 1024; // 32 MiB

#[derive(Debug, Clone)]
pub struct PaqueteMigracion {
    pub programa: String,
    pub origen: String,
    pub timestamp_ms: u64,
    pub wasm_bytes: Vec<u8>,
    pub permisos: String,
    pub args: Vec<String>,
    pub estado_persistente: Vec<(String, String)>,
    pub snapshot_memoria: Option<SnapshotMemoria>,
}

impl PaqueteMigracion {
    pub fn nuevo(
        programa: impl Into<String>,
        origen: impl Into<String>,
        wasm_bytes: Vec<u8>,
        caps: &Capacidades,
        args: Vec<String>,
        estado_persistente: Vec<(String, String)>,
        snapshot_memoria: Option<SnapshotMemoria>,
    ) -> Self {
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            programa: programa.into(),
            origen: origen.into(),
            timestamp_ms,
            wasm_bytes,
            permisos: caps.serializar_permisos(),
            args,
            estado_persistente,
            snapshot_memoria,
        }
    }

    pub fn capacidades(&self) -> Capacidades {
        Capacidades::desde_permisos(Some(&self.permisos))
    }

    pub fn serializar_firmado(&self, clave: &str) -> Result<Vec<u8>, String> {
        if clave.is_empty() {
            return Err("la clave de autenticación del enjambre no puede estar vacía".to_string());
        }
        let mut payload = Vec::new();
        payload.extend_from_slice(MAGIA_SWARM);
        w_str(&mut payload, &self.programa);
        w_str(&mut payload, &self.origen);
        payload.extend_from_slice(&self.timestamp_ms.to_le_bytes());
        w_bytes(&mut payload, &self.wasm_bytes);
        w_str(&mut payload, &self.permisos);
        w_vec_str(&mut payload, &self.args);

        w_u32(&mut payload, self.estado_persistente.len() as u32);
        for (k, v) in &self.estado_persistente {
            w_str(&mut payload, k);
            w_str(&mut payload, v);
        }

        match &self.snapshot_memoria {
            None => payload.push(0),
            Some(snap) => {
                payload.push(1);
                w_u32(&mut payload, snap.paso);
                w_u32(&mut payload, snap.heap_ptr);
                w_u32(&mut payload, snap.paginas_wasm);
                w_str(&mut payload, &snap.sha256_hex);
                w_bytes(&mut payload, &snap.datos_activos);
            }
        }

        let key = hmac::Key::new(hmac::HMAC_SHA256, clave.as_bytes());
        let tag = hmac::sign(&key, &payload);
        payload.extend_from_slice(tag.as_ref());
        Ok(payload)
    }

    pub fn deserializar_verificado(datos: &[u8], clave: &str) -> Result<Self, String> {
        if clave.is_empty() {
            return Err("la clave de autenticación del enjambre no puede estar vacía".to_string());
        }
        if datos.len() < MAGIA_SWARM.len() + 32 {
            return Err("paquete de migración demasiado corto".to_string());
        }
        let split = datos.len() - 32;
        let (payload, tag) = datos.split_at(split);

        let key = hmac::Key::new(hmac::HMAC_SHA256, clave.as_bytes());
        hmac::verify(&key, payload, tag).map_err(|_| {
            "firma HMAC-SHA256 inválida: clave incorrecta o paquete manipulado".to_string()
        })?;

        if &payload[..MAGIA_SWARM.len()] != MAGIA_SWARM {
            return Err("cabecera de protocolo Enjambre inválida".to_string());
        }

        let mut c = Cursor {
            data: payload,
            pos: MAGIA_SWARM.len(),
        };
        let programa = c.r_str()?;
        let origen = c.r_str()?;
        let timestamp_ms = c.r_u64()?;
        const VENTANA_REPLAY_MS: u64 = 60_000;
        let ahora_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if ahora_ms.abs_diff(timestamp_ms) > VENTANA_REPLAY_MS {
            return Err("paquete de migración expirado o fuera de ventana de tiempo (±60s)".to_string());
        }
        {
            static NONCES_VISTOS: std::sync::OnceLock<
                std::sync::Mutex<std::collections::HashMap<[u8; 32], u64>>,
            > = std::sync::OnceLock::new();
            let cache = NONCES_VISTOS.get_or_init(|| {
                std::sync::Mutex::new(std::collections::HashMap::new())
            });
            let mut mapa = cache.lock().unwrap_or_else(|p| p.into_inner());
            mapa.retain(|_, ts| ahora_ms.abs_diff(*ts) <= VENTANA_REPLAY_MS);
            let mut firma_arr = [0u8; 32];
            firma_arr.copy_from_slice(tag);
            if mapa.contains_key(&firma_arr) {
                return Err("ataque de repetición (replay) detectado en migración Enjambre".to_string());
            }
            mapa.insert(firma_arr, timestamp_ms);
        }
        let wasm_bytes = c.r_bytes()?;
        let permisos = c.r_str()?;
        let args = c.r_vec_str()?;

        let n_est = c.r_u32()? as usize;
        let mut estado_persistente = Vec::with_capacity(n_est);
        for _ in 0..n_est {
            estado_persistente.push((c.r_str()?, c.r_str()?));
        }

        let snapshot_memoria = match c.r_u8()? {
            0 => None,
            1 => {
                let paso = c.r_u32()?;
                let heap_ptr = c.r_u32()?;
                let paginas_wasm = c.r_u32()?;
                let sha256_hex = c.r_str()?;
                let datos_activos = c.r_bytes()?;
                let snap = SnapshotMemoria {
                    paso,
                    heap_ptr,
                    paginas_wasm,
                    sha256_hex,
                    datos_activos,
                };
                if !snap.verificar_integridad() {
                    return Err(
                        "snapshot de memoria WASM corrupto (falló verificación SHA-256)"
                            .to_string(),
                    );
                }
                Some(snap)
            }
            t => return Err(format!("marcador de snapshot inválido: {}", t)),
        };

        Ok(Self {
            programa,
            origen,
            timestamp_ms,
            wasm_bytes,
            permisos,
            args,
            estado_persistente,
            snapshot_memoria,
        })
    }
}

pub fn enviar_migracion(
    destino: &str,
    clave: &str,
    paquete: &PaqueteMigracion,
) -> Result<String, String> {
    let firmado = paquete.serializar_firmado(clave)?;
    if firmado.len() > MAX_TAMANO_PAQUETE {
        return Err(format!(
            "paquete de migración excede el límite ({} > {} bytes)",
            firmado.len(),
            MAX_TAMANO_PAQUETE
        ));
    }

    let addr = destino
        .to_socket_addrs()
        .map_err(|e| format!("no se pudo resolver destino '{}': {}", destino, e))?
        .next()
        .ok_or_else(|| format!("destino '{}' sin direcciones resolubles", destino))?;

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .map_err(|e| format!("error conectando al nodo '{}': {}", destino, e))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let len_bytes = (firmado.len() as u32).to_le_bytes();
    stream
        .write_all(&len_bytes)
        .and_then(|_| stream.write_all(&firmado))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("error enviando estado al nodo '{}': {}", destino, e))?;

    let mut resp = String::new();
    let _ = stream.read_to_string(&mut resp);
    let linea = resp.trim();
    if let Some(ok_msg) = linea.strip_prefix("OK:") {
        Ok(ok_msg.to_string())
    } else if let Some(err_msg) = linea.strip_prefix("ERR:") {
        Err(format!("nodo remoto rechazó la migración: {}", err_msg))
    } else if linea.is_empty() {
        Err("el nodo remoto cerró la conexión sin confirmar".to_string())
    } else {
        Ok(linea.to_string())
    }
}

pub fn recibir_migracion(
    stream: &mut TcpStream,
    clave: &str,
) -> Result<PaqueteMigracion, String> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("error leyendo tamaño de paquete: {}", e))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_TAMANO_PAQUETE {
        return Err(format!("tamaño de paquete de migración inválido: {} bytes", len));
    }

    let mut datos = vec![0u8; len];
    stream
        .read_exact(&mut datos)
        .map_err(|e| format!("error leyendo cuerpo de migración: {}", e))?;

    PaqueteMigracion::deserializar_verificado(&datos, clave)
}

pub fn responder_nodo(stream: &mut TcpStream, ok: bool, mensaje: &str) {
    let pref = if ok { "OK:" } else { "ERR:" };
    let limpia = mensaje.replace(['\r', '\n'], " ");
    let _ = stream.write_all(format!("{}{}\n", pref, limpia).as_bytes());
    let _ = stream.flush();
}

fn w_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn w_bytes(out: &mut Vec<u8>, b: &[u8]) {
    w_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

fn w_str(out: &mut Vec<u8>, s: &str) {
    w_bytes(out, s.as_bytes());
}

fn w_vec_str(out: &mut Vec<u8>, v: &[String]) {
    w_u32(out, v.len() as u32);
    for s in v {
        w_str(out, s);
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn r_u8(&mut self) -> Result<u8, String> {
        if self.pos >= self.data.len() {
            return Err("EOF inesperado leyendo paquete Enjambre".to_string());
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn r_u32(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.data.len() {
            return Err("EOF inesperado leyendo u32 en paquete Enjambre".to_string());
        }
        let v = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }

    fn r_u64(&mut self) -> Result<u64, String> {
        if self.pos + 8 > self.data.len() {
            return Err("EOF inesperado leyendo u64 en paquete Enjambre".to_string());
        }
        let v = u64::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
            self.data[self.pos + 4],
            self.data[self.pos + 5],
            self.data[self.pos + 6],
            self.data[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(v)
    }

    fn r_bytes(&mut self) -> Result<Vec<u8>, String> {
        let len = self.r_u32()? as usize;
        if self.pos + len > self.data.len() {
            return Err("EOF inesperado leyendo bloque binario en paquete Enjambre".to_string());
        }
        let out = self.data[self.pos..self.pos + len].to_vec();
        self.pos += len;
        Ok(out)
    }

    fn r_str(&mut self) -> Result<String, String> {
        let b = self.r_bytes()?;
        String::from_utf8(b).map_err(|_| "UTF-8 inválido en paquete Enjambre".to_string())
    }

    fn r_vec_str(&mut self) -> Result<Vec<String>, String> {
        let n = self.r_u32()? as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.r_str()?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_paquete_enjambre_y_rechazo_hmac() {
        let mut caps = Capacidades { consola: true, estado: true, ..Default::default() };
        caps.agregar_red(Some("127.0.0.1:9000"));

        let mem = vec![0xABu8; 65536];
        let snap = SnapshotMemoria::capturar(7, &mem, 4096);
        let paq = PaqueteMigracion::nuevo(
            "api.lux",
            "vps-origen",
            vec![0x00, 0x61, 0x73, 0x6d],
            &caps,
            vec!["--prod".to_string()],
            vec![
                ("jwt".to_string(), "aaa.bbb.ccc".to_string()),
                ("usuario".to_string(), "lesly".to_string()),
            ],
            Some(snap),
        );

        let firmado = paq
            .serializar_firmado("secreto-cluster-2026")
            .expect("firmar paquete");

        // Verificación exitosa con la clave correcta
        let rec = PaqueteMigracion::deserializar_verificado(&firmado, "secreto-cluster-2026")
            .expect("verificar paquete");
        assert_eq!(rec.programa, "api.lux");
        assert_eq!(rec.estado_persistente.len(), 2);
        assert!(rec.snapshot_memoria.as_ref().unwrap().verificar_integridad());
        assert!(rec.capacidades().estado);

        // Rechazo con clave incorrecta
        let err_clave = PaqueteMigracion::deserializar_verificado(&firmado, "otra-clave")
            .unwrap_err();
        assert!(err_clave.contains("HMAC-SHA256"), "err={}", err_clave);

        // Rechazo si se altera un solo byte del payload
        let mut alterado = firmado.clone();
        alterado[15] ^= 0xFF;
        let err_tamper =
            PaqueteMigracion::deserializar_verificado(&alterado, "secreto-cluster-2026")
                .unwrap_err();
        assert!(err_tamper.contains("HMAC-SHA256"), "err={}", err_tamper);
    }

    #[test]
    fn test_v31_enjambre_rechaza_replay_y_expirado() {
        let caps = Capacidades { consola: true, ..Default::default() };
        let mut p = PaqueteMigracion::nuevo("app.lux", "nodo-a", vec![0, 97, 115, 109], &caps, vec![], vec![], None);
        let firmado = p.serializar_firmado("clave-secreta-31").expect("firmar");
        assert!(PaqueteMigracion::deserializar_verificado(&firmado, "clave-secreta-31").is_ok());
        // Segundo intento con el mismo paquete debe ser bloqueado como replay
        let err_rep = PaqueteMigracion::deserializar_verificado(&firmado, "clave-secreta-31").unwrap_err();
        assert!(err_rep.contains("replay"), "err={}", err_rep);

        // Paquete con timestamp viejo (> 60s) debe ser rechazado
        p.timestamp_ms = p.timestamp_ms.saturating_sub(120_000);
        let viejo = p.serializar_firmado("clave-secreta-31").expect("firmar viejo");
        let err_exp = PaqueteMigracion::deserializar_verificado(&viejo, "clave-secreta-31").unwrap_err();
        assert!(err_exp.contains("expirado"), "err={}", err_exp);
    }
}
