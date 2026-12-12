#![allow(dead_code)]

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::agreement;
use ring::digest;
use ring::hkdf;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, Ed25519KeyPair, KeyPair};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub const TAM_CLAVE_PUB: usize = 32;
pub const TAM_FIRMA: usize = 64;
pub const TAM_NONCE_HS: usize = 16;
pub const TAM_SALUDO_INICIO: usize = 152;
pub const TAM_SALUDO_RESPUESTA: usize = 144;
pub const MAX_MENSAJE_SESION: usize = 4 * 1024 * 1024; // 4 MiB
pub const VENTANA_HANDSHAKE_MS: u64 = 120_000;

const DOMINIO_HANDSHAKE: &[u8] = b"LUXNET-HS-V1";
const DOMINIO_CLAVES: &[u8] = b"LUXNET-KEYS-V1";
const DOMINIO_REGISTRO: &[u8] = b"LUXNET-DNS-V1";
const DOMINIO_TRAMA: &[u8] = b"LUXNET-FRAME-V1";

struct LongitudHkdf(usize);

impl hkdf::KeyType for LongitudHkdf {
    fn len(&self) -> usize {
        self.0
    }
}

pub fn ahora_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn a_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn desde_hex(texto: &str) -> Result<Vec<u8>, String> {
    let s = texto.trim();
    let (pares, resto) = s.as_bytes().as_chunks::<2>();
    if !resto.is_empty() {
        return Err("Cadena hexadecimal con longitud impar".to_string());
    }
    let mut out = Vec::with_capacity(pares.len());
    for &[hi_b, lo_b] in pares {
        let hi = valor_nibble(hi_b)?;
        let lo = valor_nibble(lo_b)?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

pub fn desde_hex_fijo<const N: usize>(texto: &str) -> Result<[u8; N], String> {
    let bytes = desde_hex(texto)?;
    if bytes.len() != N {
        return Err(format!(
            "Longitud hexadecimal inválida: se esperaban {} bytes, llegaron {}",
            N,
            bytes.len()
        ));
    }
    let mut arr = [0u8; N];
    arr.copy_from_slice(&bytes);
    Ok(arr)
}

fn valor_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("Carácter hexadecimal inválido: '{}'", b as char)),
    }
}

// ==================== 1. IDENTIDAD SOBERANA (Ed25519) ====================

pub struct IdentidadLux {
    par: Ed25519KeyPair,
    pkcs8: Vec<u8>,
    clave_publica: [u8; TAM_CLAVE_PUB],
}

impl IdentidadLux {
    pub fn generar() -> Result<Self, String> {
        let rng = SystemRandom::new();
        let doc = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| "No se pudo generar el par de claves Ed25519".to_string())?;
        Self::desde_pkcs8(doc.as_ref())
    }

    pub fn desde_pkcs8(bytes: &[u8]) -> Result<Self, String> {
        let par = Ed25519KeyPair::from_pkcs8(bytes)
            .map_err(|e| format!("Clave privada PKCS#8 Ed25519 inválida: {}", e))?;
        let pub_slice = par.public_key().as_ref();
        if pub_slice.len() != TAM_CLAVE_PUB {
            return Err("Longitud de clave pública Ed25519 inesperada".to_string());
        }
        let mut clave_publica = [0u8; TAM_CLAVE_PUB];
        clave_publica.copy_from_slice(pub_slice);
        Ok(Self {
            par,
            pkcs8: bytes.to_vec(),
            clave_publica,
        })
    }

    pub fn guardar_en_archivo(&self, ruta: &Path) -> Result<(), String> {
        if let Some(padre) = ruta.parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre).map_err(|e| {
                    format!(
                        "No se pudo crear el directorio '{}': {}",
                        padre.display(),
                        e
                    )
                })?;
            }
        }
        fs::write(ruta, &self.pkcs8)
            .map_err(|e| format!("Error guardando identidad en '{}': {}", ruta.display(), e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(ruta, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn cargar_de_archivo(ruta: &Path) -> Result<Self, String> {
        let bytes = fs::read(ruta)
            .map_err(|e| format!("Error leyendo identidad desde '{}': {}", ruta.display(), e))?;
        Self::desde_pkcs8(&bytes)
    }

    pub fn clave_publica(&self) -> &[u8; TAM_CLAVE_PUB] {
        &self.clave_publica
    }

    pub fn pkcs8_bytes(&self) -> &[u8] {
        &self.pkcs8
    }

    /// Identificador canónico soberano del nodo: `@<clave_ed25519_hex>`.
    pub fn id(&self) -> String {
        format!("@{}", a_hex(&self.clave_publica))
    }

    /// Representación resumida para consola: `@a1b2c3d4..e5f60718`.
    pub fn id_corto(&self) -> String {
        let hex = a_hex(&self.clave_publica);
        format!("@{}..{}", &hex[..8], &hex[hex.len() - 8..])
    }

    pub fn firmar(&self, datos: &[u8]) -> [u8; TAM_FIRMA] {
        let sig = self.par.sign(datos);
        let mut out = [0u8; TAM_FIRMA];
        out.copy_from_slice(sig.as_ref());
        out
    }

    pub fn verificar_firma(
        clave_publica: &[u8; TAM_CLAVE_PUB],
        datos: &[u8],
        firma: &[u8; TAM_FIRMA],
    ) -> Result<(), String> {
        let verificador = signature::UnparsedPublicKey::new(&signature::ED25519, clave_publica);
        verificador
            .verify(datos, firma)
            .map_err(|_| "Firma Ed25519 inválida".to_string())
    }

    /// Emite y firma un registro soberano `nombre.lux` apuntando a un `endpoint`.
    pub fn firmar_registro(
        &self,
        nombre: &str,
        endpoint: &str,
        ttl_ms: u64,
    ) -> Result<RegistroNombreLux, String> {
        let nombre_norm = validar_nombre_lux(nombre)?;
        let ep = validar_endpoint(endpoint)?;
        let emitido_ms = ahora_ms();
        let expira_ms = if ttl_ms == 0 {
            0
        } else {
            emitido_ms.saturating_add(ttl_ms)
        };
        let mut reg = RegistroNombreLux {
            nombre: nombre_norm,
            clave_publica: self.clave_publica,
            endpoint: ep,
            emitido_ms,
            expira_ms,
            firma: [0u8; TAM_FIRMA],
        };
        let carga = reg.carga_firmable();
        reg.firma = self.firmar(&carga);
        Ok(reg)
    }
}

// ==================== 2. HANDSHAKE X25519 + SESIÓN AEAD (PFS) ====================

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaludoInicio {
    pub identidad_pub: [u8; TAM_CLAVE_PUB],
    pub efimera_pub: [u8; TAM_CLAVE_PUB],
    pub nonce: [u8; TAM_NONCE_HS],
    pub timestamp_ms: u64,
    pub firma: [u8; TAM_FIRMA],
}

impl SaludoInicio {
    fn carga_firmable(
        identidad_pub: &[u8; TAM_CLAVE_PUB],
        efimera_pub: &[u8; TAM_CLAVE_PUB],
        nonce: &[u8; TAM_NONCE_HS],
        timestamp_ms: u64,
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(DOMINIO_HANDSHAKE.len() + 1 + 32 + 32 + 16 + 8);
        out.extend_from_slice(DOMINIO_HANDSHAKE);
        out.push(b'C');
        out.extend_from_slice(identidad_pub);
        out.extend_from_slice(efimera_pub);
        out.extend_from_slice(nonce);
        out.extend_from_slice(&timestamp_ms.to_le_bytes());
        out
    }

    pub fn verificar(&self) -> Result<(), String> {
        let ahora = ahora_ms();
        if ahora.abs_diff(self.timestamp_ms) > VENTANA_HANDSHAKE_MS {
            return Err("Saludo LuxNet fuera de la ventana temporal permitida".to_string());
        }
        let carga = Self::carga_firmable(
            &self.identidad_pub,
            &self.efimera_pub,
            &self.nonce,
            self.timestamp_ms,
        );
        IdentidadLux::verificar_firma(&self.identidad_pub, &carga, &self.firma)
    }

    pub fn serializar(&self) -> [u8; TAM_SALUDO_INICIO] {
        let mut out = [0u8; TAM_SALUDO_INICIO];
        out[0..32].copy_from_slice(&self.identidad_pub);
        out[32..64].copy_from_slice(&self.efimera_pub);
        out[64..80].copy_from_slice(&self.nonce);
        out[80..88].copy_from_slice(&self.timestamp_ms.to_le_bytes());
        out[88..152].copy_from_slice(&self.firma);
        out
    }

    pub fn deserializar(datos: &[u8]) -> Result<Self, String> {
        if datos.len() != TAM_SALUDO_INICIO {
            return Err(format!(
                "SaludoInicio inválido: se esperaban {} bytes, llegaron {}",
                TAM_SALUDO_INICIO,
                datos.len()
            ));
        }
        let mut identidad_pub = [0u8; TAM_CLAVE_PUB];
        let mut efimera_pub = [0u8; TAM_CLAVE_PUB];
        let mut nonce = [0u8; TAM_NONCE_HS];
        let mut ts_bytes = [0u8; 8];
        let mut firma = [0u8; TAM_FIRMA];
        identidad_pub.copy_from_slice(&datos[0..32]);
        efimera_pub.copy_from_slice(&datos[32..64]);
        nonce.copy_from_slice(&datos[64..80]);
        ts_bytes.copy_from_slice(&datos[80..88]);
        firma.copy_from_slice(&datos[88..152]);
        Ok(Self {
            identidad_pub,
            efimera_pub,
            nonce,
            timestamp_ms: u64::from_le_bytes(ts_bytes),
            firma,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaludoRespuesta {
    pub identidad_pub: [u8; TAM_CLAVE_PUB],
    pub efimera_pub: [u8; TAM_CLAVE_PUB],
    pub nonce: [u8; TAM_NONCE_HS],
    pub firma: [u8; TAM_FIRMA],
}

impl SaludoRespuesta {
    fn carga_firmable(
        cliente_id: &[u8; TAM_CLAVE_PUB],
        cliente_efimera: &[u8; TAM_CLAVE_PUB],
        cliente_nonce: &[u8; TAM_NONCE_HS],
        servidor_id: &[u8; TAM_CLAVE_PUB],
        servidor_efimera: &[u8; TAM_CLAVE_PUB],
        servidor_nonce: &[u8; TAM_NONCE_HS],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(DOMINIO_HANDSHAKE.len() + 1 + 32 * 4 + 16 * 2);
        out.extend_from_slice(DOMINIO_HANDSHAKE);
        out.push(b'S');
        out.extend_from_slice(cliente_id);
        out.extend_from_slice(cliente_efimera);
        out.extend_from_slice(cliente_nonce);
        out.extend_from_slice(servidor_id);
        out.extend_from_slice(servidor_efimera);
        out.extend_from_slice(servidor_nonce);
        out
    }

    pub fn serializar(&self) -> [u8; TAM_SALUDO_RESPUESTA] {
        let mut out = [0u8; TAM_SALUDO_RESPUESTA];
        out[0..32].copy_from_slice(&self.identidad_pub);
        out[32..64].copy_from_slice(&self.efimera_pub);
        out[64..80].copy_from_slice(&self.nonce);
        out[80..144].copy_from_slice(&self.firma);
        out
    }

    pub fn deserializar(datos: &[u8]) -> Result<Self, String> {
        if datos.len() != TAM_SALUDO_RESPUESTA {
            return Err(format!(
                "SaludoRespuesta inválido: se esperaban {} bytes, llegaron {}",
                TAM_SALUDO_RESPUESTA,
                datos.len()
            ));
        }
        let mut identidad_pub = [0u8; TAM_CLAVE_PUB];
        let mut efimera_pub = [0u8; TAM_CLAVE_PUB];
        let mut nonce = [0u8; TAM_NONCE_HS];
        let mut firma = [0u8; TAM_FIRMA];
        identidad_pub.copy_from_slice(&datos[0..32]);
        efimera_pub.copy_from_slice(&datos[32..64]);
        nonce.copy_from_slice(&datos[64..80]);
        firma.copy_from_slice(&datos[80..144]);
        Ok(Self {
            identidad_pub,
            efimera_pub,
            nonce,
            firma,
        })
    }
}

pub struct HandshakeCliente {
    efimera: agreement::EphemeralPrivateKey,
    efimera_pub: [u8; TAM_CLAVE_PUB],
    identidad_pub: [u8; TAM_CLAVE_PUB],
    nonce: [u8; TAM_NONCE_HS],
}

impl HandshakeCliente {
    pub fn iniciar(identidad: &IdentidadLux) -> Result<(Self, SaludoInicio), String> {
        let rng = SystemRandom::new();
        let efimera = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng)
            .map_err(|_| "Error generando clave efímera X25519".to_string())?;
        let pub_raw = efimera
            .compute_public_key()
            .map_err(|_| "Error calculando clave pública efímera X25519".to_string())?;
        let mut efimera_pub = [0u8; TAM_CLAVE_PUB];
        efimera_pub.copy_from_slice(pub_raw.as_ref());

        let mut nonce = [0u8; TAM_NONCE_HS];
        rng.fill(&mut nonce)
            .map_err(|_| "Error generando nonce aleatorio del handshake".to_string())?;
        let timestamp_ms = ahora_ms();
        let identidad_pub = *identidad.clave_publica();
        let carga =
            SaludoInicio::carga_firmable(&identidad_pub, &efimera_pub, &nonce, timestamp_ms);
        let firma = identidad.firmar(&carga);

        let saludo = SaludoInicio {
            identidad_pub,
            efimera_pub,
            nonce,
            timestamp_ms,
            firma,
        };
        let estado = Self {
            efimera,
            efimera_pub,
            identidad_pub,
            nonce,
        };
        Ok((estado, saludo))
    }

    pub fn completar(
        self,
        respuesta: &SaludoRespuesta,
        servidor_esperado: Option<&[u8; TAM_CLAVE_PUB]>,
    ) -> Result<SesionLuxNet, String> {
        if let Some(esperada) = servidor_esperado {
            if &respuesta.identidad_pub != esperada {
                return Err(format!(
                    "Identidad remota no coincide: esperado @{}, recibido @{}",
                    a_hex(esperada),
                    a_hex(&respuesta.identidad_pub)
                ));
            }
        }

        let carga = SaludoRespuesta::carga_firmable(
            &self.identidad_pub,
            &self.efimera_pub,
            &self.nonce,
            &respuesta.identidad_pub,
            &respuesta.efimera_pub,
            &respuesta.nonce,
        );
        IdentidadLux::verificar_firma(&respuesta.identidad_pub, &carga, &respuesta.firma)?;

        let salt = calcular_salt_transcripcion(
            &self.identidad_pub,
            &self.efimera_pub,
            &self.nonce,
            &respuesta.identidad_pub,
            &respuesta.efimera_pub,
            &respuesta.nonce,
        );
        let par_pub = agreement::UnparsedPublicKey::new(&agreement::X25519, &respuesta.efimera_pub);
        let (clave_c2s, clave_s2c) =
            agreement::agree_ephemeral(self.efimera, &par_pub, |secreto| {
                derivar_claves_sesion(secreto, &salt)
            })
            .map_err(|_| "Error realizando acuerdo X25519 del lado cliente".to_string())??;

        SesionLuxNet::desde_claves(respuesta.identidad_pub, &clave_c2s, &clave_s2c)
    }
}

pub fn responder_handshake(
    identidad_servidor: &IdentidadLux,
    inicio: &SaludoInicio,
    cliente_esperado: Option<&[u8; TAM_CLAVE_PUB]>,
) -> Result<(SaludoRespuesta, SesionLuxNet), String> {
    inicio.verificar()?;
    if let Some(esperado) = cliente_esperado {
        if &inicio.identidad_pub != esperado {
            return Err(format!(
                "Cliente no autorizado: esperado @{}, recibido @{}",
                a_hex(esperado),
                a_hex(&inicio.identidad_pub)
            ));
        }
    }

    let rng = SystemRandom::new();
    let efimera = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng)
        .map_err(|_| "Error generando clave efímera X25519 del servidor".to_string())?;
    let pub_raw = efimera
        .compute_public_key()
        .map_err(|_| "Error calculando clave pública efímera del servidor".to_string())?;
    let mut efimera_pub = [0u8; TAM_CLAVE_PUB];
    efimera_pub.copy_from_slice(pub_raw.as_ref());

    let mut nonce = [0u8; TAM_NONCE_HS];
    rng.fill(&mut nonce)
        .map_err(|_| "Error generando nonce del servidor".to_string())?;
    let servidor_pub = *identidad_servidor.clave_publica();

    let carga = SaludoRespuesta::carga_firmable(
        &inicio.identidad_pub,
        &inicio.efimera_pub,
        &inicio.nonce,
        &servidor_pub,
        &efimera_pub,
        &nonce,
    );
    let firma = identidad_servidor.firmar(&carga);

    let salt = calcular_salt_transcripcion(
        &inicio.identidad_pub,
        &inicio.efimera_pub,
        &inicio.nonce,
        &servidor_pub,
        &efimera_pub,
        &nonce,
    );
    let par_pub = agreement::UnparsedPublicKey::new(&agreement::X25519, &inicio.efimera_pub);
    let (clave_c2s, clave_s2c) = agreement::agree_ephemeral(efimera, &par_pub, |secreto| {
        derivar_claves_sesion(secreto, &salt)
    })
    .map_err(|_| "Error realizando acuerdo X25519 del lado servidor".to_string())??;

    // El servidor envía con s2c y recibe con c2s.
    let sesion = SesionLuxNet::desde_claves(inicio.identidad_pub, &clave_s2c, &clave_c2s)?;
    let respuesta = SaludoRespuesta {
        identidad_pub: servidor_pub,
        efimera_pub,
        nonce,
        firma,
    };
    Ok((respuesta, sesion))
}

fn calcular_salt_transcripcion(
    cliente_id: &[u8; TAM_CLAVE_PUB],
    cliente_efimera: &[u8; TAM_CLAVE_PUB],
    cliente_nonce: &[u8; TAM_NONCE_HS],
    servidor_id: &[u8; TAM_CLAVE_PUB],
    servidor_efimera: &[u8; TAM_CLAVE_PUB],
    servidor_nonce: &[u8; TAM_NONCE_HS],
) -> [u8; 32] {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(DOMINIO_HANDSHAKE);
    ctx.update(cliente_id);
    ctx.update(cliente_efimera);
    ctx.update(cliente_nonce);
    ctx.update(servidor_id);
    ctx.update(servidor_efimera);
    ctx.update(servidor_nonce);
    let d = ctx.finish();
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

fn derivar_claves_sesion(
    secreto: &[u8],
    salt_bytes: &[u8; 32],
) -> Result<([u8; 32], [u8; 32]), String> {
    let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, salt_bytes);
    let prk = salt.extract(secreto);
    let okm = prk
        .expand(&[DOMINIO_CLAVES], LongitudHkdf(64))
        .map_err(|_| "Error expandiendo claves de sesión HKDF-SHA256".to_string())?;
    let mut material = [0u8; 64];
    okm.fill(&mut material)
        .map_err(|_| "Error leyendo material de claves HKDF-SHA256".to_string())?;
    let mut k1 = [0u8; 32];
    let mut k2 = [0u8; 32];
    k1.copy_from_slice(&material[0..32]);
    k2.copy_from_slice(&material[32..64]);
    Ok((k1, k2))
}

fn construir_nonce_secuencia(seq: u64) -> Nonce {
    let mut bytes = [0u8; NONCE_LEN];
    bytes[4..12].copy_from_slice(&seq.to_le_bytes());
    Nonce::assume_unique_for_key(bytes)
}

fn construir_aad_trama(seq: u64, aad_extra: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(DOMINIO_TRAMA.len() + 8 + aad_extra.len());
    out.extend_from_slice(DOMINIO_TRAMA);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(aad_extra);
    out
}

pub struct SesionLuxNet {
    par_remoto: [u8; TAM_CLAVE_PUB],
    clave_envio: LessSafeKey,
    clave_recepcion: LessSafeKey,
    seq_envio: u64,
    seq_recepcion: u64,
}

impl SesionLuxNet {
    fn desde_claves(
        par_remoto: [u8; TAM_CLAVE_PUB],
        envio_raw: &[u8; 32],
        recepcion_raw: &[u8; 32],
    ) -> Result<Self, String> {
        let u_env = UnboundKey::new(&CHACHA20_POLY1305, envio_raw)
            .map_err(|_| "Error creando clave AEAD de envío".to_string())?;
        let u_rec = UnboundKey::new(&CHACHA20_POLY1305, recepcion_raw)
            .map_err(|_| "Error creando clave AEAD de recepción".to_string())?;
        Ok(Self {
            par_remoto,
            clave_envio: LessSafeKey::new(u_env),
            clave_recepcion: LessSafeKey::new(u_rec),
            seq_envio: 0,
            seq_recepcion: 0,
        })
    }

    pub fn par_remoto(&self) -> &[u8; TAM_CLAVE_PUB] {
        &self.par_remoto
    }

    pub fn par_remoto_id(&self) -> String {
        format!("@{}", a_hex(&self.par_remoto))
    }

    pub fn cifrar(&mut self, aad_extra: &[u8], plano: &[u8]) -> Result<Vec<u8>, String> {
        if plano.len() > MAX_MENSAJE_SESION {
            return Err(format!(
                "Mensaje excede el límite de sesión ({} > {} bytes)",
                plano.len(),
                MAX_MENSAJE_SESION
            ));
        }
        let seq = self.seq_envio;
        let siguiente = seq.checked_add(1).ok_or_else(|| {
            "Contador de secuencia de envío agotado; renegocia sesión".to_string()
        })?;

        let nonce = construir_nonce_secuencia(seq);
        let aad = construir_aad_trama(seq, aad_extra);
        let mut cuerpo = plano.to_vec();
        self.clave_envio
            .seal_in_place_append_tag(nonce, Aad::from(aad.as_slice()), &mut cuerpo)
            .map_err(|_| "Error cifrando trama ChaCha20-Poly1305".to_string())?;

        self.seq_envio = siguiente;
        let mut trama = Vec::with_capacity(8 + cuerpo.len());
        trama.extend_from_slice(&seq.to_le_bytes());
        trama.extend_from_slice(&cuerpo);
        Ok(trama)
    }

    pub fn descifrar(&mut self, aad_extra: &[u8], trama: &[u8]) -> Result<Vec<u8>, String> {
        if trama.len() < 8 + 16 {
            return Err("Trama cifrada demasiado corta".to_string());
        }
        let mut seq_bytes = [0u8; 8];
        seq_bytes.copy_from_slice(&trama[0..8]);
        let seq = u64::from_le_bytes(seq_bytes);
        if seq != self.seq_recepcion {
            return Err(format!(
                "Secuencia inválida (posible replay o desorden): esperado {}, recibido {}",
                self.seq_recepcion, seq
            ));
        }

        let siguiente = seq
            .checked_add(1)
            .ok_or_else(|| "Contador de secuencia de recepción agotado".to_string())?;

        let nonce = construir_nonce_secuencia(seq);
        let aad = construir_aad_trama(seq, aad_extra);
        let mut buf = trama[8..].to_vec();
        let plano = self
            .clave_recepcion
            .open_in_place(nonce, Aad::from(aad.as_slice()), &mut buf)
            .map_err(|_| {
                "Autenticación AEAD fallida (trama alterada o AAD distinto)".to_string()
            })?;
        self.seq_recepcion = siguiente;
        Ok(plano.to_vec())
    }

    pub fn dividir(self) -> (EmisorSesionLuxNet, ReceptorSesionLuxNet) {
        (
            EmisorSesionLuxNet {
                par_remoto: self.par_remoto,
                clave_envio: self.clave_envio,
                seq_envio: self.seq_envio,
            },
            ReceptorSesionLuxNet {
                par_remoto: self.par_remoto,
                clave_recepcion: self.clave_recepcion,
                seq_recepcion: self.seq_recepcion,
            },
        )
    }
}

pub struct EmisorSesionLuxNet {
    par_remoto: [u8; TAM_CLAVE_PUB],
    clave_envio: LessSafeKey,
    seq_envio: u64,
}

impl EmisorSesionLuxNet {
    #[allow(dead_code)]
    pub fn par_remoto_id(&self) -> String {
        format!("@{}", a_hex(&self.par_remoto))
    }

    pub fn cifrar(&mut self, aad_extra: &[u8], plano: &[u8]) -> Result<Vec<u8>, String> {
        if plano.len() > MAX_MENSAJE_SESION {
            return Err(format!(
                "Mensaje excede el límite de sesión ({} > {} bytes)",
                plano.len(),
                MAX_MENSAJE_SESION
            ));
        }
        let seq = self.seq_envio;
        let siguiente = seq.checked_add(1).ok_or_else(|| {
            "Contador de secuencia de envío agotado; renegocia sesión".to_string()
        })?;
        let nonce = construir_nonce_secuencia(seq);
        let aad = construir_aad_trama(seq, aad_extra);
        let mut cuerpo = plano.to_vec();
        self.clave_envio
            .seal_in_place_append_tag(nonce, Aad::from(aad.as_slice()), &mut cuerpo)
            .map_err(|_| "Error cifrando trama ChaCha20-Poly1305".to_string())?;
        self.seq_envio = siguiente;
        let mut trama = Vec::with_capacity(8 + cuerpo.len());
        trama.extend_from_slice(&seq.to_le_bytes());
        trama.extend_from_slice(&cuerpo);
        Ok(trama)
    }
}

pub struct ReceptorSesionLuxNet {
    par_remoto: [u8; TAM_CLAVE_PUB],
    clave_recepcion: LessSafeKey,
    seq_recepcion: u64,
}

impl ReceptorSesionLuxNet {
    pub fn par_remoto_id(&self) -> String {
        format!("@{}", a_hex(&self.par_remoto))
    }

    pub fn descifrar(&mut self, aad_extra: &[u8], trama: &[u8]) -> Result<Vec<u8>, String> {
        if trama.len() < 8 + 16 {
            return Err("Trama cifrada demasiado corta".to_string());
        }
        let mut seq_bytes = [0u8; 8];
        seq_bytes.copy_from_slice(&trama[0..8]);
        let seq = u64::from_le_bytes(seq_bytes);
        if seq != self.seq_recepcion {
            return Err(format!(
                "Secuencia inválida (posible replay o desorden): esperado {}, recibido {}",
                self.seq_recepcion, seq
            ));
        }
        let siguiente = seq
            .checked_add(1)
            .ok_or_else(|| "Contador de secuencia de recepción agotado".to_string())?;
        let nonce = construir_nonce_secuencia(seq);
        let aad = construir_aad_trama(seq, aad_extra);
        let mut buf = trama[8..].to_vec();
        let plano = self
            .clave_recepcion
            .open_in_place(nonce, Aad::from(aad.as_slice()), &mut buf)
            .map_err(|_| {
                "Autenticación AEAD fallida (trama alterada o AAD distinto)".to_string()
            })?;
        self.seq_recepcion = siguiente;
        Ok(plano.to_vec())
    }
}

// ==================== 3. DNS SOBERANO LOCAL (LibretaLux) ====================

pub fn validar_nombre_lux(nombre: &str) -> Result<String, String> {
    let norm = nombre.trim().to_ascii_lowercase();
    let prefijo = norm
        .strip_suffix(".lux")
        .ok_or_else(|| format!("Nombre soberano '{}' debe terminar en '.lux'", nombre))?;
    if prefijo.is_empty() || norm.len() > 128 {
        return Err(format!(
            "Longitud inválida para nombre soberano '{}'",
            nombre
        ));
    }
    for etiqueta in prefijo.split('.') {
        if etiqueta.is_empty()
            || etiqueta.len() > 63
            || etiqueta.starts_with('-')
            || etiqueta.ends_with('-')
            || !etiqueta
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(format!(
                "Etiqueta inválida '{}' en nombre soberano '{}'",
                etiqueta, nombre
            ));
        }
    }
    Ok(norm)
}

fn validar_endpoint(endpoint: &str) -> Result<String, String> {
    let ep = endpoint.trim();
    if ep.is_empty()
        || ep.len() > 256
        || ep.contains('|')
        || ep.contains('\n')
        || ep.contains('\r')
        || ep.chars().any(char::is_whitespace)
    {
        return Err(format!("Endpoint inválido '{}'", endpoint));
    }
    Ok(ep.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistroNombreLux {
    pub nombre: String,
    pub clave_publica: [u8; TAM_CLAVE_PUB],
    pub endpoint: String,
    pub emitido_ms: u64,
    pub expira_ms: u64,
    pub firma: [u8; TAM_FIRMA],
}

impl RegistroNombreLux {
    pub fn id(&self) -> String {
        format!("@{}", a_hex(&self.clave_publica))
    }

    pub fn carga_firmable(&self) -> Vec<u8> {
        format!(
            "{}\0{}\0{}\0{}\0{}\0{}",
            String::from_utf8_lossy(DOMINIO_REGISTRO),
            self.nombre,
            a_hex(&self.clave_publica),
            self.endpoint,
            self.emitido_ms,
            self.expira_ms
        )
        .into_bytes()
    }

    pub fn verificar(&self) -> Result<(), String> {
        let norm = validar_nombre_lux(&self.nombre)?;
        if norm != self.nombre {
            return Err(format!(
                "Nombre no canónico '{}' en registro soberano",
                self.nombre
            ));
        }
        validar_endpoint(&self.endpoint)?;
        if self.expira_ms != 0 && ahora_ms() > self.expira_ms {
            return Err(format!("El registro soberano '{}' expiró", self.nombre));
        }
        let carga = self.carga_firmable();
        IdentidadLux::verificar_firma(&self.clave_publica, &carga, &self.firma)
    }

    pub fn serializar_linea(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}",
            self.nombre,
            a_hex(&self.clave_publica),
            self.endpoint,
            self.emitido_ms,
            self.expira_ms,
            a_hex(&self.firma)
        )
    }

    pub fn deserializar_linea(linea: &str) -> Result<Self, String> {
        let partes: Vec<&str> = linea.trim().split('|').collect();
        if partes.len() != 6 {
            return Err("Formato de registro .luxdns inválido (se esperan 6 campos)".to_string());
        }
        let nombre = validar_nombre_lux(partes[0])?;
        let clave_publica = desde_hex_fijo::<TAM_CLAVE_PUB>(partes[1])?;
        let endpoint = validar_endpoint(partes[2])?;
        let emitido_ms = partes[3]
            .parse::<u64>()
            .map_err(|_| "Timestamp emitido_ms inválido en .luxdns".to_string())?;
        let expira_ms = partes[4]
            .parse::<u64>()
            .map_err(|_| "Timestamp expira_ms inválido en .luxdns".to_string())?;
        let firma = desde_hex_fijo::<TAM_FIRMA>(partes[5])?;
        let reg = Self {
            nombre,
            clave_publica,
            endpoint,
            emitido_ms,
            expira_ms,
            firma,
        };
        reg.verificar()?;
        Ok(reg)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LibretaLux {
    registros: BTreeMap<String, RegistroNombreLux>,
}

impl LibretaLux {
    pub fn nueva() -> Self {
        Self::default()
    }

    /// Registra o actualiza un nombre soberano validando firma, no-suplantación y no-rollback.
    pub fn registrar(&mut self, reg: RegistroNombreLux) -> Result<(), String> {
        reg.verificar()?;
        if let Some(prev) = self.registros.get(&reg.nombre) {
            if prev.clave_publica != reg.clave_publica {
                return Err(format!(
                    "Conflicto de identidad para '{}': ya pertenece a @{} (usa reemplazo explícito si rotaste claves)",
                    reg.nombre,
                    a_hex(&prev.clave_publica)
                ));
            }
            if reg.emitido_ms < prev.emitido_ms {
                return Err(format!(
                    "Actualización rechazada por rollback para '{}' ({} < {})",
                    reg.nombre, reg.emitido_ms, prev.emitido_ms
                ));
            }
        }
        self.registros.insert(reg.nombre.clone(), reg);
        Ok(())
    }

    /// Reemplaza explícitamente un nombre tras rotación de claves aprobada por el usuario.
    pub fn forzar_registrar(&mut self, reg: RegistroNombreLux) -> Result<(), String> {
        reg.verificar()?;
        self.registros.insert(reg.nombre.clone(), reg);
        Ok(())
    }

    pub fn buscar(&self, nombre: &str) -> Option<&RegistroNombreLux> {
        let norm = nombre.trim().to_ascii_lowercase();
        self.registros.get(&norm)
    }

    pub fn eliminar(&mut self, nombre: &str) -> bool {
        let norm = nombre.trim().to_ascii_lowercase();
        self.registros.remove(&norm).is_some()
    }

    pub fn listar(&self) -> Vec<&RegistroNombreLux> {
        self.registros.values().collect()
    }

    pub fn guardar_en_archivo(&self, ruta: &Path) -> Result<(), String> {
        if let Some(padre) = ruta.parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre).map_err(|e| {
                    format!(
                        "No se pudo crear directorio '{}' para libreta: {}",
                        padre.display(),
                        e
                    )
                })?;
            }
        }
        let mut contenido = String::from("# Libreta DNS soberana LuxNet v1 (.luxdns)\n");
        for reg in self.registros.values() {
            contenido.push_str(&reg.serializar_linea());
            contenido.push('\n');
        }
        fs::write(ruta, contenido)
            .map_err(|e| format!("Error guardando libreta '{}': {}", ruta.display(), e))
    }

    pub fn cargar_de_archivo(ruta: &Path) -> Result<Self, String> {
        let contenido = fs::read_to_string(ruta)
            .map_err(|e| format!("Error leyendo libreta '{}': {}", ruta.display(), e))?;
        let mut libreta = Self::nueva();
        for (idx, linea) in contenido.lines().enumerate() {
            let limpia = linea.trim();
            if limpia.is_empty() || limpia.starts_with('#') {
                continue;
            }
            let reg = RegistroNombreLux::deserializar_linea(limpia)
                .map_err(|e| format!("Línea {} en '{}': {}", idx + 1, ruta.display(), e))?;
            libreta.registrar(reg)?;
        }
        Ok(libreta)
    }
}

// ==================== 4. DIRECCIONAMIENTO LUXNET (lux://) ====================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinoLuxNet {
    Directo([u8; TAM_CLAVE_PUB]),
    Nombre(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DireccionLuxNet {
    pub destino: DestinoLuxNet,
    pub ruta: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinoResuelto {
    pub clave_publica: [u8; TAM_CLAVE_PUB],
    pub nombre: Option<String>,
    pub endpoint: Option<String>,
    pub ruta: String,
}

impl DireccionLuxNet {
    /// Parsea `lux://@<64-hex>/ruta` o `lux://<nombre>.lux/ruta`.
    pub fn parsear(uri: &str) -> Result<Self, String> {
        let limpia = uri.trim();
        let sin_esquema = limpia
            .strip_prefix("lux://")
            .ok_or_else(|| format!("Dirección LuxNet '{}' debe iniciar con 'lux://'", uri))?;
        let (autoridad, ruta_raw) = match sin_esquema.find('/') {
            Some(pos) => (&sin_esquema[..pos], &sin_esquema[pos..]),
            None => (sin_esquema, "/"),
        };

        let destino = if let Some(hex) = autoridad.strip_prefix('@') {
            let clave = desde_hex_fijo::<TAM_CLAVE_PUB>(hex)?;
            DestinoLuxNet::Directo(clave)
        } else {
            let nombre = validar_nombre_lux(autoridad)?;
            DestinoLuxNet::Nombre(nombre)
        };

        let ruta = normalizar_ruta_luxnet(ruta_raw)?;
        Ok(Self { destino, ruta })
    }

    pub fn resolver(&self, libreta: &LibretaLux) -> Result<DestinoResuelto, String> {
        match &self.destino {
            DestinoLuxNet::Directo(clave) => {
                let encontrado = libreta
                    .listar()
                    .into_iter()
                    .find(|r| &r.clave_publica == clave);
                Ok(DestinoResuelto {
                    clave_publica: *clave,
                    nombre: encontrado.map(|r| r.nombre.clone()),
                    endpoint: encontrado.map(|r| r.endpoint.clone()),
                    ruta: self.ruta.clone(),
                })
            }
            DestinoLuxNet::Nombre(nombre) => {
                let reg = libreta.buscar(nombre).ok_or_else(|| {
                    format!(
                        "Nombre soberano '{}' no encontrado en la libreta local",
                        nombre
                    )
                })?;
                reg.verificar()?;
                Ok(DestinoResuelto {
                    clave_publica: reg.clave_publica,
                    nombre: Some(reg.nombre.clone()),
                    endpoint: Some(reg.endpoint.clone()),
                    ruta: self.ruta.clone(),
                })
            }
        }
    }
}

fn normalizar_ruta_luxnet(ruta_raw: &str) -> Result<String, String> {
    if ruta_raw.is_empty() || ruta_raw == "/" {
        return Ok("/".to_string());
    }
    let mut segmentos = Vec::new();
    for seg in ruta_raw.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." || seg.contains('\\') || seg.chars().any(char::is_control) {
            return Err(format!("Segmento prohibido '{}' en ruta LuxNet", seg));
        }
        segmentos.push(seg);
    }
    if segmentos.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", segmentos.join("/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v36_identidad_generar_firmar_y_persistencia_pkcs8() {
        let id = IdentidadLux::generar().expect("debe generar identidad Ed25519");
        assert!(id.id().starts_with('@'));
        assert_eq!(id.id().len(), 65);
        assert!(id.id_corto().contains(".."));

        let mensaje = b"hola desde luxnet v3.6";
        let firma = id.firmar(mensaje);
        IdentidadLux::verificar_firma(id.clave_publica(), mensaje, &firma)
            .expect("firma válida debe verificarse");
        assert!(IdentidadLux::verificar_firma(id.clave_publica(), b"alterado", &firma).is_err());

        let ruta = std::env::temp_dir().join(format!(
            "luxnet_id_test_{}_{}.key",
            std::process::id(),
            ahora_ms()
        ));
        id.guardar_en_archivo(&ruta).expect("debe guardar clave");
        let recargada = IdentidadLux::cargar_de_archivo(&ruta).expect("debe recargar clave");
        let _ = fs::remove_file(&ruta);

        assert_eq!(id.id(), recargada.id());
        IdentidadLux::verificar_firma(recargada.clave_publica(), mensaje, &firma)
            .expect("identidad recargada debe verificar la misma firma");
    }

    #[test]
    fn test_v36_handshake_x25519_pfs_y_sesion_cifrada() {
        let cliente_id = IdentidadLux::generar().unwrap();
        let servidor_id = IdentidadLux::generar().unwrap();
        let intruso_id = IdentidadLux::generar().unwrap();

        // 1. Handshake completo con pinning mutuo de identidad
        let (hs_cli, saludo_cli) = HandshakeCliente::iniciar(&cliente_id).unwrap();
        let bytes_inicio = saludo_cli.serializar();
        let inicio_rx = SaludoInicio::deserializar(&bytes_inicio).unwrap();

        let (saludo_srv, mut sesion_srv) =
            responder_handshake(&servidor_id, &inicio_rx, Some(cliente_id.clave_publica()))
                .expect("servidor debe aceptar saludo válido");
        let bytes_resp = saludo_srv.serializar();
        let resp_rx = SaludoRespuesta::deserializar(&bytes_resp).unwrap();

        let mut sesion_cli = hs_cli
            .completar(&resp_rx, Some(servidor_id.clave_publica()))
            .expect("cliente debe completar handshake");

        assert_eq!(sesion_cli.par_remoto_id(), servidor_id.id());
        assert_eq!(sesion_srv.par_remoto_id(), cliente_id.id());

        // 2. Mensajería cifrada bidireccional con AAD y protección anti-replay
        let trama1 = sesion_cli.cifrar(b"LXP/1:OBTENER", b"/inicio").unwrap();
        let plano1 = sesion_srv.descifrar(b"LXP/1:OBTENER", &trama1).unwrap();
        assert_eq!(plano1, b"/inicio");

        // Reintentar la misma trama (replay) debe fallar
        assert!(sesion_srv.descifrar(b"LXP/1:OBTENER", &trama1).is_err());

        // Respuesta servidor -> cliente y detección de AAD alterado
        let trama2 = sesion_srv
            .cifrar(b"LXP/1:OK", b"Bienvenido a LuxNet")
            .unwrap();
        assert!(sesion_cli.descifrar(b"LXP/1:OTRO", &trama2).is_err());
        let plano2 = sesion_cli.descifrar(b"LXP/1:OK", &trama2).unwrap();
        assert_eq!(plano2, b"Bienvenido a LuxNet");

        // 3. Pinning debe rechazar si responde otra identidad
        let (hs_cli2, saludo_cli2) = HandshakeCliente::iniciar(&cliente_id).unwrap();
        let (saludo_intruso, _) = responder_handshake(&intruso_id, &saludo_cli2, None).unwrap();
        let err_pin = hs_cli2
            .completar(&saludo_intruso, Some(servidor_id.clave_publica()))
            .err()
            .expect("pinning debe rechazar identidad distinta");
        assert!(err_pin.contains("Identidad remota no coincide"));
    }

    #[test]
    fn test_v36_libreta_dns_soberano_firmas_antisuplantacion_y_persistencia() {
        let dueno = IdentidadLux::generar().unwrap();
        let atacante = IdentidadLux::generar().unwrap();

        let mut libreta = LibretaLux::nueva();
        let mut reg1 = dueno
            .firmar_registro("mi-blog.lux", "127.0.0.1:9443", 3_600_000)
            .unwrap();
        libreta.registrar(reg1.clone()).unwrap();

        // Actualización legítima del mismo dueño con nuevo endpoint
        reg1.endpoint = "10.0.0.5:9443".to_string();
        reg1.emitido_ms = reg1.emitido_ms.saturating_add(10);
        reg1.firma = dueno.firmar(&reg1.carga_firmable());
        libreta.registrar(reg1).unwrap();
        assert_eq!(
            libreta.buscar("mi-blog.lux").unwrap().endpoint,
            "10.0.0.5:9443"
        );

        // Suplantación por otra clave debe bloquearse
        let secuestro = atacante
            .firmar_registro("mi-blog.lux", "6.6.6.6:9443", 0)
            .unwrap();
        let err = libreta.registrar(secuestro).unwrap_err();
        assert!(err.contains("Conflicto de identidad"));

        // Persistencia verificada en disco (.luxdns)
        let ruta = std::env::temp_dir().join(format!(
            "luxnet_libreta_test_{}_{}.luxdns",
            std::process::id(),
            ahora_ms()
        ));
        libreta.guardar_en_archivo(&ruta).unwrap();
        let cargada = LibretaLux::cargar_de_archivo(&ruta).unwrap();
        let _ = fs::remove_file(&ruta);

        assert_eq!(cargada.listar().len(), 1);
        assert_eq!(
            cargada.buscar("mi-blog.lux").unwrap().clave_publica,
            *dueno.clave_publica()
        );
    }

    #[test]
    fn test_v36_resolver_direcciones_luxnet_directas_y_por_nombre() {
        let nodo = IdentidadLux::generar().unwrap();
        let mut libreta = LibretaLux::nueva();
        let reg = nodo
            .firmar_registro("api.casa.lux", "192.168.1.50:9443", 0)
            .unwrap();
        libreta.registrar(reg).unwrap();

        // Por nombre soberano
        let dir_nom = DireccionLuxNet::parsear("lux://api.casa.lux/sensores/solar").unwrap();
        let res_nom = dir_nom.resolver(&libreta).unwrap();
        assert_eq!(res_nom.clave_publica, *nodo.clave_publica());
        assert_eq!(res_nom.endpoint.as_deref(), Some("192.168.1.50:9443"));
        assert_eq!(res_nom.ruta, "/sensores/solar");

        // Directa por clave pública @<hex>
        let uri_dir = format!("lux://{}/estado", nodo.id());
        let dir_pub = DireccionLuxNet::parsear(&uri_dir).unwrap();
        let res_pub = dir_pub.resolver(&libreta).unwrap();
        assert_eq!(res_pub.clave_publica, *nodo.clave_publica());
        assert_eq!(res_pub.nombre.as_deref(), Some("api.casa.lux"));
        assert_eq!(res_pub.ruta, "/estado");

        // Bloqueo de traversal y nombres inválidos
        assert!(DireccionLuxNet::parsear("lux://api.casa.lux/../secreto").is_err());
        assert!(DireccionLuxNet::parsear("lux://sitio.com/inicio").is_err());
    }
}
