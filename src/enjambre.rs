#![allow(dead_code)]

use crate::ast::Capacidades;
use crate::caja_negra::SnapshotMemoria;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::digest;
use ring::rand::{SecureRandom, SystemRandom};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAGIA_SWARM: &[u8; 10] = b"LUXSWARM02";
const VENTANA_REPLAY_MS: u64 = 60_000;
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

    fn derivar_clave_aead(clave: &str) -> Result<LessSafeKey, String> {
        if clave.is_empty() {
            return Err("la clave de autenticación del enjambre no puede estar vacía".to_string());
        }
        let mut material = Vec::with_capacity(13 + clave.len());
        material.extend_from_slice(b"lux-swarm-v2:");
        material.extend_from_slice(clave.as_bytes());
        let hash = digest::digest(&digest::SHA256, &material);
        let unbound = UnboundKey::new(&CHACHA20_POLY1305, hash.as_ref())
            .map_err(|_| "error inicializando clave AEAD ChaCha20-Poly1305".to_string())?;
        Ok(LessSafeKey::new(unbound))
    }

    pub fn serializar_firmado(&self, clave: &str) -> Result<Vec<u8>, String> {
        let key = Self::derivar_clave_aead(clave)?;
        let rng = SystemRandom::new();
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rng.fill(&mut nonce_bytes)
            .map_err(|_| "error generando nonce criptográfico".to_string())?;
        let mut id_migracion = [0u8; 16];
        rng.fill(&mut id_migracion)
            .map_err(|_| "error generando identificador único de migración".to_string())?;

        let mut payload = Vec::new();
        payload.extend_from_slice(&id_migracion);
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

        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        key.seal_in_place_append_tag(nonce, Aad::from(MAGIA_SWARM), &mut payload)
            .map_err(|_| "error cifrando paquete Enjambre con AEAD ChaCha20-Poly1305".to_string())?;

        let mut salida = Vec::with_capacity(MAGIA_SWARM.len() + NONCE_LEN + payload.len());
        salida.extend_from_slice(MAGIA_SWARM);
        salida.extend_from_slice(&nonce_bytes);
        salida.extend_from_slice(&payload);
        Ok(salida)
    }

    pub fn deserializar_verificado(datos: &[u8], clave: &str) -> Result<Self, String> {
        let ruta_default = std::env::temp_dir().join("lux_enjambre_nonces_v32.log");
        Self::deserializar_verificado_con_almacen(datos, clave, Some(&ruta_default), true)
    }

    pub(crate) fn deserializar_verificado_con_almacen(
        datos: &[u8],
        clave: &str,
        ruta_almacen: Option<&std::path::Path>,
        usar_cache_memoria: bool,
    ) -> Result<Self, String> {
        let key = Self::derivar_clave_aead(clave)?;
        let min_len = MAGIA_SWARM.len() + NONCE_LEN + CHACHA20_POLY1305.tag_len();
        if datos.len() < min_len {
            return Err("paquete de migración demasiado corto".to_string());
        }
        if &datos[..MAGIA_SWARM.len()] != MAGIA_SWARM {
            return Err("cabecera de protocolo Enjambre inválida".to_string());
        }

        let mut nonce_bytes = [0u8; NONCE_LEN];
        nonce_bytes.copy_from_slice(&datos[MAGIA_SWARM.len()..MAGIA_SWARM.len() + NONCE_LEN]);
        let mut cuerpo = datos[MAGIA_SWARM.len() + NONCE_LEN..].to_vec();

        let huella_digest = digest::digest(&digest::SHA256, &datos[MAGIA_SWARM.len()..]);
        let mut huella = [0u8; 32];
        huella.copy_from_slice(huella_digest.as_ref());

        let plaintext = key
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(MAGIA_SWARM),
                &mut cuerpo,
            )
            .map_err(|_| {
                "autenticación AEAD ChaCha20-Poly1305 inválida: clave incorrecta o paquete manipulado"
                    .to_string()
            })?;

        if plaintext.len() < 16 {
            return Err("paquete Enjambre truncado (falta identificador de migración)".to_string());
        }
        let mut c = Cursor {
            data: plaintext,
            pos: 16,
        };
        let programa = c.r_str()?;
        let origen = c.r_str()?;
        let timestamp_ms = c.r_u64()?;
        let ahora_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if ahora_ms.abs_diff(timestamp_ms) > VENTANA_REPLAY_MS {
            return Err("paquete de migración expirado o fuera de ventana de tiempo (±60s)".to_string());
        }

        registrar_y_verificar_replay(huella, timestamp_ms, ahora_ms, ruta_almacen, usar_cache_memoria)?;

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

fn huella_a_hex(h: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in h {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn registrar_y_verificar_replay(
    huella: [u8; 32],
    timestamp_ms: u64,
    ahora_ms: u64,
    ruta_almacen: Option<&std::path::Path>,
    usar_cache_memoria: bool,
) -> Result<(), String> {
    static REPLAY_LOCK: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<[u8; 32], u64>>,
    > = std::sync::OnceLock::new();
    let mutex = REPLAY_LOCK.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut mapa_mem = mutex.lock().unwrap_or_else(|p| p.into_inner());
    mapa_mem.retain(|_, ts| ahora_ms.abs_diff(*ts) <= VENTANA_REPLAY_MS);

    let huella_hex = huella_a_hex(&huella);

    if usar_cache_memoria && mapa_mem.contains_key(&huella) {
        return Err("ataque de repetición (replay) detectado en migración Enjambre".to_string());
    }

    if let Some(ruta) = ruta_almacen {
        let mut entradas_disco: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        if let Ok(contenido) = std::fs::read_to_string(ruta) {
            for linea in contenido.lines() {
                let mut partes = linea.split_whitespace();
                if let (Some(h), Some(ts_s)) = (partes.next(), partes.next()) {
                    if let Ok(ts) = ts_s.parse::<u64>() {
                        if ahora_ms.abs_diff(ts) <= VENTANA_REPLAY_MS {
                            entradas_disco.insert(h.to_string(), ts);
                        }
                    }
                }
            }
        }
        if entradas_disco.contains_key(&huella_hex) {
            return Err("ataque de repetición (replay) detectado en almacén persistente Enjambre".to_string());
        }
        entradas_disco.insert(huella_hex, timestamp_ms);
        let mut out = String::new();
        for (h, ts) in &entradas_disco {
            out.push_str(&format!("{} {}
", h, ts));
        }
        let _ = std::fs::write(ruta, out);
    }

    if usar_cache_memoria {
        mapa_mem.insert(huella, timestamp_ms);
    }
    Ok(())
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
        assert!(err_clave.contains("AEAD"), "err={}", err_clave);

        // Rechazo si se altera un solo byte del payload
        let mut alterado = firmado.clone();
        alterado[15] ^= 0xFF;
        let err_tamper =
            PaqueteMigracion::deserializar_verificado(&alterado, "secreto-cluster-2026")
                .unwrap_err();
        assert!(err_tamper.contains("AEAD"), "err={}", err_tamper);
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

    #[test]
    fn test_v32_enjambre_cifrado_confidencialidad_y_replay_persistente() {
        let caps = Capacidades { consola: true, estado: true, ..Default::default() };
        let secreto_estado = "TOKEN_SECRETO_CONFIDENCIAL_V32";
        let paq = PaqueteMigracion::nuevo(
            "servicio_pagos.lux",
            "nodo-edge-1",
            vec![0, 97, 115, 109, 1, 0, 0, 0],
            &caps,
            vec!["--secret=xyz".to_string()],
            vec![("api_key".to_string(), secreto_estado.to_string())],
            None,
        );
        let cifrado = paq.serializar_firmado("clave-maestra-v32").expect("cifrar");

        // Confidencialidad: ningún secreto en claro puede aparecer en el paquete en tránsito
        assert!(!cifrado.windows(secreto_estado.len()).any(|w| w == secreto_estado.as_bytes()));
        assert!(!cifrado.windows(b"servicio_pagos.lux".len()).any(|w| w == b"servicio_pagos.lux"));

        // Persistencia anti-replay simulando reinicio del proceso (sin caché en memoria)
        let almacen = std::env::temp_dir().join(format!("lux_v32_replay_{}.log", std::process::id()));
        let _ = std::fs::remove_file(&almacen);

        let rec = PaqueteMigracion::deserializar_verificado_con_almacen(
            &cifrado,
            "clave-maestra-v32",
            Some(&almacen),
            false,
        )
        .expect("primera verificación");
        assert_eq!(rec.estado_persistente[0].1, secreto_estado);

        let err_replay_disco = PaqueteMigracion::deserializar_verificado_con_almacen(
            &cifrado,
            "clave-maestra-v32",
            Some(&almacen),
            false,
        )
        .unwrap_err();
        assert!(err_replay_disco.contains("replay"), "err={}", err_replay_disco);

        let _ = std::fs::remove_file(&almacen);
    }
}
