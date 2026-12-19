use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::digest;
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};

use crate::espectro::crc::crc32;
use crate::espectro::fountain::{CodificadorLT, DecodificadorLT, TipoCarga};
use crate::espectro::modem::{demodular_gotas_con_stats, modular_gota, PerfilBanda};

pub const TAM_PASE_RAPIDO: usize = 32;
pub const TAM_PASE_PAGO: usize = 96;

pub const MODO_RAPIDO_V1: u8 = 0x11;
pub const MODO_PAGO_V1: u8 = 0x12;

const DOMINIO_HMAC_V1: &[u8] = b"LUX-NFC-HMAC-v1\0";
const DOMINIO_ED25519_V1: &[u8] = b"LUX-NFC-ED25519-v1\0";
const DOMINIO_KID_HMAC_V1: &[u8] = b"LUX-NFC-KID-HMAC-v1\0";
const DOMINIO_KID_ED25519_V1: &[u8] = b"LUX-NFC-KID-ED25519-v1\0";
const DOMINIO_DEST_V1: &[u8] = b"LUX-NFC-DEST-v1\0";
const DOMINIO_TX_V1: &[u8] = b"LUX-NFC-TX-v1\0";

const CABECERA_ESTADO_REPLAY: &str = "LUX-NFC-ESTADO-V1";
const CABECERA_CONTADOR_EMISOR: &str = "LUX-NFC-SEQ-V1";
const MAX_TS_U48: u64 = 0x0000_FFFF_FFFF_FFFF;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorNfc {
    FormatoInvalido(String),
    DestinoDistinto {
        esperado: [u8; 4],
        recibido: [u8; 4],
    },
    LlaveDesconocida {
        esperado: [u8; 4],
        recibido: [u8; 4],
    },
    TransaccionDistinta {
        esperado: [u8; 8],
        recibido: [u8; 8],
    },
    MacInvalido,
    FirmaInvalida,
    TimestampFuturo {
        ts_unix: u64,
        ahora_unix: u64,
    },
    Expirado {
        expira_unix: u64,
        ahora_unix: u64,
    },
    ReplayDetectado(String),
    RateLimitActivo {
        desbloqueo_unix: u64,
    },
    ProximidadInsuficiente {
        pico_milli: u32,
        minimo_milli: u32,
    },
    AlmacenLleno(usize),
    SinTramaValida,
    ErrorIo(String),
}

impl fmt::Display for ErrorNfc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FormatoInvalido(msg) => write!(f, "Trama Espectro-NFC inválida: {}", msg),
            Self::DestinoDistinto { esperado, recibido } => write!(
                f,
                "Pase dirigido a otro receptor (esperado={}, recibido={})",
                a_hex(esperado),
                a_hex(recibido)
            ),
            Self::LlaveDesconocida { esperado, recibido } => write!(
                f,
                "Identificador de llave no coincide (esperado={}, recibido={})",
                a_hex(esperado),
                a_hex(recibido)
            ),
            Self::TransaccionDistinta { esperado, recibido } => write!(
                f,
                "Hash de transacción no coincide (esperado={}, recibido={})",
                a_hex(esperado),
                a_hex(recibido)
            ),
            Self::MacInvalido => write!(f, "MAC HMAC-SHA256 inválido"),
            Self::FirmaInvalida => write!(f, "Firma Ed25519 inválida"),
            Self::TimestampFuturo {
                ts_unix,
                ahora_unix,
            } => write!(
                f,
                "Timestamp demasiado adelantado (ts={}, ahora={})",
                ts_unix, ahora_unix
            ),
            Self::Expirado {
                expira_unix,
                ahora_unix,
            } => write!(
                f,
                "Pase expirado (expiró={}, ahora={})",
                expira_unix, ahora_unix
            ),
            Self::ReplayDetectado(det) => write!(f, "REPLAY_DETECTADO: {}", det),
            Self::RateLimitActivo { desbloqueo_unix } => write!(
                f,
                "Rate-limit activo por fallos criptográficos consecutivos (hasta unix={})",
                desbloqueo_unix
            ),
            Self::ProximidadInsuficiente {
                pico_milli,
                minimo_milli,
            } => write!(
                f,
                "Señal demasiado débil para proximidad NFC (pico={:.3} < min={:.3})",
                (*pico_milli as f32) / 1000.0,
                (*minimo_milli as f32) / 1000.0
            ),
            Self::AlmacenLleno(max) => {
                write!(f, "Almacén anti-replay saturado (límite={} nonces)", max)
            }
            Self::SinTramaValida => write!(f, "No se detectó ninguna trama Espectro-NFC válida"),
            Self::ErrorIo(msg) => write!(f, "Error de persistencia Espectro-NFC: {}", msg),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaseRapido {
    pub kid: [u8; 4],
    pub dest_id: [u8; 4],
    pub seq: u32,
    pub accion: u8,
    pub param: u16,
    pub mac_128: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasePago {
    pub kid: [u8; 4],
    pub dest_id: [u8; 4],
    pub ts_unix: u64,
    pub ttl_seg: u8,
    pub nonce: [u8; 8],
    pub tx_hash: [u8; 8],
    pub firma: [u8; 64],
}

#[derive(Debug, Clone, Copy)]
pub struct ParametrosPago {
    pub dest_id: [u8; 4],
    pub tx_hash: [u8; 8],
    pub ts_unix: u64,
    pub ttl_seg: u8,
    pub nonce: [u8; 8],
}

#[derive(Debug, Clone)]
pub struct ConfigVerificadorNfc {
    pub tolerancia_reloj_seg: u64,
    pub max_ttl_seg: u8,
    pub max_fallos_seguidos: u32,
    pub enfriamiento_seg: u64,
    pub max_nonces_activos: usize,
}

impl Default for ConfigVerificadorNfc {
    fn default() -> Self {
        Self {
            tolerancia_reloj_seg: 5,
            max_ttl_seg: 60,
            max_fallos_seguidos: 5,
            enfriamiento_seg: 30,
            max_nonces_activos: 4096,
        }
    }
}

pub fn a_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn desde_hex_fijo<const N: usize>(s: &str) -> Result<[u8; N], String> {
    if s.len() != N * 2 {
        return Err(format!(
            "Longitud hex inválida: esperada {}, recibida {}",
            N * 2,
            s.len()
        ));
    }
    let mut out = [0u8; N];
    for (idx, chunk) in s.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let par = std::str::from_utf8(chunk).map_err(|_| "Hex no UTF-8".to_string())?;
        out[idx] = u8::from_str_radix(par, 16).map_err(|_| format!("Hex inválido: {}", par))?;
    }
    Ok(out)
}

fn hash_con_dominio<const N: usize>(dominio: &[u8], entrada: &[u8]) -> [u8; N] {
    let mut ctx = digest::Context::new(&digest::SHA256);
    ctx.update(dominio);
    ctx.update(entrada);
    let dig = ctx.finish();
    let mut out = [0u8; N];
    out.copy_from_slice(&dig.as_ref()[..N]);
    out
}

pub fn calcular_dest_id(nombre_destino: &str) -> [u8; 4] {
    hash_con_dominio::<4>(DOMINIO_DEST_V1, nombre_destino.as_bytes())
}

pub fn calcular_kid_hmac(clave_32: &[u8; 32]) -> [u8; 4] {
    hash_con_dominio::<4>(DOMINIO_KID_HMAC_V1, clave_32)
}

pub fn calcular_kid_ed25519(clave_pub: &[u8; 32]) -> [u8; 4] {
    hash_con_dominio::<4>(DOMINIO_KID_ED25519_V1, clave_pub)
}

pub fn calcular_tx_hash(spec_tx: &str) -> [u8; 8] {
    hash_con_dominio::<8>(DOMINIO_TX_V1, spec_tx.as_bytes())
}

pub fn generar_nonce_64() -> Result<[u8; 8], ErrorNfc> {
    let rng = SystemRandom::new();
    let mut nonce = [0u8; 8];
    rng.fill(&mut nonce)
        .map_err(|_| ErrorNfc::ErrorIo("CSPRNG del sistema no disponible".into()))?;
    Ok(nonce)
}

fn igual_tiempo_constante_16(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= std::hint::black_box(a[i] ^ b[i]);
    }
    std::hint::black_box(diff) == 0
}

fn calcular_mac_rapido(clave_32: &[u8; 32], cabecera_16: &[u8]) -> [u8; 16] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, clave_32);
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(DOMINIO_HMAC_V1);
    ctx.update(cabecera_16);
    let tag = ctx.sign();
    let mut mac = [0u8; 16];
    mac.copy_from_slice(&tag.as_ref()[..16]);
    mac
}

pub fn construir_pase_rapido(
    clave_32: &[u8; 32],
    dest_id: [u8; 4],
    seq: u32,
    accion: u8,
    param: u16,
) -> Result<[u8; TAM_PASE_RAPIDO], ErrorNfc> {
    if seq == 0 {
        return Err(ErrorNfc::FormatoInvalido("seq debe ser >= 1".into()));
    }
    let kid = calcular_kid_hmac(clave_32);
    let mut buf = [0u8; TAM_PASE_RAPIDO];
    buf[0] = MODO_RAPIDO_V1;
    buf[1..5].copy_from_slice(&kid);
    buf[5..9].copy_from_slice(&dest_id);
    buf[9..13].copy_from_slice(&seq.to_be_bytes());
    buf[13] = accion;
    buf[14..16].copy_from_slice(&param.to_be_bytes());
    let mac = calcular_mac_rapido(clave_32, &buf[..16]);
    buf[16..32].copy_from_slice(&mac);
    Ok(buf)
}

pub fn parsear_pase_rapido(datos: &[u8]) -> Result<PaseRapido, ErrorNfc> {
    if datos.len() != TAM_PASE_RAPIDO {
        return Err(ErrorNfc::FormatoInvalido(format!(
            "Tamaño esperado {} B, recibido {} B",
            TAM_PASE_RAPIDO,
            datos.len()
        )));
    }
    if datos[0] != MODO_RAPIDO_V1 {
        return Err(ErrorNfc::FormatoInvalido(format!(
            "Versión/modo inesperado 0x{:02x}",
            datos[0]
        )));
    }
    let mut kid = [0u8; 4];
    kid.copy_from_slice(&datos[1..5]);
    let mut dest_id = [0u8; 4];
    dest_id.copy_from_slice(&datos[5..9]);
    let seq = u32::from_be_bytes([datos[9], datos[10], datos[11], datos[12]]);
    if seq == 0 {
        return Err(ErrorNfc::FormatoInvalido("seq no puede ser 0".into()));
    }
    let accion = datos[13];
    let param = u16::from_be_bytes([datos[14], datos[15]]);
    let mut mac_128 = [0u8; 16];
    mac_128.copy_from_slice(&datos[16..32]);
    Ok(PaseRapido {
        kid,
        dest_id,
        seq,
        accion,
        param,
        mac_128,
    })
}

fn construir_mensaje_ed25519(cabecera_32: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(DOMINIO_ED25519_V1.len() + cabecera_32.len());
    msg.extend_from_slice(DOMINIO_ED25519_V1);
    msg.extend_from_slice(cabecera_32);
    msg
}

pub fn construir_pase_pago_con_firmante<F>(
    clave_pub: &[u8; 32],
    p: &ParametrosPago,
    firmar: F,
) -> Result<[u8; TAM_PASE_PAGO], ErrorNfc>
where
    F: FnOnce(&[u8]) -> [u8; 64],
{
    if p.ttl_seg == 0 {
        return Err(ErrorNfc::FormatoInvalido("ttl_seg debe ser >= 1".into()));
    }
    if p.ts_unix > MAX_TS_U48 {
        return Err(ErrorNfc::FormatoInvalido(
            "ts_unix excede capacidad de 48 bits".into(),
        ));
    }
    let kid = calcular_kid_ed25519(clave_pub);
    let mut buf = [0u8; TAM_PASE_PAGO];
    buf[0] = MODO_PAGO_V1;
    buf[1..5].copy_from_slice(&kid);
    buf[5..9].copy_from_slice(&p.dest_id);
    let ts_be = p.ts_unix.to_be_bytes();
    buf[9..15].copy_from_slice(&ts_be[2..8]);
    buf[15] = p.ttl_seg;
    buf[16..24].copy_from_slice(&p.nonce);
    buf[24..32].copy_from_slice(&p.tx_hash);

    let msg = construir_mensaje_ed25519(&buf[..32]);
    let firma = firmar(&msg);
    buf[32..96].copy_from_slice(&firma);
    Ok(buf)
}

pub fn construir_pase_pago_keypair(
    par: &Ed25519KeyPair,
    p: &ParametrosPago,
) -> Result<[u8; TAM_PASE_PAGO], ErrorNfc> {
    let pub_bytes: [u8; 32] = par
        .public_key()
        .as_ref()
        .try_into()
        .map_err(|_| ErrorNfc::FormatoInvalido("Clave pública Ed25519 no mide 32 B".into()))?;
    construir_pase_pago_con_firmante(&pub_bytes, p, |msg| {
        let sig = par.sign(msg);
        let mut out = [0u8; 64];
        out.copy_from_slice(sig.as_ref());
        out
    })
}

pub fn parsear_pase_pago(datos: &[u8]) -> Result<PasePago, ErrorNfc> {
    if datos.len() != TAM_PASE_PAGO {
        return Err(ErrorNfc::FormatoInvalido(format!(
            "Tamaño esperado {} B, recibido {} B",
            TAM_PASE_PAGO,
            datos.len()
        )));
    }
    if datos[0] != MODO_PAGO_V1 {
        return Err(ErrorNfc::FormatoInvalido(format!(
            "Versión/modo inesperado 0x{:02x}",
            datos[0]
        )));
    }
    let mut kid = [0u8; 4];
    kid.copy_from_slice(&datos[1..5]);
    let mut dest_id = [0u8; 4];
    dest_id.copy_from_slice(&datos[5..9]);
    let ts_unix = u64::from_be_bytes([
        0, 0, datos[9], datos[10], datos[11], datos[12], datos[13], datos[14],
    ]);
    let ttl_seg = datos[15];
    if ttl_seg == 0 {
        return Err(ErrorNfc::FormatoInvalido("ttl_seg no puede ser 0".into()));
    }
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&datos[16..24]);
    let mut tx_hash = [0u8; 8];
    tx_hash.copy_from_slice(&datos[24..32]);
    let mut firma = [0u8; 64];
    firma.copy_from_slice(&datos[32..96]);
    Ok(PasePago {
        kid,
        dest_id,
        ts_unix,
        ttl_seg,
        nonce,
        tx_hash,
        firma,
    })
}

struct GuardiaLockArchivo {
    #[cfg(unix)]
    archivo: File,
    #[cfg(not(unix))]
    _archivo: File,
}

impl GuardiaLockArchivo {
    fn adquirir(ruta_datos: &Path) -> Result<Self, ErrorNfc> {
        if let Some(padre) = ruta_datos.parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre)
                    .map_err(|e| ErrorNfc::ErrorIo(format!("No se pudo crear dir: {}", e)))?;
            }
        }
        let mut ruta_lock = ruta_datos.as_os_str().to_os_string();
        ruta_lock.push(".lock");
        let ruta_lock = PathBuf::from(ruta_lock);

        let archivo = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&ruta_lock)
            .map_err(|e| ErrorNfc::ErrorIo(format!("No se pudo abrir lock: {}", e)))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use std::os::unix::io::AsRawFd;
            let _ = fs::set_permissions(&ruta_lock, fs::Permissions::from_mode(0o600));
            let fd = archivo.as_raw_fd();
            loop {
                // SAFETY: fd pertenece a `archivo` abierto y válido durante toda la llamada.
                let rc = unsafe { libc::flock(fd, libc::LOCK_EX) };
                if rc == 0 {
                    break;
                }
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINTR) {
                    return Err(ErrorNfc::ErrorIo(format!(
                        "Error adquiriendo flock exclusivo: {}",
                        err
                    )));
                }
            }
            Ok(Self { archivo })
        }

        #[cfg(not(unix))]
        {
            Ok(Self { _archivo: archivo })
        }
    }
}

#[cfg(unix)]
impl Drop for GuardiaLockArchivo {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: fd sigue abierto mientras exista `self.archivo`.
        let _ = unsafe { libc::flock(self.archivo.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn escribir_atomico_seguro(ruta: &Path, contenido: &[u8]) -> Result<(), ErrorNfc> {
    if let Some(padre) = ruta.parent() {
        if !padre.as_os_str().is_empty() {
            fs::create_dir_all(padre)
                .map_err(|e| ErrorNfc::ErrorIo(format!("No se pudo crear directorio: {}", e)))?;
        }
    }
    let mut tmp_os = ruta.as_os_str().to_os_string();
    tmp_os.push(format!(".tmp.{}", std::process::id()));
    let ruta_tmp = PathBuf::from(tmp_os);

    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&ruta_tmp)
        .map_err(|e| ErrorNfc::ErrorIo(format!("No se pudo crear temporal: {}", e)))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ruta_tmp, fs::Permissions::from_mode(0o600))
            .map_err(|e| ErrorNfc::ErrorIo(format!("No se pudo fijar permiso 0600: {}", e)))?;
    }

    f.write_all(contenido)
        .and_then(|_| f.sync_all())
        .map_err(|e| ErrorNfc::ErrorIo(format!("Error escribiendo/fsync temporal: {}", e)))?;
    drop(f);

    fs::rename(&ruta_tmp, ruta)
        .map_err(|e| ErrorNfc::ErrorIo(format!("Error en rename atómico: {}", e)))?;

    if let Some(padre) = ruta.parent() {
        if !padre.as_os_str().is_empty() {
            if let Ok(dir) = File::open(padre) {
                let _ = dir.sync_all();
            }
        }
    }
    Ok(())
}

/// Persiste el contador `seq` del emisor antes de emitir audio para evitar rollback tras crash.
pub struct ContadorEmisorPersistente {
    ruta: PathBuf,
}

impl ContadorEmisorPersistente {
    pub fn nuevo(ruta: impl Into<PathBuf>) -> Self {
        Self { ruta: ruta.into() }
    }

    pub fn siguiente_seq(&self, dest_id: [u8; 4], kid: [u8; 4]) -> Result<u32, ErrorNfc> {
        let _lock = GuardiaLockArchivo::adquirir(&self.ruta)?;
        let mut tabla: BTreeMap<([u8; 4], [u8; 4]), u32> = BTreeMap::new();

        if self.ruta.exists() {
            let txt = fs::read_to_string(&self.ruta)
                .map_err(|e| ErrorNfc::ErrorIo(format!("Error leyendo contador emisor: {}", e)))?;
            let mut cuerpo = String::new();
            let mut crc_leido: Option<u32> = None;

            for (idx, linea) in txt.lines().enumerate() {
                if idx == 0 {
                    if linea != CABECERA_CONTADOR_EMISOR {
                        return Err(ErrorNfc::ErrorIo(
                            "Cabecera corrupta en contador emisor".into(),
                        ));
                    }
                    cuerpo.push_str(linea);
                    cuerpo.push('\n');
                    continue;
                }
                if let Some(hex_crc) = linea.strip_prefix("C ") {
                    crc_leido = Some(
                        u32::from_str_radix(hex_crc.trim(), 16)
                            .map_err(|_| ErrorNfc::ErrorIo("CRC corrupto en contador".into()))?,
                    );
                    continue;
                }
                cuerpo.push_str(linea);
                cuerpo.push('\n');
                let partes: Vec<&str> = linea.split_whitespace().collect();
                if partes.len() == 4 && partes[0] == "E" {
                    let d = desde_hex_fijo::<4>(partes[1]).map_err(ErrorNfc::ErrorIo)?;
                    let k = desde_hex_fijo::<4>(partes[2]).map_err(ErrorNfc::ErrorIo)?;
                    let seq: u32 = partes[3]
                        .parse()
                        .map_err(|_| ErrorNfc::ErrorIo("seq inválido en contador".into()))?;
                    tabla.insert((d, k), seq);
                }
            }
            if let Some(esperado) = crc_leido {
                if crc32(cuerpo.as_bytes()) != esperado {
                    return Err(ErrorNfc::ErrorIo(
                        "Integridad CRC32 fallida en contador emisor".into(),
                    ));
                }
            }
        }

        let actual = tabla.get(&(dest_id, kid)).copied().unwrap_or(0);
        let siguiente = actual
            .checked_add(1)
            .ok_or_else(|| ErrorNfc::ErrorIo("Contador seq saturado (u32::MAX)".into()))?;
        tabla.insert((dest_id, kid), siguiente);

        let mut salida = String::new();
        salida.push_str(CABECERA_CONTADOR_EMISOR);
        salida.push('\n');
        for ((d, k), s) in &tabla {
            salida.push_str(&format!("E {} {} {}\n", a_hex(d), a_hex(k), s));
        }
        let check = crc32(salida.as_bytes());
        salida.push_str(&format!("C {:08x}\n", check));

        escribir_atomico_seguro(&self.ruta, salida.as_bytes())?;
        Ok(siguiente)
    }
}

type ClaveSeq = ([u8; 4], [u8; 4]);
type ClaveNonce = ([u8; 4], [u8; 4], [u8; 8]);

#[derive(Default)]
struct EstadoReplay {
    ultimo_seq: BTreeMap<ClaveSeq, u32>,
    nonces: BTreeMap<ClaveNonce, u64>,
}

impl EstadoReplay {
    fn cargar(ruta: &Path) -> Result<Self, ErrorNfc> {
        if !ruta.exists() {
            return Ok(Self::default());
        }
        let txt = fs::read_to_string(ruta)
            .map_err(|e| ErrorNfc::ErrorIo(format!("Error leyendo almacén anti-replay: {}", e)))?;
        let mut estado = Self::default();
        let mut cuerpo = String::new();
        let mut crc_leido: Option<u32> = None;

        for (idx, linea) in txt.lines().enumerate() {
            if idx == 0 {
                if linea != CABECERA_ESTADO_REPLAY {
                    return Err(ErrorNfc::ErrorIo(
                        "Cabecera inválida en almacén anti-replay".into(),
                    ));
                }
                cuerpo.push_str(linea);
                cuerpo.push('\n');
                continue;
            }
            if let Some(hex_crc) = linea.strip_prefix("C ") {
                crc_leido = Some(u32::from_str_radix(hex_crc.trim(), 16).map_err(|_| {
                    ErrorNfc::ErrorIo("CRC32 inválido en almacén anti-replay".into())
                })?);
                continue;
            }
            cuerpo.push_str(linea);
            cuerpo.push('\n');
            let partes: Vec<&str> = linea.split_whitespace().collect();
            match partes.as_slice() {
                ["S", d, k, seq] => {
                    let dest = desde_hex_fijo::<4>(d).map_err(ErrorNfc::ErrorIo)?;
                    let kid = desde_hex_fijo::<4>(k).map_err(ErrorNfc::ErrorIo)?;
                    let val: u32 = seq
                        .parse()
                        .map_err(|_| ErrorNfc::ErrorIo("seq inválido en almacén".into()))?;
                    estado.ultimo_seq.insert((dest, kid), val);
                }
                ["N", d, k, n, exp] => {
                    let dest = desde_hex_fijo::<4>(d).map_err(ErrorNfc::ErrorIo)?;
                    let kid = desde_hex_fijo::<4>(k).map_err(ErrorNfc::ErrorIo)?;
                    let nonce = desde_hex_fijo::<8>(n).map_err(ErrorNfc::ErrorIo)?;
                    let expira: u64 = exp
                        .parse()
                        .map_err(|_| ErrorNfc::ErrorIo("expiración inválida en almacén".into()))?;
                    estado.nonces.insert((dest, kid, nonce), expira);
                }
                _ => {
                    return Err(ErrorNfc::ErrorIo(format!(
                        "Registro corrupto en almacén anti-replay: '{}'",
                        linea
                    )));
                }
            }
        }

        let esperado = crc_leido
            .ok_or_else(|| ErrorNfc::ErrorIo("Falta CRC32 en almacén anti-replay".into()))?;
        if crc32(cuerpo.as_bytes()) != esperado {
            return Err(ErrorNfc::ErrorIo(
                "Integridad CRC32 fallida en almacén anti-replay".into(),
            ));
        }
        Ok(estado)
    }

    fn guardar(&self, ruta: &Path) -> Result<(), ErrorNfc> {
        let mut out = String::new();
        out.push_str(CABECERA_ESTADO_REPLAY);
        out.push('\n');
        for ((d, k), seq) in &self.ultimo_seq {
            out.push_str(&format!("S {} {} {}\n", a_hex(d), a_hex(k), seq));
        }
        for ((d, k, n), exp) in &self.nonces {
            out.push_str(&format!(
                "N {} {} {} {}\n",
                a_hex(d),
                a_hex(k),
                a_hex(n),
                exp
            ));
        }
        let check = crc32(out.as_bytes());
        out.push_str(&format!("C {:08x}\n", check));
        escribir_atomico_seguro(ruta, out.as_bytes())
    }

    fn podar_expirados(&mut self, limite_unix: u64) {
        self.nonces.retain(|_, exp| *exp >= limite_unix);
    }
}

pub struct VerificadorNfc {
    ruta_estado: PathBuf,
    cfg: ConfigVerificadorNfc,
    fallos_por_dest: BTreeMap<[u8; 4], (u32, u64)>,
}

impl VerificadorNfc {
    pub fn nuevo(ruta_estado: impl Into<PathBuf>, cfg: ConfigVerificadorNfc) -> Self {
        Self {
            ruta_estado: ruta_estado.into(),
            cfg,
            fallos_por_dest: BTreeMap::new(),
        }
    }

    fn verificar_rate_limit(&mut self, dest_id: [u8; 4], ahora_unix: u64) -> Result<(), ErrorNfc> {
        if let Some(&(fallos, bloqueo_hasta)) = self.fallos_por_dest.get(&dest_id) {
            if bloqueo_hasta > ahora_unix {
                return Err(ErrorNfc::RateLimitActivo {
                    desbloqueo_unix: bloqueo_hasta,
                });
            }
            if bloqueo_hasta > 0
                && bloqueo_hasta <= ahora_unix
                && fallos >= self.cfg.max_fallos_seguidos
            {
                self.fallos_por_dest.remove(&dest_id);
            }
        }
        Ok(())
    }

    fn registrar_fallo_cripto(&mut self, dest_id: [u8; 4], ahora_unix: u64) {
        let entry = self.fallos_por_dest.entry(dest_id).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        if entry.0 >= self.cfg.max_fallos_seguidos {
            entry.1 = ahora_unix.saturating_add(self.cfg.enfriamiento_seg);
        }
    }

    fn limpiar_fallos(&mut self, dest_id: [u8; 4]) {
        self.fallos_por_dest.remove(&dest_id);
    }

    pub fn verificar_pase_rapido(
        &mut self,
        datos: &[u8],
        dest_esperado: [u8; 4],
        clave_32: &[u8; 32],
        ahora_unix: u64,
    ) -> Result<PaseRapido, ErrorNfc> {
        let pase = parsear_pase_rapido(datos)?;
        if pase.dest_id != dest_esperado {
            return Err(ErrorNfc::DestinoDistinto {
                esperado: dest_esperado,
                recibido: pase.dest_id,
            });
        }
        self.verificar_rate_limit(dest_esperado, ahora_unix)?;

        let kid_esperado = calcular_kid_hmac(clave_32);
        if pase.kid != kid_esperado {
            self.registrar_fallo_cripto(dest_esperado, ahora_unix);
            return Err(ErrorNfc::LlaveDesconocida {
                esperado: kid_esperado,
                recibido: pase.kid,
            });
        }

        let mac_esperado = calcular_mac_rapido(clave_32, &datos[..16]);
        if !igual_tiempo_constante_16(&mac_esperado, &pase.mac_128) {
            self.registrar_fallo_cripto(dest_esperado, ahora_unix);
            return Err(ErrorNfc::MacInvalido);
        }

        let _lock = GuardiaLockArchivo::adquirir(&self.ruta_estado)?;
        let mut estado = EstadoReplay::cargar(&self.ruta_estado)?;
        let clave_seq = (dest_esperado, pase.kid);
        let ultimo = estado.ultimo_seq.get(&clave_seq).copied().unwrap_or(0);
        if pase.seq <= ultimo {
            return Err(ErrorNfc::ReplayDetectado(format!(
                "seq={} <= ultimo_aceptado={}",
                pase.seq, ultimo
            )));
        }

        estado.ultimo_seq.insert(clave_seq, pase.seq);
        estado.guardar(&self.ruta_estado)?;
        self.limpiar_fallos(dest_esperado);
        Ok(pase)
    }

    pub fn verificar_pase_pago(
        &mut self,
        datos: &[u8],
        dest_esperado: [u8; 4],
        clave_pub: &[u8; 32],
        tx_hash_esperado: Option<[u8; 8]>,
        ahora_unix: u64,
    ) -> Result<PasePago, ErrorNfc> {
        let pase = parsear_pase_pago(datos)?;
        if pase.dest_id != dest_esperado {
            return Err(ErrorNfc::DestinoDistinto {
                esperado: dest_esperado,
                recibido: pase.dest_id,
            });
        }
        if let Some(tx_esp) = tx_hash_esperado {
            if pase.tx_hash != tx_esp {
                return Err(ErrorNfc::TransaccionDistinta {
                    esperado: tx_esp,
                    recibido: pase.tx_hash,
                });
            }
        }
        self.verificar_rate_limit(dest_esperado, ahora_unix)?;

        if pase.ttl_seg > self.cfg.max_ttl_seg {
            return Err(ErrorNfc::FormatoInvalido(format!(
                "ttl_seg={} excede máximo permitido ({})",
                pase.ttl_seg, self.cfg.max_ttl_seg
            )));
        }
        if pase.ts_unix > ahora_unix.saturating_add(self.cfg.tolerancia_reloj_seg) {
            return Err(ErrorNfc::TimestampFuturo {
                ts_unix: pase.ts_unix,
                ahora_unix,
            });
        }
        let expira_unix = pase
            .ts_unix
            .saturating_add(pase.ttl_seg as u64)
            .saturating_add(self.cfg.tolerancia_reloj_seg);
        if ahora_unix > expira_unix {
            return Err(ErrorNfc::Expirado {
                expira_unix,
                ahora_unix,
            });
        }

        let kid_esperado = calcular_kid_ed25519(clave_pub);
        if pase.kid != kid_esperado {
            self.registrar_fallo_cripto(dest_esperado, ahora_unix);
            return Err(ErrorNfc::LlaveDesconocida {
                esperado: kid_esperado,
                recibido: pase.kid,
            });
        }

        let msg = construir_mensaje_ed25519(&datos[..32]);
        let verificador = UnparsedPublicKey::new(&signature::ED25519, clave_pub);
        if verificador.verify(&msg, &pase.firma).is_err() {
            self.registrar_fallo_cripto(dest_esperado, ahora_unix);
            return Err(ErrorNfc::FirmaInvalida);
        }

        let _lock = GuardiaLockArchivo::adquirir(&self.ruta_estado)?;
        let mut estado = EstadoReplay::cargar(&self.ruta_estado)?;
        estado.podar_expirados(ahora_unix);

        let clave_nonce = (dest_esperado, pase.kid, pase.nonce);
        if estado.nonces.contains_key(&clave_nonce) {
            return Err(ErrorNfc::ReplayDetectado(format!(
                "nonce={} ya consumido",
                a_hex(&pase.nonce)
            )));
        }
        if estado.nonces.len() >= self.cfg.max_nonces_activos {
            return Err(ErrorNfc::AlmacenLleno(self.cfg.max_nonces_activos));
        }

        estado.nonces.insert(clave_nonce, expira_unix);
        estado.guardar(&self.ruta_estado)?;
        self.limpiar_fallos(dest_esperado);
        Ok(pase)
    }
}

/// Emite una trama NFC (32 B o 96 B) sin compresión LZSS y con control opcional de ganancia (`--susurro`).
pub fn emitir_pase_pcm(
    trama: &[u8],
    perfil: PerfilBanda,
    gotas_extra: usize,
    ganancia: f32,
) -> Vec<f32> {
    let cod = CodificadorLT::nuevo(trama, TipoCarga::PaseNfc, false);
    let total_gotas = cod.total_bloques().saturating_add(gotas_extra).max(1);
    let pad = 2_400usize; // 50 ms a 48 kHz
    let mut pcm = vec![0.0f32; pad];

    for i in 0..total_gotas {
        let gota = cod.generar_gota(i as u16);
        let mut muestra = modular_gota(&gota, perfil);
        if (ganancia - 1.0).abs() > 1e-4 {
            let g = ganancia.clamp(0.05, 1.0);
            for x in &mut muestra {
                *x *= g;
            }
        }
        pcm.extend_from_slice(&muestra);
    }

    pcm.extend(std::iter::repeat_n(0.0f32, pad));
    pcm
}

/// Decodifica la primera trama `TipoCarga::PaseNfc` válida aislando cada sesión de 1 gota.
pub fn decodificar_pase_desde_pcm(
    pcm: &[f32],
    perfil: PerfilBanda,
    min_pico: f32,
) -> Result<Vec<u8>, ErrorNfc> {
    let res = demodular_gotas_con_stats(pcm, perfil);
    if min_pico > 0.0 && res.nivel_pico < min_pico {
        return Err(ErrorNfc::ProximidadInsuficiente {
            pico_milli: (res.nivel_pico * 1000.0).round() as u32,
            minimo_milli: (min_pico * 1000.0).round() as u32,
        });
    }

    let mut decs_multi: BTreeMap<u32, DecodificadorLT> = BTreeMap::new();
    for g in res.gotas {
        if g.tipo != TipoCarga::PaseNfc {
            continue;
        }
        if g.total_bloques == 1 {
            let mut dec_uno = DecodificadorLT::nuevo();
            if dec_uno.insertar_gota(g) {
                if let Some((TipoCarga::PaseNfc, false, datos)) = dec_uno.extraer_payload() {
                    return Ok(datos);
                }
            }
        } else {
            let dec = decs_multi
                .entry(g.tam_payload)
                .or_insert_with(DecodificadorLT::nuevo);
            if dec.insertar_gota(g) {
                if let Some((TipoCarga::PaseNfc, false, datos)) = dec.extraer_payload() {
                    return Ok(datos);
                }
            }
        }
    }

    Err(ErrorNfc::SinTramaValida)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::espectro::modem::SAMPLE_RATE;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ_TMP: AtomicU64 = AtomicU64::new(1);

    fn archivo_temporal(etiqueta: &str) -> PathBuf {
        let n = SEQ_TMP.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "lux_nfc_{}_{}_{}.state",
            etiqueta,
            std::process::id(),
            n
        ))
    }

    fn limpiar_estado(ruta: &Path) {
        let _ = fs::remove_file(ruta);
        let mut lock = ruta.as_os_str().to_os_string();
        lock.push(".lock");
        let _ = fs::remove_file(PathBuf::from(lock));
    }

    fn keypair_test() -> (Ed25519KeyPair, [u8; 32]) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let par = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pubk: [u8; 32] = par.public_key().as_ref().try_into().unwrap();
        (par, pubk)
    }

    #[test]
    fn unit_rapido_antireplay_y_defensa_jamming() {
        let estado = archivo_temporal("rapido_jamming");
        limpiar_estado(&estado);
        let clave = [0x42u8; 32];
        let puerta = calcular_dest_id("puerta-principal");
        let mut verif = VerificadorNfc::nuevo(&estado, ConfigVerificadorNfc::default());

        let pase_41 = construir_pase_rapido(&clave, puerta, 41, 1, 5).unwrap();
        let pase_42_jammed = construir_pase_rapido(&clave, puerta, 42, 1, 5).unwrap();
        let pase_43_retry = construir_pase_rapido(&clave, puerta, 43, 1, 5).unwrap();

        let ok1 = verif
            .verificar_pase_rapido(&pase_41, puerta, &clave, 1_700_000_000)
            .unwrap();
        assert_eq!(ok1.seq, 41);
        assert_eq!(ok1.accion, 1);

        // Reintento del mismo pase_41 -> REPLAY
        assert!(matches!(
            verif.verificar_pase_rapido(&pase_41, puerta, &clave, 1_700_000_001),
            Err(ErrorNfc::ReplayDetectado(_))
        ));

        // Usuario reintenta con 43 tras jamming en 42 -> acepta 43 y mata 42 robado
        let ok2 = verif
            .verificar_pase_rapido(&pase_43_retry, puerta, &clave, 1_700_000_002)
            .unwrap();
        assert_eq!(ok2.seq, 43);
        assert!(matches!(
            verif.verificar_pase_rapido(&pase_42_jammed, puerta, &clave, 1_700_000_003),
            Err(ErrorNfc::ReplayDetectado(_))
        ));

        // Reinicio del proceso receptor: el archivo en disco sigue bloqueando 43
        let mut verif_reiniciado = VerificadorNfc::nuevo(&estado, ConfigVerificadorNfc::default());
        assert!(matches!(
            verif_reiniciado.verificar_pase_rapido(&pase_43_retry, puerta, &clave, 1_700_000_010),
            Err(ErrorNfc::ReplayDetectado(_))
        ));

        limpiar_estado(&estado);
    }

    #[test]
    fn unit_aislamiento_entre_cajas_y_rate_limit() {
        let estado = archivo_temporal("cajas_ratelimit");
        limpiar_estado(&estado);
        let clave = [0x99u8; 32];
        let caja_1 = calcular_dest_id("caja-01");
        let caja_2 = calcular_dest_id("caja-02");
        let mut verif = VerificadorNfc::nuevo(
            &estado,
            ConfigVerificadorNfc {
                max_fallos_seguidos: 3,
                enfriamiento_seg: 20,
                ..ConfigVerificadorNfc::default()
            },
        );

        let pase_caja2 = construir_pase_rapido(&clave, caja_2, 1, 7, 100).unwrap();
        // Caja 1 ignora pases de Caja 2 sin activar rate-limit ni tocar estado
        for t in 0..5 {
            assert!(matches!(
                verif.verificar_pase_rapido(&pase_caja2, caja_1, &clave, 1_700_000_000 + t),
                Err(ErrorNfc::DestinoDistinto { .. })
            ));
        }

        // 3 MACs alterados contra Caja 1 disparan enfriamiento
        let mut alterado = construir_pase_rapido(&clave, caja_1, 1, 1, 0).unwrap();
        alterado[31] ^= 0xff;
        for t in 0..3 {
            assert!(matches!(
                verif.verificar_pase_rapido(&alterado, caja_1, &clave, 1_700_000_100 + t),
                Err(ErrorNfc::MacInvalido)
            ));
        }
        let valido = construir_pase_rapido(&clave, caja_1, 1, 1, 0).unwrap();
        assert!(matches!(
            verif.verificar_pase_rapido(&valido, caja_1, &clave, 1_700_000_105),
            Err(ErrorNfc::RateLimitActivo { .. })
        ));
        // Pasado el enfriamiento, el pase válido entra
        let ok = verif
            .verificar_pase_rapido(&valido, caja_1, &clave, 1_700_000_125)
            .unwrap();
        assert_eq!(ok.seq, 1);

        limpiar_estado(&estado);
    }

    #[test]
    fn unit_pago_ed25519_antireplay_tx_y_expiracion() {
        let estado = archivo_temporal("pago_ed25519");
        limpiar_estado(&estado);
        let (par, pubk) = keypair_test();
        let caja_1 = calcular_dest_id("caja-01");
        let tx_ok = calcular_tx_hash("TX-001|GTQ|45.50");
        let tx_otra = calcular_tx_hash("TX-002|GTQ|99.00");
        let ahora = 1_766_000_000u64;

        let p = ParametrosPago {
            dest_id: caja_1,
            tx_hash: tx_ok,
            ts_unix: ahora,
            ttl_seg: 20,
            nonce: [1, 2, 3, 4, 5, 6, 7, 8],
        };
        let trama = construir_pase_pago_keypair(&par, &p).unwrap();
        assert_eq!(trama.len(), TAM_PASE_PAGO);

        let mut verif = VerificadorNfc::nuevo(&estado, ConfigVerificadorNfc::default());

        // Otra transacción en la misma caja se rechaza sin quemar el nonce
        assert!(matches!(
            verif.verificar_pase_pago(&trama, caja_1, &pubk, Some(tx_otra), ahora + 1),
            Err(ErrorNfc::TransaccionDistinta { .. })
        ));

        // Timestamp demasiado futuro
        assert!(matches!(
            verif.verificar_pase_pago(&trama, caja_1, &pubk, Some(tx_ok), ahora - 10),
            Err(ErrorNfc::TimestampFuturo { .. })
        ));

        // Aceptado en la transacción correcta
        let ok = verif
            .verificar_pase_pago(&trama, caja_1, &pubk, Some(tx_ok), ahora + 2)
            .unwrap();
        assert_eq!(ok.nonce, p.nonce);

        // Replay bloqueado
        assert!(matches!(
            verif.verificar_pase_pago(&trama, caja_1, &pubk, Some(tx_ok), ahora + 3),
            Err(ErrorNfc::ReplayDetectado(_))
        ));

        // Expirado después de ttl + tolerancia
        assert!(matches!(
            verif.verificar_pase_pago(&trama, caja_1, &pubk, Some(tx_ok), ahora + 30),
            Err(ErrorNfc::Expirado { .. })
        ));

        limpiar_estado(&estado);
    }

    #[test]
    fn unit_contador_emisor_persistente_monotono() {
        let ruta = archivo_temporal("contador_emisor");
        limpiar_estado(&ruta);
        let dest = calcular_dest_id("boveda-01");
        let kid = calcular_kid_hmac(&[0x11u8; 32]);

        let c1 = ContadorEmisorPersistente::nuevo(&ruta);
        assert_eq!(c1.siguiente_seq(dest, kid).unwrap(), 1);
        assert_eq!(c1.siguiente_seq(dest, kid).unwrap(), 2);

        // Reapertura tras reinicio continúa en 3
        let c2 = ContadorEmisorPersistente::nuevo(&ruta);
        assert_eq!(c2.siguiente_seq(dest, kid).unwrap(), 3);

        limpiar_estado(&ruta);
    }

    #[test]
    fn e2e_acustico_ultra_turbo_puerta_y_pago_con_proximidad() {
        let estado = archivo_temporal("acustico_ultra_turbo");
        limpiar_estado(&estado);
        let mut verif = VerificadorNfc::nuevo(&estado, ConfigVerificadorNfc::default());

        // 1) Puerta: 1 gota (32 B) en ultra-turbo -> ~0.64 s total
        let clave = [0x7Au8; 32];
        let puerta = calcular_dest_id("puerta-laboratorio");
        let pase_puerta = construir_pase_rapido(&clave, puerta, 10, 1, 3).unwrap();
        let pcm_puerta = emitir_pase_pcm(&pase_puerta, PerfilBanda::UltraDqpsk, 0, 1.0);
        let seg_puerta = (pcm_puerta.len() as f32) / (SAMPLE_RATE as f32);
        assert!(
            seg_puerta < 0.90,
            "Pase rápido debe durar <0.90s, midió {:.2}s",
            seg_puerta
        );

        let rec = decodificar_pase_desde_pcm(&pcm_puerta, PerfilBanda::UltraDqpsk, 0.20).unwrap();
        let ok_puerta = verif
            .verificar_pase_rapido(&rec, puerta, &clave, 1_766_000_000)
            .unwrap();
        assert_eq!(ok_puerta.seq, 10);
        assert_eq!(ok_puerta.param, 3);

        // Grabar y reproducir el mismo audio -> bloqueado por anti-replay
        let rec_replay =
            decodificar_pase_desde_pcm(&pcm_puerta, PerfilBanda::UltraDqpsk, 0.20).unwrap();
        assert!(matches!(
            verif.verificar_pase_rapido(&rec_replay, puerta, &clave, 1_766_000_001),
            Err(ErrorNfc::ReplayDetectado(_))
        ));

        // Modo susurro/lejano rechazado por umbral de proximidad
        let pcm_lejano = emitir_pase_pcm(&pase_puerta, PerfilBanda::UltraDqpsk, 0, 0.08);
        assert!(matches!(
            decodificar_pase_desde_pcm(&pcm_lejano, PerfilBanda::UltraDqpsk, 0.25),
            Err(ErrorNfc::ProximidadInsuficiente { .. })
        ));

        // 2) Pago: 3 gotas (96 B) en ultra-turbo -> ~1.75 s total
        let (par, pubk) = keypair_test();
        let caja = calcular_dest_id("caja-central");
        let tx = calcular_tx_hash("ORDEN-77|GTQ|120.00");
        let params = ParametrosPago {
            dest_id: caja,
            tx_hash: tx,
            ts_unix: 1_766_000_100,
            ttl_seg: 20,
            nonce: generar_nonce_64().unwrap(),
        };
        let pase_pago = construir_pase_pago_keypair(&par, &params).unwrap();
        let pcm_pago = emitir_pase_pcm(&pase_pago, PerfilBanda::UltraDqpsk, 0, 1.0);
        let seg_pago = (pcm_pago.len() as f32) / (SAMPLE_RATE as f32);
        assert!(
            seg_pago < 2.20,
            "Pase de pago debe durar <2.20s, midió {:.2}s",
            seg_pago
        );

        let rec_pago =
            decodificar_pase_desde_pcm(&pcm_pago, PerfilBanda::UltraDqpsk, 0.20).unwrap();
        let ok_pago = verif
            .verificar_pase_pago(&rec_pago, caja, &pubk, Some(tx), 1_766_000_102)
            .unwrap();
        assert_eq!(ok_pago.tx_hash, tx);

        limpiar_estado(&estado);
    }
}
