use crate::cripto::comparar_constante;
use crate::luxnet::{self, IdentidadLux, TAM_CLAVE_PUB, TAM_FIRMA};
use crate::sello::{self, AUTOR_POR_DEFECTO};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::digest;
use ring::hkdf;
use ring::pbkdf2;
use ring::rand::{SecureRandom, SystemRandom};
use std::collections::BTreeMap;
#[cfg(unix)]
use std::ffi::CString;
use std::fmt;
use std::fs::File;
#[cfg(not(unix))]
use std::fs::OpenOptions;
use std::io::Read;
use std::io::Write;
use std::num::NonZeroU32;
use std::ops::Deref;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{compiler_fence, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Cabecera mágica de Bóveda Binaria `.luxb`: "LUX" + UTF-8 'π' (0xCF 0x80) + versión 0x01.
pub const MAGIC_BOVEDA: &[u8; 6] = b"LUX\xCF\x80\x01";
pub const VERSION_BOVEDA: u8 = 0x01;
pub const MAX_BOVEDA_BYTES: usize = 64 * 1024 * 1024;
pub const TAM_BLOQUE_PADDING_DEFECTO: u16 = 4096;
pub const ITERACIONES_PBKDF2_DEFECTO: u32 = 600_000;
pub const MIN_ITERACIONES_PBKDF2: u32 = 100_000;
pub const MAX_ITERACIONES_PBKDF2: u32 = 20_000_000;
pub const TAM_SALT_BOVEDA: usize = 32;
pub const TAM_LLAVE_256: usize = 32;
pub const TAM_CLAVE_AEAD: usize = 32;
pub const MAX_AUTOR_BYTES: usize = sello::MAX_AUTOR_BYTES;
pub const MAX_PERMISOS_AAD_BYTES: usize = 64 * 1024;

pub const DOMINIO_KDF_BOVEDA: &[u8] = b"LUX-BOVEDA-V1-KEY";
pub const DOMINIO_FIRMA_BOVEDA: &[u8] = b"LUX-BOVEDA-FIRMA-V1\0";

/// Primeros 64 bytes exactos de la expansión hexadecimal fraccionaria de π (Nothing-Up-My-Sleeve).
pub const PI_DOMINIO_64: [u8; 64] = [
    0x24, 0x3F, 0x6A, 0x88, 0x85, 0xA3, 0x08, 0xD3, 0x13, 0x19, 0x8A, 0x2E, 0x03, 0x70, 0x73, 0x44,
    0xA4, 0x09, 0x38, 0x22, 0x29, 0x9F, 0x31, 0xD0, 0x08, 0x2E, 0xFA, 0x98, 0xEC, 0x4E, 0x6C, 0x89,
    0x45, 0x28, 0x21, 0xE6, 0x38, 0xD0, 0x13, 0x77, 0xBE, 0x54, 0x66, 0xCF, 0x34, 0xE9, 0x0C, 0x6C,
    0xC0, 0xAC, 0x29, 0xB7, 0xC9, 0x7C, 0x50, 0xDD, 0x3F, 0x84, 0xD5, 0xB5, 0xB5, 0x47, 0x09, 0x17,
];

const CABECERA_FIJA_BYTES: usize = 6 + 1 + 4 + 2 + 8 + TAM_SALT_BOVEDA + TAM_CLAVE_PUB;
const TAG_AEAD_BYTES: usize = 16;
const MIN_CIPHERTEXT_BYTES: usize = 4 + 8 + TAG_AEAD_BYTES;
const MATERIAL_AEAD_BYTES: usize = TAM_CLAVE_AEAD + NONCE_LEN;

struct LongitudHkdfBoveda(usize);

impl hkdf::KeyType for LongitudHkdfBoveda {
    fn len(&self) -> usize {
        self.0
    }
}

/// Sobrescribe un slice con ceros usando escritura volátil y barrera de compilador.
pub fn limpiar_memoria_volatil(datos: &mut [u8]) {
    for byte in datos.iter_mut() {
        // SAFETY: `byte` apunta a un byte válido e inicializado dentro de `&mut [u8]`.
        unsafe {
            std::ptr::write_volatile(byte as *mut u8, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Estado del hardening anti-dump aplicado al proceso actual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EstadoAntidump {
    pub core_desactivado: bool,
    pub no_dumpeable: bool,
}

static ANTIDUMP_PROCESO: std::sync::OnceLock<EstadoAntidump> = std::sync::OnceLock::new();

/// Desactiva volcados de memoria (`RLIMIT_CORE = 0`) y `ptrace`/core-dumps (`PR_SET_DUMPABLE = 0` en Linux/Android).
/// Es idempotente y se invoca automáticamente al manipular llaves o bóvedas `.luxb`.
pub fn activar_proteccion_antidump_proceso() -> EstadoAntidump {
    *ANTIDUMP_PROCESO.get_or_init(|| {
        #[cfg(unix)]
        let core_desactivado = {
            let lim = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: `lim` es una estructura `rlimit` válida en el stack.
            unsafe { libc::setrlimit(libc::RLIMIT_CORE, &lim) == 0 }
        };
        #[cfg(not(unix))]
        let core_desactivado = false;

        #[cfg(any(target_os = "linux", target_os = "android"))]
        let no_dumpeable = {
            // SAFETY: `PR_SET_DUMPABLE` con argumento 0 desactiva core dumps y adjunción `ptrace` no privilegiada.
            unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) == 0 }
        };
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let no_dumpeable = false;

        EstadoAntidump {
            core_desactivado,
            no_dumpeable,
        }
    })
}

#[cfg(unix)]
mod bloqueo_paginas {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    struct RegistroPaginas {
        conteos: HashMap<usize, usize>,
        bloqueadas_mlock: HashMap<usize, bool>,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        marcadas_dontdump: HashMap<usize, bool>,
    }

    fn registro() -> &'static Mutex<RegistroPaginas> {
        static REG: OnceLock<Mutex<RegistroPaginas>> = OnceLock::new();
        REG.get_or_init(|| {
            Mutex::new(RegistroPaginas {
                conteos: HashMap::new(),
                bloqueadas_mlock: HashMap::new(),
                #[cfg(any(target_os = "linux", target_os = "android"))]
                marcadas_dontdump: HashMap::new(),
            })
        })
    }

    pub fn tamano_pagina() -> usize {
        static TAM: OnceLock<usize> = OnceLock::new();
        *TAM.get_or_init(|| {
            // SAFETY: consulta de solo lectura al tamaño de página del sistema.
            let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
            if p > 0 {
                p as usize
            } else {
                4096
            }
        })
    }

    fn rango_paginas(ptr: usize, len: usize) -> Option<(usize, usize, usize)> {
        if ptr == 0 || len == 0 {
            return None;
        }
        let tam = tamano_pagina();
        let inicio = ptr & !(tam - 1);
        let fin_exclusivo = ptr.checked_add(len)?;
        let ultima = (fin_exclusivo - 1) & !(tam - 1);
        Some((inicio, ultima, tam))
    }

    pub fn bloquear(ptr: usize, len: usize) -> Option<(usize, usize)> {
        let (inicio, ultima, tam) = rango_paginas(ptr, len)?;
        let mut reg = registro().lock().unwrap_or_else(|e| e.into_inner());
        let mut pag = inicio;
        loop {
            let es_primera = {
                let c = reg.conteos.entry(pag).or_insert(0);
                let prev = *c;
                *c += 1;
                prev == 0
            };
            if es_primera {
                // SAFETY: `pag` es una página válida que contiene el buffer activo y `tam` es el tamaño de página.
                let ok_mlock = unsafe { libc::mlock(pag as *const libc::c_void, tam) == 0 };
                reg.bloqueadas_mlock.insert(pag, ok_mlock);

                #[cfg(any(target_os = "linux", target_os = "android"))]
                {
                    // SAFETY: `pag` está alineada a página y `tam` es el tamaño de página.
                    let ok_dd = unsafe {
                        libc::madvise(pag as *mut libc::c_void, tam, libc::MADV_DONTDUMP) == 0
                    };
                    reg.marcadas_dontdump.insert(pag, ok_dd);
                }
            }
            if pag == ultima {
                break;
            }
            pag += tam;
        }
        Some((ptr, len))
    }

    pub fn desbloquear(ptr: usize, len: usize) {
        let Some((inicio, ultima, tam)) = rango_paginas(ptr, len) else {
            return;
        };
        let mut reg = registro().lock().unwrap_or_else(|e| e.into_inner());
        let mut pag = inicio;
        loop {
            let liberar = match reg.conteos.get_mut(&pag) {
                Some(c) if *c > 1 => {
                    *c -= 1;
                    false
                }
                Some(_) => {
                    reg.conteos.remove(&pag);
                    true
                }
                None => false,
            };
            if liberar {
                if reg.bloqueadas_mlock.remove(&pag).unwrap_or(false) {
                    // SAFETY: esta página fue bloqueada previamente con `mlock(pag, tam)`.
                    unsafe {
                        let _ = libc::munlock(pag as *const libc::c_void, tam);
                    }
                }
                #[cfg(any(target_os = "linux", target_os = "android"))]
                if reg.marcadas_dontdump.remove(&pag).unwrap_or(false) {
                    // SAFETY: restaura el comportamiento normal de la página tras limpiar el secreto.
                    unsafe {
                        let _ = libc::madvise(pag as *mut libc::c_void, tam, libc::MADV_DODUMP);
                    }
                }
            }
            if pag == ultima {
                break;
            }
            pag += tam;
        }
    }

    #[cfg(test)]
    pub fn conteo_pagina(pag: usize) -> usize {
        registro()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .conteos
            .get(&pag)
            .copied()
            .unwrap_or(0)
    }
}

#[cfg(not(unix))]
mod bloqueo_paginas {
    pub fn bloquear(_ptr: usize, _len: usize) -> Option<(usize, usize)> {
        None
    }

    pub fn desbloquear(_ptr: usize, _len: usize) {}

    #[cfg(test)]
    pub fn tamano_pagina() -> usize {
        4096
    }

    #[cfg(test)]
    pub fn conteo_pagina(_pag: usize) -> usize {
        0
    }
}

/// Wrapper RAII para material secreto o binarios descifrados en RAM; protege páginas y limpia con `write_volatile` en `Drop`.
pub struct BufferSecreto<B: AsRef<[u8]> + AsMut<[u8]> = Vec<u8>> {
    datos: B,
    rango_bloqueado: Option<(usize, usize)>,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> BufferSecreto<B> {
    pub fn como_slice(&self) -> &[u8] {
        self.datos.as_ref()
    }

    pub fn como_mut_slice(&mut self) -> &mut [u8] {
        self.datos.as_mut()
    }

    pub fn len(&self) -> usize {
        self.datos.as_ref().len()
    }

    pub fn is_empty(&self) -> bool {
        self.datos.as_ref().is_empty()
    }
}

impl BufferSecreto<Vec<u8>> {
    pub fn desde_vec(datos: Vec<u8>) -> Self {
        let rango_bloqueado = bloqueo_paginas::bloquear(datos.as_ptr() as usize, datos.len());
        Self {
            datos,
            rango_bloqueado,
        }
    }

    pub fn con_ceros(len: usize) -> Self {
        Self::desde_vec(vec![0u8; len])
    }
}

impl<const N: usize> BufferSecreto<[u8; N]> {
    pub fn arreglo_ceros() -> Self {
        Self {
            datos: [0u8; N],
            rango_bloqueado: None,
        }
    }
}

#[cfg(test)]
impl<'a> BufferSecreto<&'a mut [u8]> {
    pub fn sobre_slice(datos: &'a mut [u8]) -> Self {
        Self {
            datos,
            rango_bloqueado: None,
        }
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Deref for BufferSecreto<B> {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.datos.as_ref()
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> PartialEq for BufferSecreto<B> {
    fn eq(&self, other: &Self) -> bool {
        comparar_constante(self.datos.as_ref(), other.datos.as_ref())
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Eq for BufferSecreto<B> {}

impl<B: AsRef<[u8]> + AsMut<[u8]>> fmt::Debug for BufferSecreto<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BufferSecreto")
            .field("len", &self.datos.as_ref().len())
            .field("datos", &"[REDACTADO]")
            .finish()
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Drop for BufferSecreto<B> {
    fn drop(&mut self) {
        limpiar_memoria_volatil(self.datos.as_mut());
        if let Some((ptr, len)) = self.rango_bloqueado.take() {
            bloqueo_paginas::desbloquear(ptr, len);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ModoBoveda {
    Llave256 = 0x01,
    FrasePbkdf2 = 0x02,
}

impl ModoBoveda {
    fn desde_u8(v: u8) -> Result<Self, String> {
        match v {
            0x01 => Ok(Self::Llave256),
            0x02 => Ok(Self::FrasePbkdf2),
            otro => Err(format!("Modo de bóveda no soportado: 0x{:02x}", otro)),
        }
    }
}

pub enum CredencialBoveda<'a> {
    Llave256(&'a [u8]),
    FrasePbkdf2(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcionesBoveda {
    pub autor: String,
    pub iteraciones_pbkdf2: u32,
    pub tamano_bloque_padding: u16,
    pub timestamp_unix: Option<u64>,
}

impl Default for OpcionesBoveda {
    fn default() -> Self {
        Self {
            autor: AUTOR_POR_DEFECTO.to_string(),
            iteraciones_pbkdf2: ITERACIONES_PBKDF2_DEFECTO,
            tamano_bloque_padding: TAM_BLOQUE_PADDING_DEFECTO,
            timestamp_unix: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReporteBoveda {
    pub version: u8,
    pub modo: ModoBoveda,
    pub iteraciones_pbkdf2: u32,
    pub tamano_bloque_padding: u16,
    pub timestamp_unix: u64,
    pub clave_pub_ed25519: [u8; TAM_CLAVE_PUB],
    pub id_firmante: String,
    pub autor: String,
    pub permisos_aad: String,
    pub tamano_ciphertext: usize,
    pub tamano_total_boveda: usize,
}

#[derive(Debug)]
pub struct WasmDescifrado {
    pub wasm: BufferSecreto,
    pub reporte: ReporteBoveda,
}

struct BovedaParseada<'a> {
    reporte: ReporteBoveda,
    salt: [u8; TAM_SALT_BOVEDA],
    cabecera_bytes: &'a [u8],
    ciphertext: &'a [u8],
    datos_firmados: &'a [u8],
    firma: [u8; TAM_FIRMA],
}

pub fn es_boveda_lux(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC_BOVEDA)
}

/// Calcula la huella SHA-256 hexadecimal (64 chars minúsculas) de un artefacto `.luxb`.
pub fn huella_boveda_sha256(bytes: &[u8]) -> String {
    crate::cripto::sha256_hex(bytes)
}

pub fn generar_llave_256() -> Result<BufferSecreto, String> {
    let _ = activar_proteccion_antidump_proceso();
    let mut llave = BufferSecreto::con_ceros(TAM_LLAVE_256);
    SystemRandom::new()
        .fill(llave.como_mut_slice())
        .map_err(|_| {
            "No se pudo obtener entropía del sistema para generar llave de 256 bits".to_string()
        })?;
    Ok(llave)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FuenteCredencial {
    LlaveArchivo(PathBuf),
    LlaveEnv(String),
    FraseEnv(String),
    RemotaLxp {
        endpoint: String,
        servidor_pub: [u8; TAM_CLAVE_PUB],
        identidad_nodo: Option<PathBuf>,
        relay: Option<String>,
    },
}

pub enum CredencialCargada {
    Llave256(BufferSecreto<[u8; TAM_LLAVE_256]>),
    FrasePbkdf2(BufferSecreto<Vec<u8>>),
}

impl CredencialCargada {
    pub fn como_credencial(&self) -> Result<CredencialBoveda<'_>, String> {
        match self {
            CredencialCargada::Llave256(k) => Ok(CredencialBoveda::Llave256(k.como_slice())),
            CredencialCargada::FrasePbkdf2(f) => {
                let s = std::str::from_utf8(f.como_slice()).map_err(|_| {
                    "La frase de paso en la credencial no es UTF-8 válido".to_string()
                })?;
                Ok(CredencialBoveda::FrasePbkdf2(s))
            }
        }
    }
}

fn nibble_hex_secreto(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!(
            "Carácter hexadecimal inválido en llave de 256 bits: '{}'",
            b as char
        )),
    }
}

/// Codifica exactamente 32 bytes de llave en 64 bytes hexadecimales minúsculas dentro de `BufferSecreto`.
pub fn codificar_llave_hex_secreta(llave: &[u8]) -> Result<BufferSecreto<[u8; 64]>, String> {
    if llave.len() != TAM_LLAVE_256 {
        return Err(format!(
            "La llave debe medir exactamente {} bytes (recibidos: {})",
            TAM_LLAVE_256,
            llave.len()
        ));
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = BufferSecreto::<[u8; 64]>::arreglo_ceros();
    for (i, &b) in llave.iter().enumerate() {
        out.como_mut_slice()[i * 2] = HEX[(b >> 4) as usize];
        out.como_mut_slice()[i * 2 + 1] = HEX[(b & 0x0f) as usize];
    }
    Ok(out)
}

/// Decodifica una llave de 256 bits en hex (64 chars, ignorando espacios/saltos extremos) dentro de `BufferSecreto`.
pub fn decodificar_llave_hex_secreta(
    crudo: &[u8],
) -> Result<BufferSecreto<[u8; TAM_LLAVE_256]>, String> {
    let mut inicio = 0usize;
    let mut fin = crudo.len();
    while inicio < fin && crudo[inicio].is_ascii_whitespace() {
        inicio += 1;
    }
    while fin > inicio && crudo[fin - 1].is_ascii_whitespace() {
        fin -= 1;
    }
    let trimmed = &crudo[inicio..fin];
    if trimmed.len() != TAM_LLAVE_256 * 2 {
        return Err(format!(
            "La llave hexadecimal debe tener exactamente 64 caracteres (recibidos: {})",
            trimmed.len()
        ));
    }
    let mut out = BufferSecreto::<[u8; TAM_LLAVE_256]>::arreglo_ceros();
    for i in 0..TAM_LLAVE_256 {
        let hi = nibble_hex_secreto(trimmed[i * 2])?;
        let lo = nibble_hex_secreto(trimmed[i * 2 + 1])?;
        out.como_mut_slice()[i] = (hi << 4) | lo;
    }
    Ok(out)
}

#[cfg(unix)]
fn ruta_a_cstring_llave(ruta: &Path) -> Result<CString, String> {
    CString::new(ruta.as_os_str().as_bytes()).map_err(|_| {
        format!(
            "Ruta de archivo llave inválida con carácter nulo: '{}'",
            ruta.display()
        )
    })
}

/// Escribe una llave de 256 bits en hex (64 caracteres + LF) rechazando symlinks y aplicando modo `0600`.
pub fn escribir_archivo_llave_seguro(ruta: &Path, llave: &[u8]) -> Result<(), String> {
    let hex = codificar_llave_hex_secreta(llave)?;
    let mut payload = BufferSecreto::<[u8; 65]>::arreglo_ceros();
    payload.como_mut_slice()[..64].copy_from_slice(hex.como_slice());
    payload.como_mut_slice()[64] = b'\n';
    drop(hex);

    if let Some(padre) = ruta.parent() {
        if !padre.as_os_str().is_empty() {
            std::fs::create_dir_all(padre).map_err(|e| {
                format!(
                    "No se pudo crear el directorio para archivo llave '{}': {}",
                    padre.display(),
                    e
                )
            })?;
        }
    }

    #[cfg(unix)]
    {
        let c_ruta = ruta_a_cstring_llave(ruta)?;
        let flags =
            libc::O_WRONLY | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: c_ruta es un CString válido terminado en NUL y vivo durante open().
        let raw = unsafe { libc::open(c_ruta.as_ptr(), flags, 0o600 as libc::c_uint) };
        if raw < 0 {
            let err = std::io::Error::last_os_error();
            return Err(match err.raw_os_error() {
                Some(libc::ELOOP) => format!(
                    "Rechazado archivo llave '{}': es un enlace simbólico (O_NOFOLLOW)",
                    ruta.display()
                ),
                Some(libc::ENXIO) => format!(
                    "Rechazado archivo llave '{}': dispositivo especial o FIFO no permitido",
                    ruta.display()
                ),
                _ => format!(
                    "No se pudo crear archivo llave '{}': {}",
                    ruta.display(),
                    err
                ),
            });
        }
        // SAFETY: raw >= 0 recién devuelto por libc::open con propiedad exclusiva.
        let mut archivo = unsafe { File::from_raw_fd(raw) };
        // SAFETY: libc::stat es una estructura C POD; todo ceros es un patrón de bits válido.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: archivo posee un fd abierto válido y &mut st es un puntero alineado en stack.
        if unsafe { libc::fstat(archivo.as_raw_fd(), &mut st) } != 0 {
            return Err(format!(
                "No se pudo verificar fstat en '{}': {}",
                ruta.display(),
                std::io::Error::last_os_error()
            ));
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(format!(
                "Rechazado archivo llave '{}': no es un archivo regular",
                ruta.display()
            ));
        }
        // SAFETY: archivo posee un descriptor abierto válido sobre un archivo regular verificado.
        if unsafe { libc::fchmod(archivo.as_raw_fd(), 0o600 as libc::mode_t) } != 0 {
            return Err(format!(
                "No se pudieron fijar permisos 0600 en '{}': {}",
                ruta.display(),
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: archivo posee un descriptor abierto en modo escritura (O_WRONLY) válido.
        if unsafe { libc::ftruncate(archivo.as_raw_fd(), 0) } != 0 {
            return Err(format!(
                "No se pudo truncar archivo llave '{}': {}",
                ruta.display(),
                std::io::Error::last_os_error()
            ));
        }
        archivo.write_all(payload.como_slice()).map_err(|e| {
            format!(
                "Error escribiendo archivo llave '{}': {}",
                ruta.display(),
                e
            )
        })?;
        archivo.sync_all().map_err(|e| {
            format!(
                "Error sincronizando archivo llave '{}': {}",
                ruta.display(),
                e
            )
        })?;
    }

    #[cfg(not(unix))]
    {
        if let Ok(meta) = std::fs::symlink_metadata(ruta) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "Rechazado archivo llave '{}': no se permiten enlaces simbólicos",
                    ruta.display()
                ));
            }
            if !meta.file_type().is_file() {
                return Err(format!(
                    "Rechazado archivo llave '{}': no es un archivo regular",
                    ruta.display()
                ));
            }
        }
        let mut archivo = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(ruta)
            .map_err(|e| format!("No se pudo crear archivo llave '{}': {}", ruta.display(), e))?;
        archivo.write_all(payload.como_slice()).map_err(|e| {
            format!(
                "Error escribiendo archivo llave '{}': {}",
                ruta.display(),
                e
            )
        })?;
        archivo.sync_all().map_err(|e| {
            format!(
                "Error sincronizando archivo llave '{}': {}",
                ruta.display(),
                e
            )
        })?;
    }

    Ok(())
}

/// Lee un archivo llave de 256 bits rechazando symlinks, no regulares o permisos >= grupo/otros en Unix.
pub fn leer_archivo_llave_seguro(
    ruta: &Path,
) -> Result<BufferSecreto<[u8; TAM_LLAVE_256]>, String> {
    const MAX_ARCHIVO_LLAVE_BYTES: usize = 4096;

    #[cfg(unix)]
    let mut archivo = {
        let c_ruta = ruta_a_cstring_llave(ruta)?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        // SAFETY: c_ruta es un CString válido terminado en NUL y vivo durante open().
        let raw = unsafe { libc::open(c_ruta.as_ptr(), flags, 0) };
        if raw < 0 {
            let err = std::io::Error::last_os_error();
            return Err(match err.raw_os_error() {
                Some(libc::ELOOP) => format!(
                    "Rechazado archivo llave '{}': es un enlace simbólico (O_NOFOLLOW)",
                    ruta.display()
                ),
                Some(libc::ENXIO) => format!(
                    "Rechazado archivo llave '{}': FIFO o dispositivo especial no permitido",
                    ruta.display()
                ),
                _ => format!(
                    "No se pudo abrir archivo llave '{}': {}",
                    ruta.display(),
                    err
                ),
            });
        }
        // SAFETY: raw >= 0 recién devuelto por libc::open con propiedad exclusiva.
        let archivo = unsafe { File::from_raw_fd(raw) };
        // SAFETY: libc::stat es una estructura C POD; todo ceros es un patrón de bits válido.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: archivo posee un fd abierto válido y &mut st es un puntero alineado en stack.
        if unsafe { libc::fstat(archivo.as_raw_fd(), &mut st) } != 0 {
            return Err(format!(
                "No se pudo verificar fstat en '{}': {}",
                ruta.display(),
                std::io::Error::last_os_error()
            ));
        }
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(format!(
                "Rechazado archivo llave '{}': no es un archivo regular",
                ruta.display()
            ));
        }
        if (st.st_mode & 0o077) != 0 {
            return Err(format!(
                "Permisos inseguros en archivo llave '{}' (modo {:04o}): debe restringirse al dueño (máximo 0600, sin permisos de grupo u otros)",
                ruta.display(),
                st.st_mode & 0o777
            ));
        }
        if st.st_size < 0 || st.st_size as usize > MAX_ARCHIVO_LLAVE_BYTES {
            return Err(format!(
                "El archivo llave '{}' excede el tamaño máximo permitido ({} bytes)",
                ruta.display(),
                MAX_ARCHIVO_LLAVE_BYTES
            ));
        }
        archivo
    };

    #[cfg(not(unix))]
    let mut archivo = {
        let meta = std::fs::symlink_metadata(ruta).map_err(|e| {
            format!(
                "No se pudo inspeccionar archivo llave '{}': {}",
                ruta.display(),
                e
            )
        })?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "Rechazado archivo llave '{}': no se permiten enlaces simbólicos",
                ruta.display()
            ));
        }
        if !meta.file_type().is_file() {
            return Err(format!(
                "Rechazado archivo llave '{}': no es un archivo regular",
                ruta.display()
            ));
        }
        if meta.len() as usize > MAX_ARCHIVO_LLAVE_BYTES {
            return Err(format!(
                "El archivo llave '{}' excede el tamaño máximo permitido ({} bytes)",
                ruta.display(),
                MAX_ARCHIVO_LLAVE_BYTES
            ));
        }
        File::open(ruta)
            .map_err(|e| format!("No se pudo abrir archivo llave '{}': {}", ruta.display(), e))?
    };

    let mut raw_buf = BufferSecreto::con_ceros(MAX_ARCHIVO_LLAVE_BYTES + 1);
    let mut leidos = 0usize;
    loop {
        let n = archivo
            .read(&mut raw_buf.como_mut_slice()[leidos..])
            .map_err(|e| format!("Error leyendo archivo llave '{}': {}", ruta.display(), e))?;
        if n == 0 {
            break;
        }
        leidos += n;
        if leidos > MAX_ARCHIVO_LLAVE_BYTES {
            return Err(format!(
                "El archivo llave '{}' excede el tamaño máximo permitido ({} bytes)",
                ruta.display(),
                MAX_ARCHIVO_LLAVE_BYTES
            ));
        }
    }
    decodificar_llave_hex_secreta(&raw_buf.como_slice()[..leidos])
}

fn leer_env_en_buffer_secreto(
    nombre_var: &str,
    entorno_extra: Option<&BTreeMap<String, String>>,
) -> Result<BufferSecreto<Vec<u8>>, String> {
    if let Some(valor) = entorno_extra.and_then(|m| m.get(nombre_var)) {
        return Ok(BufferSecreto::desde_vec(valor.as_bytes().to_vec()));
    }
    let val = std::env::var(nombre_var).map_err(|_| {
        format!(
            "Variable de entorno '{}' no definida para credencial de bóveda",
            nombre_var
        )
    })?;
    Ok(BufferSecreto::desde_vec(val.into_bytes()))
}

pub fn cargar_credencial_desde_fuente(
    fuente: &FuenteCredencial,
    entorno_extra: Option<&BTreeMap<String, String>>,
) -> Result<CredencialCargada, String> {
    cargar_credencial_para_boveda(fuente, None, entorno_extra)
}

pub fn cargar_credencial_para_boveda(
    fuente: &FuenteCredencial,
    huella_boveda: Option<&str>,
    entorno_extra: Option<&BTreeMap<String, String>>,
) -> Result<CredencialCargada, String> {
    let _ = activar_proteccion_antidump_proceso();
    match fuente {
        FuenteCredencial::LlaveArchivo(ruta) => Ok(CredencialCargada::Llave256(
            leer_archivo_llave_seguro(ruta)?,
        )),
        FuenteCredencial::LlaveEnv(var) => {
            let raw_sec = leer_env_en_buffer_secreto(var, entorno_extra)?;
            let llave = decodificar_llave_hex_secreta(raw_sec.como_slice())
                .map_err(|e| format!("Variable '{}': {}", var, e))?;
            Ok(CredencialCargada::Llave256(llave))
        }
        FuenteCredencial::FraseEnv(var) => {
            let raw_sec = leer_env_en_buffer_secreto(var, entorno_extra)?;
            if raw_sec.is_empty() {
                return Err(format!(
                    "La variable de entorno '{}' contiene una frase de paso vacía",
                    var
                ));
            }
            Ok(CredencialCargada::FrasePbkdf2(raw_sec))
        }
        FuenteCredencial::RemotaLxp {
            endpoint,
            servidor_pub,
            identidad_nodo,
            relay,
        } => {
            let huella = huella_boveda.ok_or_else(|| {
                "El desbloqueo remoto LXP/2 requiere la huella SHA-256 de la bóveda .luxb"
                    .to_string()
            })?;
            let id_str = identidad_nodo
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned());
            let identidad = crate::cargar_o_crear_identidad_cli(id_str)?;
            let llave = crate::boveda_remota::solicitar_llave_remota_lxp(
                endpoint,
                relay.as_deref(),
                servidor_pub,
                &identidad,
                huella,
                crate::boveda_remota::DEFAULT_TIMEOUT_BOVEDA_REMOTA,
            )?;
            Ok(CredencialCargada::Llave256(llave))
        }
    }
}

fn validar_autor_boveda(autor: &str) -> Result<&[u8], String> {
    if autor.trim().is_empty() {
        return Err("El autor de la bóveda no puede estar vacío".to_string());
    }
    let bytes = autor.as_bytes();
    if bytes.len() > MAX_AUTOR_BYTES {
        return Err(format!(
            "El autor excede el máximo de {} bytes UTF-8 (recibidos: {})",
            MAX_AUTOR_BYTES,
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn validar_iteraciones_para_modo(modo: ModoBoveda, iteraciones: u32) -> Result<(), String> {
    match modo {
        ModoBoveda::Llave256 => {
            if iteraciones != 0 {
                return Err(format!(
                    "Modo Llave256 requiere iteraciones_pbkdf2 = 0 (recibido: {})",
                    iteraciones
                ));
            }
        }
        ModoBoveda::FrasePbkdf2 => {
            if iteraciones < MIN_ITERACIONES_PBKDF2 {
                return Err(format!(
                    "Modo FrasePbkdf2 requiere al menos {} iteraciones PBKDF2 (recibido: {})",
                    MIN_ITERACIONES_PBKDF2, iteraciones
                ));
            }
            if iteraciones > MAX_ITERACIONES_PBKDF2 {
                return Err(format!(
                    "iteraciones_pbkdf2 excede el límite seguro de {} (recibido: {})",
                    MAX_ITERACIONES_PBKDF2, iteraciones
                ));
            }
        }
    }
    Ok(())
}

fn construir_mensaje_firma(datos_antes_de_firma: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(
        DOMINIO_FIRMA_BOVEDA.len() + PI_DOMINIO_64.len() + datos_antes_de_firma.len(),
    );
    msg.extend_from_slice(DOMINIO_FIRMA_BOVEDA);
    msg.extend_from_slice(&PI_DOMINIO_64);
    msg.extend_from_slice(datos_antes_de_firma);
    msg
}

fn construir_aad_boveda(cabecera_bytes: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(cabecera_bytes.len() + PI_DOMINIO_64.len());
    aad.extend_from_slice(cabecera_bytes);
    aad.extend_from_slice(&PI_DOMINIO_64);
    aad
}

fn derivar_clave_y_nonce(
    credencial: CredencialBoveda<'_>,
    salt: &[u8; TAM_SALT_BOVEDA],
    modo: ModoBoveda,
    iteraciones_pbkdf2: u32,
) -> Result<(LessSafeKey, Nonce), String> {
    let mut ikm = BufferSecreto::<[u8; TAM_LLAVE_256]>::arreglo_ceros();

    match (modo, credencial) {
        (ModoBoveda::Llave256, CredencialBoveda::Llave256(llave)) => {
            if llave.len() != TAM_LLAVE_256 {
                return Err(format!(
                    "La llave simétrica debe medir exactamente {} bytes (recibidos: {})",
                    TAM_LLAVE_256,
                    llave.len()
                ));
            }
            ikm.como_mut_slice().copy_from_slice(llave);
        }
        (ModoBoveda::FrasePbkdf2, CredencialBoveda::FrasePbkdf2(frase)) => {
            if frase.is_empty() {
                return Err("La frase de paso no puede estar vacía".to_string());
            }
            let n_iter = NonZeroU32::new(iteraciones_pbkdf2)
                .ok_or_else(|| "iteraciones_pbkdf2 debe ser mayor que 0".to_string())?;
            let mut ctx = digest::Context::new(&digest::SHA256);
            ctx.update(&PI_DOMINIO_64);
            ctx.update(salt);
            let salt_pbkdf2 = ctx.finish();

            pbkdf2::derive(
                pbkdf2::PBKDF2_HMAC_SHA256,
                n_iter,
                salt_pbkdf2.as_ref(),
                frase.as_bytes(),
                ikm.como_mut_slice(),
            );
        }
        (ModoBoveda::Llave256, CredencialBoveda::FrasePbkdf2(_)) => {
            return Err("La bóveda está sellada en modo Llave256, no con frase PBKDF2".to_string());
        }
        (ModoBoveda::FrasePbkdf2, CredencialBoveda::Llave256(_)) => {
            return Err("La bóveda está sellada con frase PBKDF2, no con Llave256".to_string());
        }
    }

    let mut info = Vec::with_capacity(DOMINIO_KDF_BOVEDA.len() + PI_DOMINIO_64.len() + 1 + 4);
    info.extend_from_slice(DOMINIO_KDF_BOVEDA);
    info.extend_from_slice(&PI_DOMINIO_64);
    info.push(modo as u8);
    info.extend_from_slice(&iteraciones_pbkdf2.to_le_bytes());

    let hkdf_salt = hkdf::Salt::new(hkdf::HKDF_SHA256, salt);
    let prk = hkdf_salt.extract(ikm.como_slice());
    let info_slices = [info.as_slice()];
    let okm = prk
        .expand(&info_slices, LongitudHkdfBoveda(MATERIAL_AEAD_BYTES))
        .map_err(|_| "Error expandiendo material de claves HKDF-SHA256 en bóveda".to_string())?;

    let mut material = BufferSecreto::<[u8; MATERIAL_AEAD_BYTES]>::arreglo_ceros();
    okm.fill(material.como_mut_slice())
        .map_err(|_| "Error leyendo clave y nonce HKDF-SHA256 en bóveda".to_string())?;

    let mut clave_bytes = BufferSecreto::<[u8; TAM_CLAVE_AEAD]>::arreglo_ceros();
    let mut nonce_bytes = BufferSecreto::<[u8; NONCE_LEN]>::arreglo_ceros();
    clave_bytes
        .como_mut_slice()
        .copy_from_slice(&material[0..TAM_CLAVE_AEAD]);
    nonce_bytes
        .como_mut_slice()
        .copy_from_slice(&material[TAM_CLAVE_AEAD..MATERIAL_AEAD_BYTES]);

    let unbound = UnboundKey::new(&CHACHA20_POLY1305, clave_bytes.como_slice())
        .map_err(|_| "Error creando clave ChaCha20-Poly1305".to_string())?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes.datos);
    Ok((LessSafeKey::new(unbound), nonce))
}

pub fn sellar_boveda(
    wasm: &[u8],
    identidad: &IdentidadLux,
    credencial: CredencialBoveda<'_>,
    opciones: &OpcionesBoveda,
) -> Result<Vec<u8>, String> {
    let _ = activar_proteccion_antidump_proceso();
    let permisos = sello::extraer_permisos_wasm(wasm)?;
    let permisos_bytes = permisos.as_bytes();
    if permisos_bytes.len() > MAX_PERMISOS_AAD_BYTES {
        return Err(format!(
            "La sección 'lux.permisos' excede el máximo de {} bytes (recibidos: {})",
            MAX_PERMISOS_AAD_BYTES,
            permisos_bytes.len()
        ));
    }

    let autor_bytes = validar_autor_boveda(&opciones.autor)?;
    if opciones.tamano_bloque_padding == 0 {
        return Err("tamano_bloque_padding debe ser mayor que 0".to_string());
    }

    let (modo, iteraciones_pbkdf2) = match &credencial {
        CredencialBoveda::Llave256(llave) => {
            if llave.len() != TAM_LLAVE_256 {
                return Err(format!(
                    "La llave simétrica debe medir exactamente {} bytes (recibidos: {})",
                    TAM_LLAVE_256,
                    llave.len()
                ));
            }
            (ModoBoveda::Llave256, 0)
        }
        CredencialBoveda::FrasePbkdf2(frase) => {
            if frase.is_empty() {
                return Err("La frase de paso no puede estar vacía".to_string());
            }
            let iters = opciones.iteraciones_pbkdf2;
            validar_iteraciones_para_modo(ModoBoveda::FrasePbkdf2, iters)?;
            (ModoBoveda::FrasePbkdf2, iters)
        }
    };

    let wasm_len_u32 = u32::try_from(wasm.len())
        .map_err(|_| "El binario WASM excede el tamaño máximo representable (u32)".to_string())?;
    let bloque = opciones.tamano_bloque_padding as usize;
    let payload_min = 4usize
        .checked_add(wasm.len())
        .ok_or_else(|| "Desbordamiento calculando tamaño con padding".to_string())?;
    let padded_len = payload_min
        .div_ceil(bloque)
        .checked_mul(bloque)
        .ok_or_else(|| "Desbordamiento alineando payload al bloque de padding".to_string())?;
    let ciphertext_len = padded_len
        .checked_add(TAG_AEAD_BYTES)
        .ok_or_else(|| "Desbordamiento calculando tamaño de ciphertext".to_string())?;

    let cabecera_len = CABECERA_FIJA_BYTES + 2 + autor_bytes.len() + 4 + permisos_bytes.len();
    let total_estimado = cabecera_len
        .checked_add(4)
        .and_then(|n| n.checked_add(ciphertext_len))
        .and_then(|n| n.checked_add(TAM_FIRMA))
        .ok_or_else(|| "Desbordamiento calculando tamaño total de bóveda".to_string())?;
    if total_estimado > MAX_BOVEDA_BYTES {
        return Err(format!(
            "La bóveda resultante ({} bytes) excede MAX_BOVEDA_BYTES ({} bytes)",
            total_estimado, MAX_BOVEDA_BYTES
        ));
    }

    let rng = SystemRandom::new();
    let mut salt = [0u8; TAM_SALT_BOVEDA];
    rng.fill(&mut salt)
        .map_err(|_| "Error generando salt aleatorio para la bóveda".to_string())?;

    let timestamp_unix = opciones.timestamp_unix.unwrap_or_else(|| {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    });

    let mut salida = Vec::with_capacity(total_estimado);
    salida.extend_from_slice(MAGIC_BOVEDA);
    salida.push(modo as u8);
    salida.extend_from_slice(&iteraciones_pbkdf2.to_le_bytes());
    salida.extend_from_slice(&opciones.tamano_bloque_padding.to_le_bytes());
    salida.extend_from_slice(&timestamp_unix.to_le_bytes());
    salida.extend_from_slice(&salt);
    salida.extend_from_slice(identidad.clave_publica());
    salida.extend_from_slice(&(autor_bytes.len() as u16).to_le_bytes());
    salida.extend_from_slice(autor_bytes);
    salida.extend_from_slice(&(permisos_bytes.len() as u32).to_le_bytes());
    salida.extend_from_slice(permisos_bytes);

    let aad = construir_aad_boveda(&salida);
    let (clave_aead, nonce) = derivar_clave_y_nonce(credencial, &salt, modo, iteraciones_pbkdf2)?;

    let mut trabajo = Vec::with_capacity(ciphertext_len);
    trabajo.resize(padded_len, 0);
    trabajo[0..4].copy_from_slice(&wasm_len_u32.to_le_bytes());
    trabajo[4..4 + wasm.len()].copy_from_slice(wasm);
    rng.fill(&mut trabajo[4 + wasm.len()..padded_len])
        .map_err(|_| "Error generando padding CSPRNG para la bóveda".to_string())?;

    let mut buf_trabajo = BufferSecreto::desde_vec(trabajo);
    clave_aead
        .seal_in_place_append_tag(nonce, Aad::from(aad.as_slice()), &mut buf_trabajo.datos)
        .map_err(|_| "Error cifrando payload WASM con ChaCha20-Poly1305".to_string())?;

    let ct_len_u32 =
        u32::try_from(buf_trabajo.len()).map_err(|_| "Ciphertext excede límite u32".to_string())?;
    salida.extend_from_slice(&ct_len_u32.to_le_bytes());
    salida.extend_from_slice(buf_trabajo.como_slice());
    drop(buf_trabajo);

    let msg_firma = construir_mensaje_firma(&salida);
    let firma = identidad.firmar(&msg_firma);
    salida.extend_from_slice(&firma);

    Ok(salida)
}

fn leer_u16_le(bytes: &[u8], pos: &mut usize) -> Result<u16, String> {
    let fin = pos
        .checked_add(2)
        .ok_or_else(|| "Desbordamiento leyendo u16 en bóveda".to_string())?;
    let slice = bytes
        .get(*pos..fin)
        .ok_or_else(|| "Bóveda truncada al leer u16".to_string())?;
    *pos = fin;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn leer_u32_le(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
    let fin = pos
        .checked_add(4)
        .ok_or_else(|| "Desbordamiento leyendo u32 en bóveda".to_string())?;
    let slice = bytes
        .get(*pos..fin)
        .ok_or_else(|| "Bóveda truncada al leer u32".to_string())?;
    *pos = fin;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn leer_u64_le(bytes: &[u8], pos: &mut usize) -> Result<u64, String> {
    let fin = pos
        .checked_add(8)
        .ok_or_else(|| "Desbordamiento leyendo u64 en bóveda".to_string())?;
    let slice = bytes
        .get(*pos..fin)
        .ok_or_else(|| "Bóveda truncada al leer u64".to_string())?;
    *pos = fin;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(slice);
    Ok(u64::from_le_bytes(arr))
}

fn parsear_boveda(bytes: &[u8]) -> Result<BovedaParseada<'_>, String> {
    if bytes.len() > MAX_BOVEDA_BYTES {
        return Err(format!(
            "La bóveda ({} bytes) excede MAX_BOVEDA_BYTES ({} bytes)",
            bytes.len(),
            MAX_BOVEDA_BYTES
        ));
    }
    let min_total = CABECERA_FIJA_BYTES + 2 + 1 + 4 + 4 + MIN_CIPHERTEXT_BYTES + TAM_FIRMA;
    if bytes.len() < min_total {
        return Err("Archivo .luxb truncado o demasiado corto".to_string());
    }
    if &bytes[0..MAGIC_BOVEDA.len()] != MAGIC_BOVEDA {
        return Err("Cabecera mágica .luxb inválida o versión no soportada".to_string());
    }

    let mut pos = MAGIC_BOVEDA.len();
    let modo = ModoBoveda::desde_u8(bytes[pos])?;
    pos += 1;

    let iteraciones_pbkdf2 = leer_u32_le(bytes, &mut pos)?;
    validar_iteraciones_para_modo(modo, iteraciones_pbkdf2)?;

    let tamano_bloque_padding = leer_u16_le(bytes, &mut pos)?;
    if tamano_bloque_padding == 0 {
        return Err("tamano_bloque_padding inválido (0) en cabecera .luxb".to_string());
    }

    let timestamp_unix = leer_u64_le(bytes, &mut pos)?;

    let mut salt = [0u8; TAM_SALT_BOVEDA];
    salt.copy_from_slice(&bytes[pos..pos + TAM_SALT_BOVEDA]);
    pos += TAM_SALT_BOVEDA;

    let mut clave_pub_ed25519 = [0u8; TAM_CLAVE_PUB];
    clave_pub_ed25519.copy_from_slice(&bytes[pos..pos + TAM_CLAVE_PUB]);
    pos += TAM_CLAVE_PUB;

    let autor_len = leer_u16_le(bytes, &mut pos)? as usize;
    if autor_len == 0 || autor_len > MAX_AUTOR_BYTES {
        return Err(format!(
            "Longitud de autor inválida en bóveda: {}",
            autor_len
        ));
    }
    let autor_fin = pos
        .checked_add(autor_len)
        .ok_or_else(|| "Desbordamiento leyendo autor en bóveda".to_string())?;
    let autor_slice = bytes
        .get(pos..autor_fin)
        .ok_or_else(|| "Bóveda truncada en campo autor".to_string())?;
    let autor = std::str::from_utf8(autor_slice)
        .map_err(|_| "Campo autor en bóveda no es UTF-8 válido".to_string())?
        .to_string();
    let _ = validar_autor_boveda(&autor)?;
    pos = autor_fin;

    let permisos_len = leer_u32_le(bytes, &mut pos)? as usize;
    if permisos_len > MAX_PERMISOS_AAD_BYTES {
        return Err(format!(
            "Longitud de permisos_aad ({}) excede el máximo permitido ({})",
            permisos_len, MAX_PERMISOS_AAD_BYTES
        ));
    }
    let permisos_fin = pos
        .checked_add(permisos_len)
        .ok_or_else(|| "Desbordamiento leyendo permisos_aad en bóveda".to_string())?;
    let permisos_slice = bytes
        .get(pos..permisos_fin)
        .ok_or_else(|| "Bóveda truncada en campo permisos_aad".to_string())?;
    let permisos_aad = std::str::from_utf8(permisos_slice)
        .map_err(|_| "Campo permisos_aad en bóveda no es UTF-8 válido".to_string())?
        .to_string();
    pos = permisos_fin;

    let cabecera_bytes = &bytes[0..pos];

    let len_ciphertext = leer_u32_le(bytes, &mut pos)? as usize;
    if !(MIN_CIPHERTEXT_BYTES..=MAX_BOVEDA_BYTES).contains(&len_ciphertext) {
        return Err(format!(
            "Longitud de ciphertext inválida en bóveda: {}",
            len_ciphertext
        ));
    }
    let bloque = tamano_bloque_padding as usize;
    if !(len_ciphertext - TAG_AEAD_BYTES).is_multiple_of(bloque) {
        return Err("Longitud de ciphertext inconsistente con tamano_bloque_padding".to_string());
    }

    let ct_fin = pos
        .checked_add(len_ciphertext)
        .ok_or_else(|| "Desbordamiento leyendo ciphertext en bóveda".to_string())?;
    let esperado_total = ct_fin
        .checked_add(TAM_FIRMA)
        .ok_or_else(|| "Desbordamiento calculando fin de bóveda".to_string())?;
    if bytes.len() < esperado_total {
        return Err("Bóveda truncada en ciphertext o firma Ed25519".to_string());
    }
    if bytes.len() > esperado_total {
        return Err("Bytes sobrantes después de la firma Ed25519 en la bóveda".to_string());
    }

    let ciphertext = &bytes[pos..ct_fin];
    let datos_firmados = &bytes[0..ct_fin];
    let mut firma = [0u8; TAM_FIRMA];
    firma.copy_from_slice(&bytes[ct_fin..esperado_total]);

    let reporte = ReporteBoveda {
        version: VERSION_BOVEDA,
        modo,
        iteraciones_pbkdf2,
        tamano_bloque_padding,
        timestamp_unix,
        clave_pub_ed25519,
        id_firmante: format!("@{}", luxnet::a_hex(&clave_pub_ed25519)),
        autor,
        permisos_aad,
        tamano_ciphertext: len_ciphertext,
        tamano_total_boveda: bytes.len(),
    };

    Ok(BovedaParseada {
        reporte,
        salt,
        cabecera_bytes,
        ciphertext,
        datos_firmados,
        firma,
    })
}

fn verificar_firma_parseada(
    parseada: &BovedaParseada<'_>,
    clave_esperada: Option<&[u8; TAM_CLAVE_PUB]>,
) -> Result<(), String> {
    if let Some(esperada) = clave_esperada {
        if !comparar_constante(&parseada.reporte.clave_pub_ed25519, esperada) {
            return Err(format!(
                "Firmante de bóveda no confiable: pertenece a {}, se esperaba @{}",
                parseada.reporte.id_firmante,
                luxnet::a_hex(esperada)
            ));
        }
    }

    let msg_firma = construir_mensaje_firma(parseada.datos_firmados);
    IdentidadLux::verificar_firma(
        &parseada.reporte.clave_pub_ed25519,
        &msg_firma,
        &parseada.firma,
    )
    .map_err(|_| {
        "Firma Ed25519 inválida en bóveda .luxb: cabecera o ciphertext alterados".to_string()
    })
}

pub fn inspeccionar_boveda(
    bytes: &[u8],
    clave_esperada: Option<&[u8; 32]>,
) -> Result<ReporteBoveda, String> {
    let parseada = parsear_boveda(bytes)?;
    verificar_firma_parseada(&parseada, clave_esperada)?;
    Ok(parseada.reporte)
}

pub fn abrir_boveda(
    bytes: &[u8],
    credencial: CredencialBoveda<'_>,
    clave_esperada: Option<&[u8; 32]>,
) -> Result<WasmDescifrado, String> {
    let _ = activar_proteccion_antidump_proceso();
    let parseada = parsear_boveda(bytes)?;
    // Encrypt-then-Sign: verificar firma primero antes de derivar claves o tocar AEAD.
    verificar_firma_parseada(&parseada, clave_esperada)?;

    let (clave_aead, nonce) = derivar_clave_y_nonce(
        credencial,
        &parseada.salt,
        parseada.reporte.modo,
        parseada.reporte.iteraciones_pbkdf2,
    )?;

    let aad = construir_aad_boveda(parseada.cabecera_bytes);
    let mut buf_descifrado = BufferSecreto::desde_vec(parseada.ciphertext.to_vec());
    let plano = clave_aead
        .open_in_place(
            nonce,
            Aad::from(aad.as_slice()),
            buf_descifrado.como_mut_slice(),
        )
        .map_err(|_| {
            "Error descifrando bóveda .luxb: credencial incorrecta o AAD/ciphertext corrupto"
                .to_string()
        })?;

    if plano.len() < 4 {
        return Err("Payload descifrado demasiado corto en bóveda .luxb".to_string());
    }
    let real_len = u32::from_le_bytes([plano[0], plano[1], plano[2], plano[3]]) as usize;
    let bloque = parseada.reporte.tamano_bloque_padding as usize;
    let payload_necesario = 4usize
        .checked_add(real_len)
        .ok_or_else(|| "Desbordamiento en tamaño real WASM".to_string())?;
    if real_len < 8 || payload_necesario > plano.len() {
        return Err("Longitud real WASM inválida dentro de la bóveda .luxb".to_string());
    }
    let alineado_esperado = payload_necesario
        .div_ceil(bloque)
        .checked_mul(bloque)
        .ok_or_else(|| "Desbordamiento verificando alineación de padding".to_string())?;
    if alineado_esperado != plano.len() {
        return Err("Padding inválido o inconsistente dentro de la bóveda .luxb".to_string());
    }

    let wasm_slice = &plano[4..payload_necesario];
    let permisos_reales = sello::extraer_permisos_wasm(wasm_slice)?;
    if permisos_reales != parseada.reporte.permisos_aad {
        return Err(format!(
            "Inconsistencia de permisos: AAD declara '{}' pero el WASM descifrado declara '{}'",
            parseada.reporte.permisos_aad, permisos_reales
        ));
    }

    let wasm_seguro = BufferSecreto::desde_vec(wasm_slice.to_vec());
    drop(buf_descifrado);

    Ok(WasmDescifrado {
        wasm: wasm_seguro,
        reporte: parseada.reporte,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ejecutor;
    use std::borrow::Cow;
    use std::time::Instant;
    use wasm_encoder::{CustomSection, Section};

    fn mod_pow_u128(base: u128, mut exp: u32, modulus: u128) -> u128 {
        if modulus <= 1 {
            return 0;
        }
        let mut res = 1u128;
        let mut b = base % modulus;
        while exp > 0 {
            if exp & 1 == 1 {
                res = (res * b) % modulus;
            }
            b = (b * b) % modulus;
            exp >>= 1;
        }
        res
    }

    fn serie_bbp_q64(d: usize, j: u64) -> u64 {
        let mut suma: u64 = 0;
        for k in 0..=d {
            let m = 8 * (k as u128) + (j as u128);
            let r = mod_pow_u128(16, (d - k) as u32, m);
            let frac = ((r << 64) / m) as u64;
            suma = suma.wrapping_add(frac);
        }
        for k in (d + 1)..=(d + 15) {
            let m = 8 * (k as u128) + (j as u128);
            let shift = 64 - 4 * (k - d);
            let num = 1u128 << shift;
            let frac = (num / m) as u64;
            if frac == 0 {
                break;
            }
            suma = suma.wrapping_add(frac);
        }
        suma
    }

    fn bbp_hex_digito_pi(d: usize) -> u8 {
        let s1 = serie_bbp_q64(d, 1);
        let s4 = serie_bbp_q64(d, 4);
        let s5 = serie_bbp_q64(d, 5);
        let s6 = serie_bbp_q64(d, 6);
        let x = s1
            .wrapping_mul(4)
            .wrapping_sub(s4.wrapping_mul(2))
            .wrapping_sub(s5)
            .wrapping_sub(s6);
        (x >> 60) as u8
    }

    fn compilar_wasm_consola(extra_mensaje: &str) -> Vec<u8> {
        let codigo = format!(
            r#"
            pide consola
            muestra "{}"
            "#,
            extra_mensaje
        );
        let (wasm, _) = crate::compilar_fuente(&codigo).expect("debe compilar wasm con consola");
        wasm
    }

    #[test]
    fn test_v47_pi_dominio_64_verificacion_bbp() {
        for (idx, &esperado) in PI_DOMINIO_64.iter().enumerate() {
            let hi = bbp_hex_digito_pi(idx * 2);
            let lo = bbp_hex_digito_pi(idx * 2 + 1);
            let calculado = (hi << 4) | lo;
            assert_eq!(
                calculado, esperado,
                "BBP no coincide en el byte {}: esperado 0x{:02X}, calculado 0x{:02X}",
                idx, esperado, calculado
            );
        }
    }

    #[test]
    fn test_v47_boveda_roundtrip_llave256_y_pbkdf2_con_wasm_real() {
        let wasm = compilar_wasm_consola("hola boveda v47");
        assert!(!es_boveda_lux(&wasm));

        let id = IdentidadLux::generar().expect("identidad Ed25519");
        let llave = generar_llave_256().expect("generar llave 256");
        assert_eq!(llave.len(), 32);

        // 1. Modo Llave256
        let opts_llave = OpcionesBoveda {
            autor: "EquipoLux".to_string(),
            timestamp_unix: Some(1_760_000_123),
            ..OpcionesBoveda::default()
        };
        let boveda_k = sellar_boveda(
            &wasm,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts_llave,
        )
        .expect("sellar bóveda con Llave256");
        assert!(es_boveda_lux(&boveda_k));

        let rep_k = inspeccionar_boveda(&boveda_k, Some(id.clave_publica()))
            .expect("inspeccionar bóveda Llave256");
        assert_eq!(rep_k.version, VERSION_BOVEDA);
        assert_eq!(rep_k.modo, ModoBoveda::Llave256);
        assert_eq!(rep_k.iteraciones_pbkdf2, 0);
        assert_eq!(rep_k.tamano_bloque_padding, 4096);
        assert_eq!(rep_k.timestamp_unix, 1_760_000_123);
        assert_eq!(rep_k.autor, "EquipoLux");
        assert_eq!(rep_k.permisos_aad, "consola");
        assert_eq!(rep_k.id_firmante, id.id());

        let desc_k = abrir_boveda(
            &boveda_k,
            CredencialBoveda::Llave256(llave.como_slice()),
            Some(id.clave_publica()),
        )
        .expect("abrir bóveda Llave256");
        assert_eq!(desc_k.wasm.como_slice(), wasm.as_slice());
        assert_eq!(desc_k.reporte, rep_k);

        let caps_aad = crate::ast::Capacidades::desde_permisos(Some(&desc_k.reporte.permisos_aad));
        let salida =
            ejecutor::ejecutar_wasm_capturado(desc_k.wasm.como_slice(), &caps_aad, vec![], "")
                .expect("ejecutar wasm descifrado con permisos de AAD");
        assert_eq!(salida, "hola boveda v47\n");

        // 2. Modo FrasePbkdf2 con iteraciones por defecto (600_000)
        let opts_frase = OpcionesBoveda::default();
        let boveda_f = sellar_boveda(
            &wasm,
            &id,
            CredencialBoveda::FrasePbkdf2("clave-maestra-soberana-v47!"),
            &opts_frase,
        )
        .expect("sellar bóveda con FrasePbkdf2");
        assert!(es_boveda_lux(&boveda_f));

        let rep_f = inspeccionar_boveda(&boveda_f, None).expect("inspeccionar bóveda PBKDF2");
        assert_eq!(rep_f.modo, ModoBoveda::FrasePbkdf2);
        assert_eq!(rep_f.iteraciones_pbkdf2, ITERACIONES_PBKDF2_DEFECTO);
        assert_eq!(rep_f.permisos_aad, "consola");

        let desc_f = abrir_boveda(
            &boveda_f,
            CredencialBoveda::FrasePbkdf2("clave-maestra-soberana-v47!"),
            Some(id.clave_publica()),
        )
        .expect("abrir bóveda PBKDF2");
        assert_eq!(desc_f.wasm.como_slice(), wasm.as_slice());
    }

    #[test]
    fn test_v47_boveda_rechaza_manipulaciones_credenciales_y_truncamientos() {
        let wasm = compilar_wasm_consola("integridad");
        let id = IdentidadLux::generar().expect("identidad A");
        let otra_id = IdentidadLux::generar().expect("identidad B");
        let llave = generar_llave_256().expect("llave A");
        let otra_llave = generar_llave_256().expect("llave B");

        let boveda = sellar_boveda(
            &wasm,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &OpcionesBoveda::default(),
        )
        .expect("sellar bóveda");

        // (a) 1 bit alterado en el ciphertext
        {
            let mut mutada = boveda.clone();
            let pos_ct = mutada.len() - TAM_FIRMA - 10;
            mutada[pos_ct] ^= 0x01;
            assert!(inspeccionar_boveda(&mutada, None).is_err());
            assert!(
                abrir_boveda(
                    &mutada,
                    CredencialBoveda::Llave256(llave.como_slice()),
                    None
                )
                .is_err(),
                "(a) debió rechazar 1 bit alterado en ciphertext"
            );
        }

        // Verificar que un fallo de firma aborta ANTES de PBKDF2 incluso con cabecera de 15M rondas
        {
            let mut boveda_cara = boveda.clone();
            boveda_cara[MAGIC_BOVEDA.len()] = ModoBoveda::FrasePbkdf2 as u8;
            boveda_cara[MAGIC_BOVEDA.len() + 1..MAGIC_BOVEDA.len() + 5]
                .copy_from_slice(&15_000_000u32.to_le_bytes());

            let inicio = Instant::now();
            let err = abrir_boveda(&boveda_cara, CredencialBoveda::FrasePbkdf2("secreto"), None)
                .expect_err("firma alterada debe fallar rápido");
            assert!(err.contains("Firma Ed25519"), "error: {}", err);
            assert!(
                inicio.elapsed().as_millis() < 200,
                "no debió ejecutar 15M PBKDF2 tras fallo de firma ({:?})",
                inicio.elapsed()
            );
        }

        // (b) 1 bit alterado en permisos_aad y en cabecera (autor, magic, salt)
        {
            let pos_perm = boveda
                .windows(b"consola".len())
                .position(|w| w == b"consola")
                .expect("encontrar consola en cabecera");
            let mut mut_perm = boveda.clone();
            mut_perm[pos_perm] ^= 0x01;
            assert!(
                abrir_boveda(
                    &mut_perm,
                    CredencialBoveda::Llave256(llave.como_slice()),
                    None
                )
                .is_err(),
                "(b1) debió rechazar 1 bit alterado en permisos_aad"
            );

            let pos_autor = boveda
                .windows(AUTOR_POR_DEFECTO.len())
                .position(|w| w == AUTOR_POR_DEFECTO.as_bytes())
                .expect("encontrar autor");
            let mut mut_autor = boveda.clone();
            mut_autor[pos_autor] ^= 0x01;
            assert!(
                abrir_boveda(
                    &mut_autor,
                    CredencialBoveda::Llave256(llave.como_slice()),
                    None
                )
                .is_err(),
                "(b2) debió rechazar alteración en autor"
            );

            let mut mut_magic = boveda.clone();
            mut_magic[0] ^= 0x01;
            assert!(
                abrir_boveda(
                    &mut_magic,
                    CredencialBoveda::Llave256(llave.como_slice()),
                    None
                )
                .is_err(),
                "(b3) debió rechazar alteración en magic"
            );
        }

        // (b4) AEAD rechaza AAD alterado incluso si se recalculase firma externa y
        // chequeo de permisos detecta discrepancia entre permisos_aad y WASM interno.
        {
            let parsed = parsear_boveda(&boveda).expect("parsear");
            let (clave, nonce) = derivar_clave_y_nonce(
                CredencialBoveda::Llave256(llave.como_slice()),
                &parsed.salt,
                parsed.reporte.modo,
                parsed.reporte.iteraciones_pbkdf2,
            )
            .expect("derivar");
            let mut aad_alterado = construir_aad_boveda(parsed.cabecera_bytes);
            let idx_aad = aad_alterado.len() - 65;
            aad_alterado[idx_aad] ^= 0x01;
            let mut ct_copy = parsed.ciphertext.to_vec();
            assert!(
                clave
                    .open_in_place(nonce, Aad::from(aad_alterado.as_slice()), &mut ct_copy)
                    .is_err(),
                "ChaCha20-Poly1305 debe fallar si cambia el AAD"
            );

            // Discrepancia entre permisos_aad de cabecera y lux.permisos del WASM descifrado
            let (wasm_puro, _) =
                crate::compilar_fuente("sea x = 42\n").expect("compilar wasm puro");
            let bloque = parsed.reporte.tamano_bloque_padding as usize;
            let min_len = 4 + wasm_puro.len();
            let padded_len = min_len.div_ceil(bloque) * bloque;
            let mut payload = vec![0u8; padded_len];
            payload[0..4].copy_from_slice(&(wasm_puro.len() as u32).to_le_bytes());
            payload[4..4 + wasm_puro.len()].copy_from_slice(&wasm_puro);
            let (clave2, nonce2) = derivar_clave_y_nonce(
                CredencialBoveda::Llave256(llave.como_slice()),
                &parsed.salt,
                parsed.reporte.modo,
                parsed.reporte.iteraciones_pbkdf2,
            )
            .expect("derivar 2");
            let aad_ok = construir_aad_boveda(parsed.cabecera_bytes);
            clave2
                .seal_in_place_append_tag(nonce2, Aad::from(aad_ok.as_slice()), &mut payload)
                .expect("cifrar");
            let mut forged = parsed.cabecera_bytes.to_vec();
            forged.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            forged.extend_from_slice(&payload);
            let firma_f = id.firmar(&construir_mensaje_firma(&forged));
            forged.extend_from_slice(&firma_f);

            let err_perm = abrir_boveda(
                &forged,
                CredencialBoveda::Llave256(llave.como_slice()),
                Some(id.clave_publica()),
            )
            .expect_err("debe detectar discrepancia entre permisos_aad y WASM descifrado");
            assert!(
                err_perm.contains("Inconsistencia de permisos"),
                "{}",
                err_perm
            );
        }

        // (c) Firma de otra identidad cuando se exige clave esperada
        {
            let err_insp = inspeccionar_boveda(&boveda, Some(otra_id.clave_publica()))
                .expect_err("inspeccionar debe rechazar firmante no confiable");
            assert!(
                err_insp.contains("Firmante de bóveda no confiable"),
                "{}",
                err_insp
            );
            assert!(
                abrir_boveda(
                    &boveda,
                    CredencialBoveda::Llave256(llave.como_slice()),
                    Some(otra_id.clave_publica())
                )
                .is_err(),
                "(c) abrir debe rechazar clave esperada distinta"
            );
        }

        // (d) Llave incorrecta, frase incorrecta o credencial de modo distinto
        {
            assert!(
                abrir_boveda(
                    &boveda,
                    CredencialBoveda::Llave256(otra_llave.como_slice()),
                    None
                )
                .is_err(),
                "(d1) llave incorrecta debe fallar"
            );
            assert!(
                abrir_boveda(&boveda, CredencialBoveda::Llave256(&[1u8; 16]), None).is_err(),
                "(d2) llave de longitud != 32 debe fallar"
            );
            assert!(
                abrir_boveda(&boveda, CredencialBoveda::FrasePbkdf2("otra"), None).is_err(),
                "(d3) frase en bóveda Llave256 debe fallar"
            );

            let opts_fast = OpcionesBoveda {
                iteraciones_pbkdf2: MIN_ITERACIONES_PBKDF2,
                ..OpcionesBoveda::default()
            };
            let boveda_f = sellar_boveda(
                &wasm,
                &id,
                CredencialBoveda::FrasePbkdf2("frase-correcta"),
                &opts_fast,
            )
            .expect("sellar pbkdf2");
            assert!(
                abrir_boveda(&boveda_f, CredencialBoveda::FrasePbkdf2("frase-mala"), None).is_err(),
                "(d4) frase incorrecta debe fallar"
            );
            assert!(
                abrir_boveda(
                    &boveda_f,
                    CredencialBoveda::Llave256(llave.como_slice()),
                    None
                )
                .is_err(),
                "(d5) llave en bóveda FrasePbkdf2 debe fallar"
            );
        }

        // (e) Truncamiento, bytes extra y longitudes gigantes anti-OOM
        {
            for &corte in &[0usize, 5, 40, boveda.len() - 65, boveda.len() - 1] {
                assert!(
                    parsear_boveda(&boveda[..corte]).is_err(),
                    "(e1) truncado a {} bytes debió fallar",
                    corte
                );
            }

            let mut con_cola = boveda.clone();
            con_cola.extend_from_slice(&[0u8; 4]);
            assert!(parsear_boveda(&con_cola).is_err(), "(e2) bytes sobrantes");

            // Longitud gigante en len_autor (offset 6 + 1 + 4 + 2 + 8 + 32 + 32 = 85)
            let mut giant_autor = boveda.clone();
            giant_autor[85..87].copy_from_slice(&u16::MAX.to_le_bytes());
            assert!(parsear_boveda(&giant_autor).is_err(), "(e3) autor gigante");

            // Longitud gigante en len_permisos
            let mut giant_perm = boveda.clone();
            let pos_plen = CABECERA_FIJA_BYTES + 2 + AUTOR_POR_DEFECTO.len();
            giant_perm[pos_plen..pos_plen + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(
                parsear_boveda(&giant_perm).is_err(),
                "(e4) permisos gigantes"
            );

            // Longitud gigante en len_ciphertext
            let mut giant_ct = boveda.clone();
            let pos_ctlen =
                CABECERA_FIJA_BYTES + 2 + AUTOR_POR_DEFECTO.len() + 4 + b"consola".len();
            giant_ct[pos_ctlen..pos_ctlen + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert!(
                parsear_boveda(&giant_ct).is_err(),
                "(e5) ciphertext gigante"
            );

            // Entrada que no es WASM válido debe rechazarse al sellar
            assert!(sellar_boveda(
                b"no es wasm",
                &id,
                CredencialBoveda::Llave256(llave.como_slice()),
                &OpcionesBoveda::default()
            )
            .is_err());
        }
    }

    #[test]
    fn test_v47_boveda_padding_4kib_y_salts_aleatorios() {
        let mut mod_chico = wasm_encoder::Module::new();
        mod_chico.section(&CustomSection {
            name: Cow::Borrowed("lux.permisos"),
            data: Cow::Borrowed(b"consola"),
        });
        let wasm_chico = mod_chico.finish();

        let mut mod_mediano = wasm_encoder::Module::new();
        mod_mediano.section(&CustomSection {
            name: Cow::Borrowed("lux.permisos"),
            data: Cow::Borrowed(b"consola"),
        });
        let relleno_mediano = vec![0x33u8; 1800];
        mod_mediano.section(&CustomSection {
            name: Cow::Borrowed("lux.datos_extra"),
            data: Cow::Borrowed(&relleno_mediano),
        });
        let wasm_mediano = mod_mediano.finish();

        assert_ne!(wasm_chico.len(), wasm_mediano.len());
        assert!(4 + wasm_chico.len() < 4096);
        assert!(4 + wasm_mediano.len() < 4096);

        let id = IdentidadLux::generar().expect("id");
        let llave = generar_llave_256().expect("llave");
        let opts = OpcionesBoveda {
            timestamp_unix: Some(1_760_000_000),
            ..OpcionesBoveda::default()
        };

        let bov_a1 = sellar_boveda(
            &wasm_chico,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts,
        )
        .expect("sellar a1");
        let bov_a2 = sellar_boveda(
            &wasm_chico,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts,
        )
        .expect("sellar a2");
        let bov_b = sellar_boveda(
            &wasm_mediano,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts,
        )
        .expect("sellar b");

        let rep_a = inspeccionar_boveda(&bov_a1, None).expect("inspeccionar a1");
        let rep_b = inspeccionar_boveda(&bov_b, None).expect("inspeccionar b");

        assert_eq!(rep_a.tamano_ciphertext, 4096 + TAG_AEAD_BYTES);
        assert_eq!(rep_b.tamano_ciphertext, 4096 + TAG_AEAD_BYTES);
        assert_eq!(rep_a.tamano_total_boveda, rep_b.tamano_total_boveda);

        // Dos cifrados del mismo .wasm con misma llave/autor/timestamp deben diferir en salt y ciphertext
        assert_ne!(bov_a1, bov_a2);

        // Cruzar frontera 4 KiB -> 8 KiB
        let mut wasm_grande = wasm_chico.clone();
        let relleno = vec![0x42u8; 4500];
        CustomSection {
            name: Cow::Borrowed("lux.datos_extra"),
            data: Cow::Borrowed(&relleno),
        }
        .append_to(&mut wasm_grande);
        assert!(4 + wasm_grande.len() > 4096 && 4 + wasm_grande.len() <= 8192);
        let bov_g = sellar_boveda(
            &wasm_grande,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts,
        )
        .expect("sellar grande");
        let rep_g = inspeccionar_boveda(&bov_g, None).expect("inspeccionar grande");
        assert_eq!(rep_g.tamano_ciphertext, 8192 + TAG_AEAD_BYTES);
        let desc_g = abrir_boveda(&bov_g, CredencialBoveda::Llave256(llave.como_slice()), None)
            .expect("abrir grande");
        assert_eq!(desc_g.wasm.como_slice(), wasm_grande.as_slice());

        // También con módulos compilados por Lux de distinto tamaño dentro del mismo bloque 4 KiB
        let lux_1 = compilar_wasm_consola("x");
        let lux_2 = compilar_wasm_consola("mensaje un poco distinto");
        assert_ne!(lux_1.len(), lux_2.len());
        let bov_l1 = sellar_boveda(
            &lux_1,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts,
        )
        .expect("sellar lux 1");
        let bov_l2 = sellar_boveda(
            &lux_2,
            &id,
            CredencialBoveda::Llave256(llave.como_slice()),
            &opts,
        )
        .expect("sellar lux 2");
        let rep_l1 = inspeccionar_boveda(&bov_l1, None).expect("rep l1");
        let rep_l2 = inspeccionar_boveda(&bov_l2, None).expect("rep l2");
        assert_eq!((rep_l1.tamano_ciphertext - TAG_AEAD_BYTES) % 4096, 0);
        if (4 + lux_1.len()).div_ceil(4096) == (4 + lux_2.len()).div_ceil(4096) {
            assert_eq!(rep_l1.tamano_ciphertext, rep_l2.tamano_ciphertext);
        }
    }

    #[test]
    fn test_v47_buffer_secreto_limpia_ram_en_drop() {
        let mut respaldo = [0xA5u8; 64];
        {
            let mut guardia = BufferSecreto::sobre_slice(&mut respaldo[..]);
            assert_eq!(guardia.len(), 64);
            assert!(guardia.como_slice().iter().all(|&b| b == 0xA5));
            guardia.como_mut_slice()[0] = 0x5A;
            let debug = format!("{:?}", guardia);
            assert!(debug.contains("[REDACTADO]"));
            assert!(!debug.contains("90") && !debug.contains("165"));
        }
        assert!(
            respaldo.iter().all(|&b| b == 0),
            "BufferSecreto::drop debe poner toda la memoria en 0"
        );

        let b1 = BufferSecreto::desde_vec(vec![1, 2, 3, 4]);
        let b2 = BufferSecreto::desde_vec(vec![1, 2, 3, 4]);
        let b3 = BufferSecreto::desde_vec(vec![1, 2, 3, 9]);
        assert_eq!(b1, b2);
        assert_ne!(b1, b3);
    }

    #[cfg(unix)]
    #[test]
    fn test_v47_archivo_llave_permisos_y_symlink_rechazados() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = std::env::temp_dir().join(format!("lux_v47_llave_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let llave = generar_llave_256().expect("generar llave");
        let ruta_ok = dir.join("segura.key");
        escribir_archivo_llave_seguro(&ruta_ok, llave.como_slice()).expect("escribir 0600");

        let meta = std::fs::metadata(&ruta_ok).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let leida = leer_archivo_llave_seguro(&ruta_ok).expect("leer 0600");
        assert_eq!(leida.como_slice(), llave.como_slice());

        // Permisos solo lectura dueño (0400) siguen siendo seguros
        std::fs::set_permissions(&ruta_ok, std::fs::Permissions::from_mode(0o400)).unwrap();
        let leida_ro = leer_archivo_llave_seguro(&ruta_ok).expect("leer 0400");
        assert_eq!(leida_ro.como_slice(), llave.como_slice());

        // Rechazar permisos expuestos a grupo u otros (0644, 0640, 0604)
        for modo in [0o644u32, 0o640, 0o604] {
            std::fs::set_permissions(&ruta_ok, std::fs::Permissions::from_mode(modo)).unwrap();
            let err = leer_archivo_llave_seguro(&ruta_ok)
                .expect_err("debe rechazar archivo llave con permisos inseguros");
            assert!(
                err.contains("Permisos inseguros"),
                "modo {:04o}: {}",
                modo,
                err
            );
        }
        std::fs::set_permissions(&ruta_ok, std::fs::Permissions::from_mode(0o600)).unwrap();

        // Rechazar symlink al leer y al escribir
        let enlace = dir.join("enlace.key");
        symlink(&ruta_ok, &enlace).unwrap();
        let err_lnk_r = leer_archivo_llave_seguro(&enlace).expect_err("rechazar symlink al leer");
        assert!(err_lnk_r.contains("enlace simbólico"), "{}", err_lnk_r);
        let err_lnk_w = escribir_archivo_llave_seguro(&enlace, &[0x11u8; 32])
            .expect_err("rechazar symlink al escribir");
        assert!(err_lnk_w.contains("enlace simbólico"), "{}", err_lnk_w);
        // Archivo original intacto
        let leida_despues = leer_archivo_llave_seguro(&ruta_ok).expect("original intacto");
        assert_eq!(leida_despues.como_slice(), llave.como_slice());

        // Rechazar FIFO (named pipe) sin colgarse
        let fifo = dir.join("trampa.fifo");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString válido terminado en NUL y vivo durante mkfifo().
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );
        assert!(leer_archivo_llave_seguro(&fifo).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v47_credencial_env_hex_y_frase_se_limpian() {
        let llave = generar_llave_256().expect("llave");
        let hex_sec = codificar_llave_hex_secreta(llave.como_slice()).expect("hex");
        let hex_str = std::str::from_utf8(hex_sec.como_slice())
            .unwrap()
            .to_string();

        let mut env_extra = BTreeMap::new();
        env_extra.insert("LUX_TEST_LLAVE_OK".to_string(), hex_str);
        env_extra.insert("LUX_TEST_LLAVE_BAD".to_string(), "1234".to_string());
        env_extra.insert(
            "LUX_TEST_FRASE_OK".to_string(),
            "mi-frase-secreta".to_string(),
        );
        env_extra.insert("LUX_TEST_FRASE_VACIA".to_string(), "".to_string());

        let cred_k = cargar_credencial_desde_fuente(
            &FuenteCredencial::LlaveEnv("LUX_TEST_LLAVE_OK".to_string()),
            Some(&env_extra),
        )
        .expect("cargar llave env");
        match cred_k.como_credencial().unwrap() {
            CredencialBoveda::Llave256(bytes) => assert_eq!(bytes, llave.como_slice()),
            CredencialBoveda::FrasePbkdf2(_) => panic!("se esperaba Llave256"),
        }

        assert!(cargar_credencial_desde_fuente(
            &FuenteCredencial::LlaveEnv("LUX_TEST_LLAVE_BAD".to_string()),
            Some(&env_extra),
        )
        .is_err());

        let cred_f = cargar_credencial_desde_fuente(
            &FuenteCredencial::FraseEnv("LUX_TEST_FRASE_OK".to_string()),
            Some(&env_extra),
        )
        .expect("cargar frase env");
        match cred_f.como_credencial().unwrap() {
            CredencialBoveda::FrasePbkdf2(s) => assert_eq!(s, "mi-frase-secreta"),
            CredencialBoveda::Llave256(_) => panic!("se esperaba FrasePbkdf2"),
        }

        assert!(cargar_credencial_desde_fuente(
            &FuenteCredencial::FraseEnv("LUX_TEST_FRASE_VACIA".to_string()),
            Some(&env_extra),
        )
        .is_err());
    }

    #[test]
    fn antidump_desactiva_core_dumps_y_marca_no_dumpeable() {
        let estado = activar_proteccion_antidump_proceso();
        #[cfg(unix)]
        {
            assert!(
                estado.core_desactivado,
                "RLIMIT_CORE debe poder fijarse en 0"
            );
            let mut lim = libc::rlimit {
                rlim_cur: 1,
                rlim_max: 1,
            };
            // SAFETY: &mut lim apunta a un libc::rlimit válido y alineado en stack.
            let rc = unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut lim) };
            assert_eq!(rc, 0);
            assert_eq!(lim.rlim_cur, 0);
            assert_eq!(lim.rlim_max, 0);
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            assert!(
                estado.no_dumpeable,
                "PR_SET_DUMPABLE debe aplicarse en Linux/Android"
            );
            // SAFETY: PR_GET_DUMPABLE consulta un flag entero del proceso actual sin punteros.
            let dumpable = unsafe { libc::prctl(libc::PR_GET_DUMPABLE, 0, 0, 0, 0) };
            assert_eq!(dumpable, 0, "El proceso no debe ser dumpeable");
        }
    }

    #[test]
    fn buffer_secreto_bloqueo_paginas_compartidas_sin_fugas() {
        let tam = bloqueo_paginas::tamano_pagina();
        // 3 páginas garantizan una página estrictamente interior imposible de compartir con otros hilos.
        let respaldo = vec![0xAAu8; tam * 3];
        let pag_exclusiva = ((respaldo.as_ptr() as usize) & !(tam - 1)) + tam;

        assert_eq!(bloqueo_paginas::conteo_pagina(pag_exclusiva), 0);

        let r1 = bloqueo_paginas::bloquear(pag_exclusiva, 64);
        let r2 = bloqueo_paginas::bloquear(pag_exclusiva + 128, 64);

        #[cfg(unix)]
        {
            assert!(r1.is_some() && r2.is_some());
            assert_eq!(
                bloqueo_paginas::conteo_pagina(pag_exclusiva),
                2,
                "Dos secretos en la misma página deben llevar el conteo a 2"
            );
        }

        if let Some((ptr, len)) = r1 {
            bloqueo_paginas::desbloquear(ptr, len);
        }

        #[cfg(unix)]
        assert_eq!(
            bloqueo_paginas::conteo_pagina(pag_exclusiva),
            1,
            "Soltar el primer secreto no debe desproteger la página del segundo"
        );

        if let Some((ptr, len)) = r2 {
            bloqueo_paginas::desbloquear(ptr, len);
        }

        assert_eq!(
            bloqueo_paginas::conteo_pagina(pag_exclusiva),
            0,
            "Al liberar ambos secretos no debe quedar retenida la página"
        );
        drop(respaldo);

        let b = BufferSecreto::desde_vec(vec![0xBBu8; tam * 3]);
        assert_eq!(b.como_slice()[0], 0xBB);
        #[cfg(unix)]
        {
            let pag_b = ((b.as_ptr() as usize) & !(tam - 1)) + tam;
            assert_eq!(
                bloqueo_paginas::conteo_pagina(pag_b),
                1,
                "BufferSecreto::desde_vec debe registrar su página exclusiva"
            );
        }
        drop(b);
    }
}
