use crate::ast::Capacidades;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_SALTOS_MONTAJE: usize = 8;
const MAX_EVENTOS_KERNEL: usize = 256;
const MAX_HISTORIAL_PROCESOS: usize = 256;
const MAX_MONTAJES: usize = 256;
const MAX_HANDLES_POR_PROCESO: usize = 256;

fn lock_seguro<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_seguro<T>(rw: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    rw.read().unwrap_or_else(|e| e.into_inner())
}

fn write_seguro<T>(rw: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    rw.write().unwrap_or_else(|e| e.into_inner())
}

/// Espacios reservados del direccionamiento lógico `lux://<espacio>/<ruta>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EspacioKernel {
    Sistema,
    Proc,
    Mem,
    Servicio,
    Red,
}

impl EspacioKernel {
    pub fn desde_str(s: &str) -> Option<Self> {
        match s {
            "sistema" => Some(Self::Sistema),
            "proc" => Some(Self::Proc),
            "mem" => Some(Self::Mem),
            "servicio" => Some(Self::Servicio),
            "red" => Some(Self::Red),
            _ => None,
        }
    }

    pub fn como_str(&self) -> &'static str {
        match self {
            Self::Sistema => "sistema",
            Self::Proc => "proc",
            Self::Mem => "mem",
            Self::Servicio => "servicio",
            Self::Red => "red",
        }
    }
}

/// Dirección validada del microkernel: PID directo (`@1`) o URI lógica (`lux://proc/auth`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DireccionKernel {
    Pid(u64),
    Logica {
        espacio: EspacioKernel,
        ruta: String,
    },
}

impl DireccionKernel {
    pub fn parsear(entrada: &str) -> Result<Self, String> {
        let limpia = entrada.trim();
        if limpia.is_empty() {
            return Err("La dirección del kernel no puede estar vacía".to_string());
        }
        if limpia.contains('\0') || limpia.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(format!(
                "Dirección de kernel inválida (contiene caracteres de control o espacios): '{}'",
                entrada
            ));
        }

        if let Some(pid_str) = limpia.strip_prefix('@') {
            let pid: u64 = pid_str
                .parse()
                .map_err(|_| format!("PID inválido en dirección '{}'", entrada))?;
            if pid == 0 {
                return Err("El PID @0 está reservado exclusivamente al núcleo".to_string());
            }
            return Ok(Self::Pid(pid));
        }

        let resto = limpia.strip_prefix("lux://").ok_or_else(|| {
            format!(
                "Dirección inválida '{}': debe iniciar con 'lux://' o '@<pid>'",
                entrada
            )
        })?;

        let mut partes = resto.splitn(2, '/');
        let espacio_str = partes.next().unwrap_or("");
        let espacio = EspacioKernel::desde_str(espacio_str).ok_or_else(|| {
            format!(
                "Espacio de kernel desconocido '{}' en '{}' (válidos: sistema, proc, mem, servicio, red)",
                espacio_str, entrada
            )
        })?;

        let ruta_cruda = partes.next().unwrap_or("").trim_end_matches('/');
        if ruta_cruda.is_empty() {
            return Err(format!(
                "La dirección '{}' debe especificar una ruta después de 'lux://{}/'",
                entrada, espacio_str
            ));
        }

        let mut segmentos = Vec::new();
        for (idx, seg) in ruta_cruda.split('/').enumerate() {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(format!(
                    "Segmento de ruta prohibido '{}' en dirección '{}'",
                    seg, entrada
                ));
            }
            let permitido = if espacio == EspacioKernel::Red && idx == 0 {
                seg.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
                    && !seg.starts_with(':')
                    && !seg.ends_with(':')
            } else {
                seg.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            };
            if !permitido {
                return Err(format!(
                    "Caracteres no permitidos en segmento '{}' de dirección '{}'",
                    seg, entrada
                ));
            }
            segmentos.push(seg);
        }

        Ok(Self::Logica {
            espacio,
            ruta: segmentos.join("/"),
        })
    }

    /// Extrae (host:puerto, destino_remoto_canonico) si la dirección pertenece a lux://red/*.
    pub fn extraer_destino_remoto(&self) -> Result<Option<(String, String)>, String> {
        let Self::Logica {
            espacio: EspacioKernel::Red,
            ruta,
        } = self
        else {
            return Ok(None);
        };
        let mut partes = ruta.splitn(2, '/');
        let nodo = partes.next().unwrap_or("");
        let resto = partes.next().unwrap_or("");
        if nodo.is_empty() || !nodo.contains(':') {
            return Err(format!(
                "Nodo remoto inválido '{}' en '{}': usa formato 'host:puerto'",
                nodo,
                self.canonica()
            ));
        }
        if resto.is_empty() {
            return Err(format!(
                "Falta la ruta destino remota después del nodo en '{}'",
                self.canonica()
            ));
        }
        let destino_remoto = Self::parsear(&format!("lux://{}", resto))?;
        if matches!(
            destino_remoto,
            Self::Logica {
                espacio: EspacioKernel::Red,
                ..
            }
        ) {
            return Err(
                "No se permite encadenar saltos 'lux://red/*' dentro de 'lux://red/*'".to_string(),
            );
        }
        Ok(Some((nodo.to_string(), destino_remoto.canonica())))
    }

    pub fn canonica(&self) -> String {
        match self {
            Self::Pid(pid) => format!("@{}", pid),
            Self::Logica { espacio, ruta } => format!("lux://{}/{}", espacio.como_str(), ruta),
        }
    }
}

impl fmt::Display for DireccionKernel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.canonica())
    }
}

/// Evalúa si una dirección destino está autorizada por una lista de prefijos/comodines
/// (ej. `"lux://proc/*"`, `"lux://mem/audio"`, `"*"`).
pub fn direccion_autorizada(destino: &str, patrones: &[String], acceso_libre: bool) -> bool {
    if acceso_libre {
        return true;
    }
    let Ok(dest) = DireccionKernel::parsear(destino) else {
        return false;
    };
    let canon = dest.canonica();
    for patron in patrones {
        let p = patron.trim();
        if p == "*" || p == "lux://*" || p == canon {
            return true;
        }
        if let Some(prefijo) = p.strip_suffix('*') {
            if canon.starts_with(prefijo) {
                return true;
            }
        }
    }
    false
}

/// Política de supervisión cuando un proceso termina o falla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoliticaReinicio {
    Nunca,
    SiFalla,
    Siempre,
}

impl PoliticaReinicio {
    pub fn desde_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nunca" => Ok(Self::Nunca),
            "si_falla" => Ok(Self::SiFalla),
            "siempre" => Ok(Self::Siempre),
            otro => Err(format!(
                "Política de reinicio desconocida '{}': usa 'nunca', 'si_falla' o 'siempre'",
                otro
            )),
        }
    }

    pub fn como_str(&self) -> &'static str {
        match self {
            Self::Nunca => "nunca",
            Self::SiFalla => "si_falla",
            Self::Siempre => "siempre",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EstadoProceso {
    Iniciando,
    Ejecutando,
    EsperandoIpc,
    Detenido,
    Fallido(String),
    Terminado,
}

impl EstadoProceso {
    pub fn esta_activo(&self) -> bool {
        matches!(
            self,
            Self::Iniciando | Self::Ejecutando | Self::EsperandoIpc
        )
    }

    pub fn etiqueta(&self) -> &'static str {
        match self {
            Self::Iniciando => "iniciando",
            Self::Ejecutando => "ejecutando",
            Self::EsperandoIpc => "esperando_ipc",
            Self::Detenido => "detenido",
            Self::Fallido(_) => "fallido",
            Self::Terminado => "terminado",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MensajeIpc {
    pub id: u64,
    pub corr_id: Option<u64>,
    pub origen_pid: u64,
    pub origen_uri: String,
    pub destino: String,
    pub asunto: String,
    pub carga: String,
    pub marca_ms: u64,
    pub deadline: Option<Instant>,
}

struct EstadoBuzon {
    cola: VecDeque<MensajeIpc>,
    pausado: bool,
    cerrado: bool,
    enviados: u64,
    recibidos: u64,
    rechazados: u64,
}

pub struct BuzonIpc {
    capacidad: usize,
    estado: Mutex<EstadoBuzon>,
    cv: Condvar,
}

impl BuzonIpc {
    pub fn nuevo(capacidad: usize) -> Self {
        Self {
            capacidad: capacidad.max(1),
            estado: Mutex::new(EstadoBuzon {
                cola: VecDeque::new(),
                pausado: false,
                cerrado: false,
                enviados: 0,
                recibidos: 0,
                rechazados: 0,
            }),
            cv: Condvar::new(),
        }
    }

    /// Encola un mensaje en O(1). Devuelve `Ok(false)` si el buzón alcanzó su cuota (backpressure).
    pub fn enviar(&self, msg: MensajeIpc) -> Result<bool, String> {
        let mut st = lock_seguro(&self.estado);
        if st.cerrado {
            return Err("El buzón del proceso destino está cerrado".to_string());
        }
        if st.cola.len() >= self.capacidad {
            st.rechazados += 1;
            return Ok(false);
        }
        st.cola.push_back(msg);
        st.enviados += 1;
        if !st.pausado {
            self.cv.notify_one();
        }
        Ok(true)
    }

    /// Recibe el siguiente mensaje bloqueando hasta `timeout_ms` (0 = no bloqueante).
    pub fn recibir(&self, timeout_ms: u64) -> Option<MensajeIpc> {
        let mut st = lock_seguro(&self.estado);
        if !st.pausado {
            if let Some(m) = st.cola.pop_front() {
                st.recibidos += 1;
                return Some(m);
            }
        }
        if timeout_ms == 0 || st.cerrado {
            return None;
        }
        let limite = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            if !st.pausado {
                if let Some(m) = st.cola.pop_front() {
                    st.recibidos += 1;
                    return Some(m);
                }
            }
            if st.cerrado {
                return None;
            }
            let ahora = Instant::now();
            if ahora >= limite {
                return None;
            }
            let (nuevo, _) = self
                .cv
                .wait_timeout(st, limite - ahora)
                .unwrap_or_else(|e| e.into_inner());
            st = nuevo;
        }
    }

    pub fn pausar(&self) {
        let mut st = lock_seguro(&self.estado);
        st.pausado = true;
    }

    pub fn reanudar(&self) {
        let mut st = lock_seguro(&self.estado);
        st.pausado = false;
        self.cv.notify_all();
    }

    #[cfg(test)]
    pub fn esta_pausado(&self) -> bool {
        lock_seguro(&self.estado).pausado
    }

    pub fn drenar_y_cerrar(&self) -> VecDeque<MensajeIpc> {
        let mut st = lock_seguro(&self.estado);
        let drained = std::mem::take(&mut st.cola);
        st.cerrado = true;
        st.pausado = false;
        self.cv.notify_all();
        drained
    }

    pub fn reinyectar_al_frente(
        &self,
        previos: VecDeque<MensajeIpc>,
    ) -> Result<usize, VecDeque<MensajeIpc>> {
        if previos.is_empty() {
            return Ok(0);
        }
        let mut st = lock_seguro(&self.estado);
        if st.cerrado {
            return Err(previos);
        }
        let n = previos.len();
        for msg in previos.into_iter().rev() {
            st.cola.push_front(msg);
        }
        st.enviados += n as u64;
        if !st.pausado {
            self.cv.notify_all();
        }
        Ok(n)
    }

    pub fn reinyectar_al_final(
        &self,
        nuevos: VecDeque<MensajeIpc>,
    ) -> Result<usize, VecDeque<MensajeIpc>> {
        if nuevos.is_empty() {
            return Ok(0);
        }
        let mut st = lock_seguro(&self.estado);
        if st.cerrado {
            return Err(nuevos);
        }
        let n = nuevos.len();
        for msg in nuevos {
            st.cola.push_back(msg);
        }
        st.enviados += n as u64;
        if !st.pausado {
            self.cv.notify_all();
        }
        Ok(n)
    }

    pub fn esta_cerrado(&self) -> bool {
        lock_seguro(&self.estado).cerrado
    }

    pub fn cerrar(&self) {
        let mut st = lock_seguro(&self.estado);
        st.cerrado = true;
        st.pausado = false;
        self.cv.notify_all();
    }

    pub fn metricas(&self) -> (usize, u64, u64, u64) {
        let st = lock_seguro(&self.estado);
        (st.cola.len(), st.enviados, st.recibidos, st.rechazados)
    }
}

struct EstadoRpc {
    destino_pid: AtomicU64,
    resultado: Mutex<Option<Result<String, String>>>,
    cv: Condvar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotivoFalloRpc {
    CicloDetectado,
    CircuitoAbierto,
    DeadlineExpirado,
    Otro,
}

#[derive(Debug, Clone)]
pub struct ErrorRpc {
    pub motivo: MotivoFalloRpc,
    pub mensaje: String,
}

#[derive(Debug, Clone)]
enum EstadoCircuitBreaker {
    Cerrado { fallos_consecutivos: u32 },
    Abierto { hasta: Instant },
    SemiAbierto { sonda_en_vuelo: bool },
}

pub const MAGIA_DELTA_MEM: &[u8; 4] = b"LMDF";
pub const TIPO_DELTA_COMPLETO: u8 = 1;
pub const TIPO_DELTA_BLOQUES: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermisoMem {
    Lectura,
    Escritura,
    LecturaEscritura,
}

impl PermisoMem {
    pub fn desde_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "r" | "lectura" => Some(Self::Lectura),
            "w" | "escritura" => Some(Self::Escritura),
            "rw" | "wr" | "lectura_escritura" | "lectura-escritura" => Some(Self::LecturaEscritura),
            _ => None,
        }
    }

    pub fn puede_leer(self) -> bool {
        matches!(self, Self::Lectura | Self::LecturaEscritura)
    }

    pub fn puede_escribir(self) -> bool {
        matches!(self, Self::Escritura | Self::LecturaEscritura)
    }
}

struct EstadoSenalSegmento {
    frame_version: u64,
    cerrado: bool,
}

struct SenalSegmento {
    estado: std::sync::Mutex<EstadoSenalSegmento>,
    condvar: std::sync::Condvar,
}

impl SenalSegmento {
    fn nueva() -> Self {
        Self {
            estado: std::sync::Mutex::new(EstadoSenalSegmento {
                frame_version: 0,
                cerrado: false,
            }),
            condvar: std::sync::Condvar::new(),
        }
    }

    fn notificar(&self, nueva_version: u64) {
        let mut est = lock_seguro(&self.estado);
        est.frame_version = nueva_version;
        self.condvar.notify_all();
    }

    fn cerrar(&self) {
        let mut est = lock_seguro(&self.estado);
        est.cerrado = true;
        self.condvar.notify_all();
    }

    fn despertar(&self) {
        let _est = lock_seguro(&self.estado);
        self.condvar.notify_all();
    }

    fn esperar_cambio(&self, version_conocida: u64, timeout_ms: u64) -> u64 {
        self.esperar_cambio_con_proceso(version_conocida, timeout_ms, None)
    }

    fn esperar_cambio_con_proceso(
        &self,
        version_conocida: u64,
        timeout_ms: u64,
        activo: Option<&AtomicBool>,
    ) -> u64 {
        let mut est = lock_seguro(&self.estado);
        let sigue_activo = || activo.map(|a| a.load(Ordering::Acquire)).unwrap_or(true);
        if est.frame_version > version_conocida
            || est.cerrado
            || timeout_ms == 0
            || !sigue_activo()
        {
            return est.frame_version;
        }
        let limite = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while est.frame_version <= version_conocida && !est.cerrado && sigue_activo() {
            let ahora = std::time::Instant::now();
            if ahora >= limite {
                break;
            }
            let restante = limite.saturating_duration_since(ahora);
            let (guard, res) = self
                .condvar
                .wait_timeout(est, restante)
                .unwrap_or_else(|e| e.into_inner());
            est = guard;
            if res.timed_out() {
                break;
            }
        }
        est.frame_version
    }
}

fn codificar_frame_completo(version: u64, datos: &[u8]) -> Result<Vec<u8>, String> {
    let total = u32::try_from(datos.len())
        .map_err(|_| "Tamaño de segmento excede u32 para delta LMDF".to_string())?;
    let mut out = Vec::with_capacity(17 + datos.len());
    out.extend_from_slice(MAGIA_DELTA_MEM);
    out.push(TIPO_DELTA_COMPLETO);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(datos);
    Ok(out)
}

fn codificar_delta_bloques(
    version: u64,
    anterior: &[u8],
    actual: &[u8],
) -> Result<Vec<u8>, String> {
    if anterior.len() != actual.len() {
        return codificar_frame_completo(version, actual);
    }
    let total = u32::try_from(actual.len())
        .map_err(|_| "Tamaño de segmento excede u32 para delta LMDF".to_string())?;

    let mut rangos: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    let n = actual.len();
    while i < n {
        if anterior[i] == actual[i] {
            i += 1;
            continue;
        }
        let inicio = i;
        i += 1;
        while i < n && anterior[i] != actual[i] {
            i += 1;
        }
        if let Some(ultimo) = rangos.last_mut() {
            if inicio.saturating_sub(ultimo.1) <= 8 {
                ultimo.1 = i;
                continue;
            }
        }
        rangos.push((inicio, i));
    }

    let tam_delta: usize = 21 + rangos.iter().map(|(a, b)| 8 + (b - a)).sum::<usize>();
    if tam_delta >= 17 + n {
        return codificar_frame_completo(version, actual);
    }

    let num_bloques =
        u32::try_from(rangos.len()).map_err(|_| "Demasiados bloques en delta LMDF".to_string())?;
    let mut out = Vec::with_capacity(tam_delta);
    out.extend_from_slice(MAGIA_DELTA_MEM);
    out.push(TIPO_DELTA_BLOQUES);
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&num_bloques.to_le_bytes());
    for (a, b) in rangos {
        let off = u32::try_from(a).map_err(|_| "Offset fuera de u32 en LMDF".to_string())?;
        let len = u32::try_from(b - a).map_err(|_| "Longitud fuera de u32 en LMDF".to_string())?;
        out.extend_from_slice(&off.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&actual[a..b]);
    }
    Ok(out)
}

#[allow(dead_code)]
pub fn aplicar_delta_memoria(destino: &mut Vec<u8>, paquete: &[u8]) -> Result<u64, String> {
    if paquete.len() < 17 || &paquete[0..4] != MAGIA_DELTA_MEM {
        return Err("Paquete LMDF inválido o truncado".to_string());
    }
    let tipo = paquete[4];
    let mut v_arr = [0u8; 8];
    v_arr.copy_from_slice(&paquete[5..13]);
    let version = u64::from_le_bytes(v_arr);
    let mut t_arr = [0u8; 4];
    t_arr.copy_from_slice(&paquete[13..17]);
    let total = u32::from_le_bytes(t_arr) as usize;

    match tipo {
        TIPO_DELTA_COMPLETO => {
            if paquete.len() != 17 + total {
                return Err(format!(
                    "Longitud de fotograma LMDF completo inconsistente ({} != {})",
                    paquete.len(),
                    17 + total
                ));
            }
            destino.clear();
            destino.extend_from_slice(&paquete[17..]);
            Ok(version)
        }
        TIPO_DELTA_BLOQUES => {
            if paquete.len() < 21 {
                return Err("Cabecera de bloques LMDF truncada".to_string());
            }
            if destino.len() != total {
                return Err(format!(
                    "Se requiere fotograma completo antes de aplicar delta (buffer {} != {})",
                    destino.len(),
                    total
                ));
            }
            let mut n_arr = [0u8; 4];
            n_arr.copy_from_slice(&paquete[17..21]);
            let num_bloques = u32::from_le_bytes(n_arr) as usize;
            let mut pos = 21usize;
            for _ in 0..num_bloques {
                let fin_hdr = pos
                    .checked_add(8)
                    .ok_or_else(|| "Desbordamiento de cabecera de bloque LMDF".to_string())?;
                if fin_hdr > paquete.len() {
                    return Err("Bloque LMDF truncado en cabecera".to_string());
                }
                let mut o_arr = [0u8; 4];
                o_arr.copy_from_slice(&paquete[pos..pos + 4]);
                let mut l_arr = [0u8; 4];
                l_arr.copy_from_slice(&paquete[pos + 4..pos + 8]);
                let off = u32::from_le_bytes(o_arr) as usize;
                let len = u32::from_le_bytes(l_arr) as usize;
                pos = fin_hdr;

                let fin_pkg = pos
                    .checked_add(len)
                    .ok_or_else(|| "Desbordamiento de datos LMDF".to_string())?;
                let fin_dst = off
                    .checked_add(len)
                    .ok_or_else(|| "Desbordamiento de destino LMDF".to_string())?;
                if fin_pkg > paquete.len() || fin_dst > destino.len() {
                    return Err("Bloque LMDF fuera de límites".to_string());
                }
                destino[off..fin_dst].copy_from_slice(&paquete[pos..fin_pkg]);
                pos = fin_pkg;
            }
            if pos != paquete.len() {
                return Err("Bytes sobrantes al final del delta LMDF".to_string());
            }
            Ok(version)
        }
        otro => Err(format!("Tipo de paquete LMDF desconocido: {}", otro)),
    }
}

struct SegmentoMemoria {
    propietario_pid: u64,
    datos: Vec<u8>,
    frente: Option<Vec<u8>>,
    ultimo_delta: Vec<u8>,
    frame_version: u64,
    senal: Arc<SenalSegmento>,
    permisos: HashMap<u64, PermisoMem>,
    version: u64,
    ultimo_escritor_pid: u64,
    digest_sha256: [u8; 32],
    frente_digest_sha256: Option<[u8; 32]>,
}

fn calcular_sha256_segmento(datos: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, datos);
    let mut salida = [0u8; 32];
    salida.copy_from_slice(digest.as_ref());
    salida
}

impl SegmentoMemoria {
    fn verificar_consistencia_datos(&self, canon: &str) -> Result<(), String> {
        let actual = calcular_sha256_segmento(&self.datos);
        if actual != self.digest_sha256 {
            return Err(format!(
                "Fallo de integridad SHA-256 en segmento '{}' (versión {}, último escritor @{})",
                canon, self.version, self.ultimo_escritor_pid
            ));
        }
        Ok(())
    }

    fn verificar_consistencia_frente(&self, canon: &str) -> Result<(), String> {
        if let (Some(frente), Some(esperado)) = (self.frente.as_deref(), self.frente_digest_sha256)
        {
            let actual = calcular_sha256_segmento(frente);
            if actual != esperado {
                return Err(format!(
                    "Fallo de integridad SHA-256 en front buffer de '{}' (frame {}, último escritor @{})",
                    canon, self.frame_version, self.ultimo_escritor_pid
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct PreparacionHotswap {
    pub pid_viejo: u64,
    pub pid_nuevo: u64,
    pub direccion: String,
    segmentos_propios: Vec<String>,
    permisos_compartidos: Vec<(String, PermisoMem)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultadoHotswap {
    pub pid_viejo: u64,
    pub pid_nuevo: u64,
    pub direccion: String,
    pub mensajes_transferidos: usize,
    pub segmentos_preservados: usize,
}

#[derive(Debug, Clone)]
pub struct EventoKernel {
    pub seq: u64,
    pub marca_ms: u64,
    pub tipo: String,
    pub pid: u64,
    pub direccion: String,
    pub detalle: String,
}

#[derive(Debug, Clone)]
pub(crate) enum DestinoHandle {
    Local {
        destino_pid: u64,
    },
    Remoto {
        nodo: String,
        destino_remoto: String,
    },
}

#[derive(Debug, Clone)]
struct HandleIpc {
    direccion_canonica: String,
    destino: DestinoHandle,
}

struct MetaProceso {
    estado: EstadoProceso,
    fuel_consumido: u64,
    reinicios_recientes: Vec<Instant>,
    total_reinicios: u64,
    contextos_rpc: Vec<(u64, Instant)>,
    handles: Vec<Option<HandleIpc>>,
    hotswap_en_curso: bool,
    candidato_hotswap: bool,
    senales_esperando: Vec<Weak<SenalSegmento>>,
}

pub struct RegistroProceso {
    pub pid: u64,
    pub padre_pid: Option<u64>,
    pub direccion: String,
    pub capacidades: Capacidades,
    pub max_fuel: u64,
    pub politica: PoliticaReinicio,
    pub buzon: BuzonIpc,
    activo: AtomicBool,
    meta: Mutex<MetaProceso>,
}

impl RegistroProceso {
    pub fn estado(&self) -> EstadoProceso {
        lock_seguro(&self.meta).estado.clone()
    }
}

#[derive(Debug, Clone)]
pub struct ConfigKernel {
    pub max_procesos: usize,
    pub capacidad_buzon: usize,
    pub max_segmento_bytes: usize,
    pub cuota_memoria_total_bytes: usize,
    pub max_reinicios_ventana: usize,
    pub ventana_reinicios_ms: u64,
    pub circuit_breaker_umbral_fallos: u32,
    pub circuit_breaker_enfriamiento_ms: u64,
    pub penalizacion_fuel_ciclo_ipc: u64,
}

impl Default for ConfigKernel {
    fn default() -> Self {
        Self {
            max_procesos: 256,
            capacidad_buzon: 128,
            max_segmento_bytes: 16 * 1024 * 1024, // 16 MiB por segmento
            cuota_memoria_total_bytes: 64 * 1024 * 1024, // 64 MiB globales
            max_reinicios_ventana: 5,
            ventana_reinicios_ms: 60_000,
            circuit_breaker_umbral_fallos: 5,
            circuit_breaker_enfriamiento_ms: 1_000,
            penalizacion_fuel_ciclo_ipc: 25_000,
        }
    }
}

/// Núcleo de direccionamiento, procesos, IPC y memoria compartida de Lux.
pub struct NucleoLux {
    config: ConfigKernel,
    siguiente_pid: AtomicU64,
    siguiente_msg_id: AtomicU64,
    siguiente_evento: AtomicU64,
    procesos: RwLock<HashMap<u64, Arc<RegistroProceso>>>,
    rutas_proc: RwLock<HashMap<String, u64>>,
    montajes: RwLock<HashMap<String, String>>,
    segmentos: RwLock<HashMap<String, SegmentoMemoria>>,
    mem_usada_bytes: Mutex<usize>,
    rpcs: Mutex<HashMap<u64, Arc<EstadoRpc>>>,
    grafo_rpc: Mutex<HashMap<u64, HashMap<u64, usize>>>,
    circuit_breakers: Mutex<HashMap<u64, EstadoCircuitBreaker>>,
    ciclos_rpc_bloqueados: AtomicU64,
    deadlines_propagados: AtomicU64,
    eventos: Mutex<VecDeque<EventoKernel>>,
}

impl NucleoLux {
    pub fn nuevo(config: ConfigKernel) -> Arc<Self> {
        Arc::new(Self {
            config,
            siguiente_pid: AtomicU64::new(1),
            siguiente_msg_id: AtomicU64::new(1),
            siguiente_evento: AtomicU64::new(1),
            procesos: RwLock::new(HashMap::new()),
            rutas_proc: RwLock::new(HashMap::new()),
            montajes: RwLock::new(HashMap::new()),
            segmentos: RwLock::new(HashMap::new()),
            mem_usada_bytes: Mutex::new(0),
            rpcs: Mutex::new(HashMap::new()),
            grafo_rpc: Mutex::new(HashMap::new()),
            circuit_breakers: Mutex::new(HashMap::new()),
            ciclos_rpc_bloqueados: AtomicU64::new(0),
            deadlines_propagados: AtomicU64::new(0),
            eventos: Mutex::new(VecDeque::with_capacity(MAX_EVENTOS_KERNEL)),
        })
    }

    pub fn config(&self) -> &ConfigKernel {
        &self.config
    }

    pub fn por_defecto() -> Arc<Self> {
        Self::nuevo(ConfigKernel::default())
    }

    // ==================== 1. TABLA DE MONTAJES Y RESOLUCIÓN ====================

    /// Monta un alias o prefijo lógico hacia otro destino (detecta ciclos y protege `lux://sistema/*`).
    pub fn montar(&self, alias_str: &str, destino_str: &str) -> Result<(), String> {
        let (espacio_alias, alias_c) = parsear_prefijo_montaje(alias_str, false)?;
        let (_, destino_c) = parsear_prefijo_montaje(destino_str, true)?;

        if espacio_alias == Some(EspacioKernel::Sistema) {
            return Err(
                "No se puede sobrescribir el espacio protegido 'lux://sistema/*'".to_string(),
            );
        }
        if alias_c == destino_c {
            return Err(format!("Montaje circular directo prohibido: '{}'", alias_c));
        }

        let mut tabla = write_seguro(&self.montajes);
        if !tabla.contains_key(&alias_c) && tabla.len() >= MAX_MONTAJES {
            return Err(format!(
                "Límite máximo de montajes alcanzado ({})",
                MAX_MONTAJES
            ));
        }

        // Verificar que no se introduzca un ciclo
        let mut cursor = destino_c.clone();
        for _ in 0..MAX_SALTOS_MONTAJE {
            if cursor == alias_c || cursor.starts_with(&format!("{}/", alias_c)) {
                return Err(format!(
                    "Ciclo de montaje detectado al montar '{}' -> '{}'",
                    alias_c, destino_c
                ));
            }
            if let Some(sig) = resolver_un_salto(&tabla, &cursor) {
                cursor = sig;
            } else {
                break;
            }
        }

        tabla.insert(alias_c.clone(), destino_c.clone());
        drop(tabla);
        self.registrar_evento(
            "montar",
            0,
            &alias_c,
            &format!("montado hacia {}", destino_c),
        );
        Ok(())
    }

    pub fn desmontar(&self, alias_str: &str) -> Result<bool, String> {
        let (_, alias) = parsear_prefijo_montaje(alias_str, false)?;
        let removido = write_seguro(&self.montajes).remove(&alias).is_some();
        if removido {
            self.registrar_evento("desmontar", 0, &alias, "alias removido");
        }
        Ok(removido)
    }

    /// Resuelve una dirección siguiendo la tabla de montajes (exacta o por prefijo) hasta su destino canónico.
    pub fn resolver_direccion(&self, entrada: &str) -> Result<DireccionKernel, String> {
        let inicial = DireccionKernel::parsear(entrada)?;
        let tabla = read_seguro(&self.montajes);
        let mut actual = inicial.canonica();
        let mut visitados = HashSet::new();
        visitados.insert(actual.clone());

        for _ in 0..MAX_SALTOS_MONTAJE {
            if let Some(siguiente) = resolver_un_salto(&tabla, &actual) {
                if !visitados.insert(siguiente.clone()) {
                    return Err(format!(
                        "Ciclo de direccionamiento detectado al resolver '{}'",
                        entrada
                    ));
                }
                actual = siguiente;
            } else {
                return DireccionKernel::parsear(&actual);
            }
        }
        Err(format!(
            "Límite de {} saltos de montaje excedido al resolver '{}'",
            MAX_SALTOS_MONTAJE, entrada
        ))
    }

    /// Resuelve una dirección (alias, URI lógica o `@pid`) al PID real del proceso.
    pub fn resolver_pid(&self, entrada: &str) -> Result<u64, String> {
        match self.resolver_direccion(entrada)? {
            DireccionKernel::Pid(pid) => Ok(pid),
            DireccionKernel::Logica {
                espacio: EspacioKernel::Proc,
                ruta,
            } => {
                let canon = format!("lux://proc/{}", ruta);
                read_seguro(&self.rutas_proc)
                    .get(&canon)
                    .copied()
                    .ok_or_else(|| format!("No existe ningún proceso activo en '{}'", canon))
            }
            otra => Err(format!(
                "La dirección '{}' resolvió a '{}', que no apunta a un proceso",
                entrada, otra
            )),
        }
    }

    // ==================== 2. REGISTRO DE PROCESOS Y ATENUACIÓN ====================

    fn validar_atenuacion_padre(
        &self,
        padre_pid: Option<u64>,
        canon: &str,
        capacidades: &Capacidades,
    ) -> Result<(), String> {
        let Some(ppid) = padre_pid else {
            return Ok(());
        };
        let padre = self
            .obtener_proceso(ppid)
            .ok_or_else(|| format!("El proceso padre @{} no existe", ppid))?;
        if !padre.estado().esta_activo() {
            return Err(format!(
                "El proceso padre @{} no está activo (estado: {})",
                ppid,
                padre.estado().etiqueta()
            ));
        }
        if let Err(violaciones) = capacidades.es_subconjunto_de(&padre.capacidades) {
            return Err(format!(
                "Atenuación de capacidades violada al lanzar '{}': {}",
                canon,
                violaciones.join("; ")
            ));
        }
        Ok(())
    }

    fn construir_registro_proceso(
        &self,
        pid: u64,
        padre_pid: Option<u64>,
        canon: String,
        capacidades: Capacidades,
        max_fuel: u64,
        politica: PoliticaReinicio,
    ) -> Arc<RegistroProceso> {
        Arc::new(RegistroProceso {
            pid,
            padre_pid,
            direccion: canon,
            capacidades,
            max_fuel,
            politica,
            buzon: BuzonIpc::nuevo(self.config.capacidad_buzon),
            activo: AtomicBool::new(true),
            meta: Mutex::new(MetaProceso {
                estado: EstadoProceso::Iniciando,
                fuel_consumido: 0,
                reinicios_recientes: Vec::new(),
                total_reinicios: 0,
                contextos_rpc: Vec::new(),
                handles: Vec::new(),
                hotswap_en_curso: false,
                candidato_hotswap: false,
                senales_esperando: Vec::new(),
            }),
        })
    }

    /// Registra un nuevo proceso en `lux://proc/<nombre>` aplicando atenuación estricta de capacidades.
    pub fn registrar_proceso(
        &self,
        padre_pid: Option<u64>,
        direccion_str: &str,
        capacidades: Capacidades,
        max_fuel: u64,
        politica: PoliticaReinicio,
    ) -> Result<u64, String> {
        let dir = DireccionKernel::parsear(direccion_str)?;
        if !matches!(
            dir,
            DireccionKernel::Logica {
                espacio: EspacioKernel::Proc,
                ..
            }
        ) {
            return Err(format!(
                "Los procesos deben registrarse bajo 'lux://proc/<nombre>', no '{}'",
                dir
            ));
        }
        let canon = dir.canonica();
        self.validar_atenuacion_padre(padre_pid, &canon, &capacidades)?;

        // Reservar ruta lógica y verificar cuota de forma atómica (orden: rutas_proc -> procesos)
        let mut rutas = write_seguro(&self.rutas_proc);
        let mut procs = write_seguro(&self.procesos);

        let activos = procs.values().filter(|p| p.estado().esta_activo()).count();
        if activos >= self.config.max_procesos {
            return Err(format!(
                "Límite de procesos activos alcanzado ({})",
                self.config.max_procesos
            ));
        }

        if let Some(&pid_existente) = rutas.get(&canon) {
            if let Some(p) = procs.get(&pid_existente) {
                if p.estado().esta_activo() {
                    return Err(format!(
                        "La dirección '{}' ya está ocupada por el proceso activo @{}",
                        canon, pid_existente
                    ));
                }
            }
        }

        let pid = self.siguiente_pid.fetch_add(1, Ordering::Relaxed);
        let reg = self.construir_registro_proceso(
            pid,
            padre_pid,
            canon.clone(),
            capacidades,
            max_fuel,
            politica,
        );

        procs.insert(pid, reg);
        rutas.insert(canon.clone(), pid);
        drop(procs);
        drop(rutas);

        self.registrar_evento(
            "proceso_creado",
            pid,
            &canon,
            &format!(
                "padre={:?}, max_fuel={}, politica={}",
                padre_pid,
                max_fuel,
                politica.como_str()
            ),
        );
        Ok(pid)
    }

    fn remapear_handles_destino(&self, pid_origen_dest: u64, pid_nuevo_dest: u64) {
        let lista_procs: Vec<Arc<RegistroProceso>> = {
            let procs = read_seguro(&self.procesos);
            procs
                .values()
                .filter(|p| p.estado().esta_activo())
                .cloned()
                .collect()
        };
        for proc in lista_procs {
            let mut meta = lock_seguro(&proc.meta);
            for slot in meta.handles.iter_mut().flatten() {
                if let DestinoHandle::Local { destino_pid } = &mut slot.destino {
                    if *destino_pid == pid_origen_dest {
                        *destino_pid = pid_nuevo_dest;
                    }
                }
            }
        }
    }

    fn remapear_rpcs_mensajes(&self, mensajes: &VecDeque<MensajeIpc>, pid_nuevo: u64) {
        let cids: Vec<u64> = mensajes.iter().filter_map(|m| m.corr_id).collect();
        if cids.is_empty() {
            return;
        }
        let rpcs = lock_seguro(&self.rpcs);
        for cid in cids {
            if let Some(est) = rpcs.get(&cid) {
                est.destino_pid.store(pid_nuevo, Ordering::Release);
            }
        }
    }

    /// Prepara un hot-swap atómico sin caída: pausa el buzón del proceso actual, registra el nuevo PID
    /// en `lux://proc/<nombre>` y transfiere sus segmentos `lux://mem/*` manteniendo posibilidad de rollback.
    pub fn preparar_hotswap(
        &self,
        padre_pid: Option<u64>,
        destino_str: &str,
        capacidades: Capacidades,
        max_fuel: u64,
        politica: Option<PoliticaReinicio>,
    ) -> Result<PreparacionHotswap, String> {
        let pid_viejo = self.resolver_pid(destino_str)?;
        if padre_pid == Some(pid_viejo) {
            return Err(format!(
                "Un proceso (@{}) no puede recargarse a sí mismo en caliente",
                pid_viejo
            ));
        }

        let proc_viejo = self
            .obtener_proceso(pid_viejo)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid_viejo))?;
        let canon = proc_viejo.direccion.clone();
        self.validar_atenuacion_padre(padre_pid, &canon, &capacidades)?;

        let padre_nuevo = proc_viejo.padre_pid.or(padre_pid);
        let politica_nueva = politica.unwrap_or(proc_viejo.politica);

        let pid_nuevo = {
            let mut rutas = write_seguro(&self.rutas_proc);
            let mut procs = write_seguro(&self.procesos);

            let activos = procs.values().filter(|p| p.estado().esta_activo()).count();
            if activos > self.config.max_procesos {
                return Err(format!(
                    "Límite de procesos activos alcanzado para hot-swap ({})",
                    self.config.max_procesos
                ));
            }
            {
                let mut meta_v = lock_seguro(&proc_viejo.meta);
                if !meta_v.estado.esta_activo() {
                    return Err(format!(
                        "El proceso '{}' (@{}) ya no está activo para hot-swap",
                        canon, pid_viejo
                    ));
                }
                if meta_v.hotswap_en_curso || meta_v.candidato_hotswap {
                    return Err(format!(
                        "Ya existe un hot-swap en curso sobre '{}' (@{})",
                        canon, pid_viejo
                    ));
                }
                if let Some(&pid_ruta) = rutas.get(&canon) {
                    if pid_ruta != pid_viejo {
                        return Err(format!(
                            "Ya existe un hot-swap o relevo activo sobre '{}' (@{})",
                            canon, pid_ruta
                        ));
                    }
                }
                meta_v.hotswap_en_curso = true;
            }

            let pid_nuevo = self.siguiente_pid.fetch_add(1, Ordering::Relaxed);
            let reg_nuevo = self.construir_registro_proceso(
                pid_nuevo,
                padre_nuevo,
                canon.clone(),
                capacidades,
                max_fuel,
                politica_nueva,
            );
            lock_seguro(&reg_nuevo.meta).candidato_hotswap = true;
            proc_viejo.buzon.pausar();
            reg_nuevo.buzon.pausar();
            procs.insert(pid_nuevo, reg_nuevo);
            rutas.insert(canon.clone(), pid_nuevo);
            pid_nuevo
        };

        let (segmentos_propios, permisos_compartidos) =
            self.transferir_segmentos_con_snapshot(pid_viejo, pid_nuevo);

        Ok(PreparacionHotswap {
            pid_viejo,
            pid_nuevo,
            direccion: canon,
            segmentos_propios,
            permisos_compartidos,
        })
    }

    /// Confirma un hot-swap preparado: transfiere handles IPC y cola del buzón sin pérdida,
    /// reanuda la entrega en `pid_nuevo`, registra evento `"hotswap"` y detiene limpiamente `pid_viejo`.
    pub fn confirmar_hotswap(&self, prep: &PreparacionHotswap) -> Result<ResultadoHotswap, String> {
        let proc_viejo = self
            .obtener_proceso(prep.pid_viejo)
            .ok_or_else(|| format!("Proceso origen @{} no encontrado", prep.pid_viejo))?;
        let proc_nuevo = self
            .obtener_proceso(prep.pid_nuevo)
            .ok_or_else(|| format!("Proceso nuevo @{} no encontrado", prep.pid_nuevo))?;
        if !proc_viejo.estado().esta_activo() {
            return Err(format!(
                "No se puede confirmar hot-swap: el proceso origen @{} ya no está activo ({})",
                prep.pid_viejo,
                proc_viejo.estado().etiqueta()
            ));
        }
        if !proc_nuevo.estado().esta_activo() || proc_nuevo.buzon.esta_cerrado() {
            return Err(format!(
                "No se puede confirmar hot-swap: @{} no está activo ({})",
                prep.pid_nuevo,
                proc_nuevo.estado().etiqueta()
            ));
        }

        {
            let mut rutas = write_seguro(&self.rutas_proc);
            rutas.insert(prep.direccion.clone(), prep.pid_nuevo);
        }
        self.remapear_handles_destino(prep.pid_viejo, prep.pid_nuevo);

        let extras = self.transferir_segmentos(prep.pid_viejo, prep.pid_nuevo);
        let segmentos_preservados = prep.segmentos_propios.len() + extras;

        let mensajes_viejos = proc_viejo.buzon.drenar_y_cerrar();
        self.remapear_rpcs_mensajes(&mensajes_viejos, prep.pid_nuevo);
        let mensajes_transferidos = match proc_nuevo.buzon.reinyectar_al_frente(mensajes_viejos) {
            Ok(n) => n,
            Err(_) => {
                return Err(format!(
                    "El buzón del nuevo proceso @{} se cerró antes de confirmar",
                    prep.pid_nuevo
                ));
            }
        };
        proc_nuevo.buzon.reanudar();
        lock_seguro(&proc_nuevo.meta).candidato_hotswap = false;

        self.registrar_evento(
            "hotswap",
            prep.pid_nuevo,
            &prep.direccion,
            &format!(
                "pid_viejo={}, pid_nuevo={}, mensajes_transferidos={}, segmentos_preservados={}",
                prep.pid_viejo, prep.pid_nuevo, mensajes_transferidos, segmentos_preservados
            ),
        );

        let _ = self.finalizar_proceso_interno(prep.pid_viejo, EstadoProceso::Detenido, false);

        Ok(ResultadoHotswap {
            pid_viejo: prep.pid_viejo,
            pid_nuevo: prep.pid_nuevo,
            direccion: prep.direccion.clone(),
            mensajes_transferidos,
            segmentos_preservados,
        })
    }

    /// Revierte un hot-swap fallido devolviendo ruta, segmentos, handles y mensajes a `pid_viejo` sin caída.
    pub fn revertir_hotswap(&self, prep: &PreparacionHotswap, motivo: &str) -> Result<(), String> {
        {
            let mut rutas = write_seguro(&self.rutas_proc);
            match rutas.get(&prep.direccion).copied() {
                Some(actual) if actual == prep.pid_nuevo => {
                    rutas.insert(prep.direccion.clone(), prep.pid_viejo);
                }
                None => {
                    rutas.insert(prep.direccion.clone(), prep.pid_viejo);
                }
                _ => {}
            }
        }

        self.remapear_handles_destino(prep.pid_nuevo, prep.pid_viejo);

        {
            let mut segs = write_seguro(&self.segmentos);
            for canon in &prep.segmentos_propios {
                if let Some(seg) = segs.get_mut(canon) {
                    if seg.propietario_pid == prep.pid_nuevo {
                        seg.propietario_pid = prep.pid_viejo;
                        if let Some(p) = seg.permisos.remove(&prep.pid_nuevo) {
                            seg.permisos.entry(prep.pid_viejo).or_insert(p);
                        }
                    }
                }
            }
            for (canon, perm) in &prep.permisos_compartidos {
                if let Some(seg) = segs.get_mut(canon) {
                    if seg.propietario_pid != prep.pid_viejo {
                        seg.permisos.remove(&prep.pid_nuevo);
                        seg.permisos.entry(prep.pid_viejo).or_insert(*perm);
                    }
                }
            }
        }

        if let (Some(proc_nuevo), Some(proc_viejo)) = (
            self.obtener_proceso(prep.pid_nuevo),
            self.obtener_proceso(prep.pid_viejo),
        ) {
            let pendientes = proc_nuevo.buzon.drenar_y_cerrar();
            self.remapear_rpcs_mensajes(&pendientes, prep.pid_viejo);
            let _ = proc_viejo.buzon.reinyectar_al_final(pendientes);
            proc_viejo.buzon.reanudar();
            lock_seguro(&proc_viejo.meta).hotswap_en_curso = false;
        } else if let Some(proc_viejo) = self.obtener_proceso(prep.pid_viejo) {
            proc_viejo.buzon.reanudar();
            lock_seguro(&proc_viejo.meta).hotswap_en_curso = false;
        }

        let _ = self.finalizar_proceso_interno(
            prep.pid_nuevo,
            EstadoProceso::Fallido(motivo.to_string()),
            false,
        );

        self.registrar_evento(
            "hotswap_revertido",
            prep.pid_viejo,
            &prep.direccion,
            &format!(
                "pid_viejo={}, pid_fallido={}, motivo={}",
                prep.pid_viejo, prep.pid_nuevo, motivo
            ),
        );
        Ok(())
    }

    pub fn obtener_proceso(&self, pid: u64) -> Option<Arc<RegistroProceso>> {
        read_seguro(&self.procesos).get(&pid).cloned()
    }

    pub fn actualizar_estado(&self, pid: u64, nuevo: EstadoProceso) -> Result<(), String> {
        let proc = self
            .obtener_proceso(pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid))?;
        lock_seguro(&proc.meta).estado = nuevo;
        Ok(())
    }

    pub fn registrar_fuel(&self, pid: u64, consumido: u64) {
        if let Some(proc) = self.obtener_proceso(pid) {
            lock_seguro(&proc.meta).fuel_consumido = consumido;
        }
    }

    /// Evalúa la política de supervisión y protege contra bucles de crasheo (*crash-loop breaker*).
    pub fn evaluar_reinicio(&self, pid: u64, fue_fallo: bool) -> bool {
        let Some(proc) = self.obtener_proceso(pid) else {
            return false;
        };
        let aplica = match proc.politica {
            PoliticaReinicio::Nunca => false,
            PoliticaReinicio::SiFalla => fue_fallo,
            PoliticaReinicio::Siempre => true,
        };
        if !aplica {
            return false;
        }
        let ahora = Instant::now();
        let ventana = Duration::from_millis(self.config.ventana_reinicios_ms);
        let mut meta = lock_seguro(&proc.meta);
        meta.reinicios_recientes
            .retain(|&t| ahora.saturating_duration_since(t) <= ventana);
        if meta.reinicios_recientes.len() >= self.config.max_reinicios_ventana {
            return false;
        }
        meta.reinicios_recientes.push(ahora);
        meta.total_reinicios += 1;
        true
    }

    pub fn registrar_reinicio(&self, pid: u64, motivo: &str) {
        if let Some(proc) = self.obtener_proceso(pid) {
            {
                let mut meta = lock_seguro(&proc.meta);
                meta.estado = EstadoProceso::Iniciando;
                meta.contextos_rpc.clear();
                meta.handles.clear();
            }
            lock_seguro(&self.circuit_breakers).remove(&pid);
            let mut rpcs = lock_seguro(&self.rpcs);
            let huerfanos: Vec<u64> = rpcs
                .iter()
                .filter(|(_, e)| e.destino_pid.load(Ordering::Acquire) == pid)
                .map(|(&cid, _)| cid)
                .collect();
            for cid in huerfanos {
                if let Some(est) = rpcs.remove(&cid) {
                    *lock_seguro(&est.resultado) = Some(Err(format!(
                        "Proceso destino @{} ('{}') falló y se está reiniciando ({})",
                        pid, proc.direccion, motivo
                    )));
                    est.cv.notify_all();
                }
            }
            drop(rpcs);
            self.registrar_evento("proceso_reiniciado", pid, &proc.direccion, motivo);
        }
    }

    /// Detiene todos los procesos activos excepto el indicado (limpieza al finalizar el proceso raíz).
    pub fn detener_todos_activos_excepto(&self, excluir_pid: u64) {
        let activos: Vec<u64> = {
            let procs = read_seguro(&self.procesos);
            procs
                .values()
                .filter(|p| p.pid != excluir_pid && p.estado().esta_activo())
                .map(|p| p.pid)
                .collect()
        };
        for pid in activos {
            let _ = self.finalizar_proceso(pid, EstadoProceso::Detenido);
        }
    }

    /// Termina un proceso, reclama sus segmentos `lux://mem/*`, desbloquea RPCs pendientes y notifica al padre.
    pub fn finalizar_proceso(&self, pid: u64, estado_final: EstadoProceso) -> Result<(), String> {
        self.finalizar_proceso_interno(pid, estado_final, true)
    }

    fn finalizar_proceso_interno(
        &self,
        pid: u64,
        estado_final: EstadoProceso,
        notificar_padre: bool,
    ) -> Result<(), String> {
        let proc = self
            .obtener_proceso(pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid))?;
        let detalle = match &estado_final {
            EstadoProceso::Fallido(e) => e.clone(),
            otro => otro.etiqueta().to_string(),
        };

        proc.activo.store(false, Ordering::SeqCst);
        let senales_wait = {
            let mut meta = lock_seguro(&proc.meta);
            meta.estado = estado_final.clone();
            meta.hotswap_en_curso = false;
            meta.candidato_hotswap = false;
            meta.contextos_rpc.clear();
            meta.handles.clear();
            std::mem::take(&mut meta.senales_esperando)
        };
        proc.buzon.cerrar();
        for w in senales_wait {
            if let Some(s) = w.upgrade() {
                s.despertar();
            }
        }
        lock_seguro(&self.circuit_breakers).remove(&pid);

        // Liberar ruta lógica si sigue apuntando a este PID
        {
            let mut rutas = write_seguro(&self.rutas_proc);
            if rutas.get(&proc.direccion).copied() == Some(pid) {
                rutas.remove(&proc.direccion);
            }
        }

        // Reclamar automáticamente todos los segmentos de memoria propiedad de este PID
        let liberados = self.reclamar_segmentos_de(pid);

        // Desbloquear inmediatamente cualquier RPC síncrono esperando a este PID (anti-deadlock)
        {
            let mut rpcs = lock_seguro(&self.rpcs);
            let huérfanos: Vec<u64> = rpcs
                .iter()
                .filter(|(_, e)| e.destino_pid.load(Ordering::Acquire) == pid)
                .map(|(&cid, _)| cid)
                .collect();
            for cid in huérfanos {
                if let Some(est) = rpcs.remove(&cid) {
                    *lock_seguro(&est.resultado) = Some(Err(format!(
                        "Proceso destino @{} ('{}') terminó antes de responder ({})",
                        pid, proc.direccion, detalle
                    )));
                    est.cv.notify_all();
                }
            }
        }

        // Notificar al proceso padre si está vivo
        if notificar_padre {
            if let Some(ppid) = proc.padre_pid {
                if let Some(padre) = self.obtener_proceso(ppid) {
                    if padre.estado().esta_activo() {
                        let msg = MensajeIpc {
                            id: self.siguiente_msg_id.fetch_add(1, Ordering::Relaxed),
                            corr_id: None,
                            origen_pid: 0,
                            origen_uri: "lux://sistema/eventos".to_string(),
                            destino: padre.direccion.clone(),
                            asunto: "proceso_finalizado".to_string(),
                            carga: format!(
                                "{{\"pid\":{},\"direccion\":{},\"estado\":{},\"detalle\":{},\"segmentos_reclamados\":{}}}",
                                pid,
                                json_esc(&proc.direccion),
                                json_esc(estado_final.etiqueta()),
                                json_esc(&detalle),
                                liberados
                            ),
                            marca_ms: ahora_ms(),
                            deadline: None,
                        };
                        let _ = padre.buzon.enviar(msg);
                    }
                }
            }
        }

        // Podar historial de procesos inactivos más antiguos conservando siempre activos y los más recientes
        {
            let mut procs = write_seguro(&self.procesos);
            if procs.len() > MAX_HISTORIAL_PROCESOS {
                let mut inactivos: Vec<u64> = procs
                    .iter()
                    .filter(|(_, p)| !p.estado().esta_activo())
                    .map(|(&id, _)| id)
                    .collect();
                inactivos.sort_unstable();
                let a_podar = (procs.len() - MAX_HISTORIAL_PROCESOS).min(inactivos.len());
                for id in inactivos.into_iter().take(a_podar) {
                    procs.remove(&id);
                }
            }
        }

        self.registrar_evento(
            "proceso_finalizado",
            pid,
            &proc.direccion,
            &format!("estado={}, segmentos_reclamados={}", detalle, liberados),
        );
        Ok(())
    }

    // ==================== 3. BUS IPC ASÍNCRONO, HANDLES Y RPC SÍNCRONO ====================

    /// Resuelve y valida una URI de destino una sola vez, devolviendo un descriptor numérico base 1.
    pub fn abrir_handle(&self, origen_pid: u64, direccion_str: &str) -> Result<u32, String> {
        let origen_proc = self
            .obtener_proceso(origen_pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", origen_pid))?;
        if !origen_proc.estado().esta_activo() {
            return Err(format!("El proceso origen @{} no está activo", origen_pid));
        }

        let dir = self.resolver_direccion(direccion_str)?;
        let direccion_canonica = dir.canonica();
        let destino = if let Some((nodo, destino_remoto)) = dir.extraer_destino_remoto()? {
            DestinoHandle::Remoto {
                nodo,
                destino_remoto,
            }
        } else {
            let destino_pid = match dir {
                DireccionKernel::Pid(pid) => pid,
                DireccionKernel::Logica {
                    espacio: EspacioKernel::Proc,
                    ruta,
                } => {
                    let canon = format!("lux://proc/{}", ruta);
                    read_seguro(&self.rutas_proc)
                        .get(&canon)
                        .copied()
                        .ok_or_else(|| format!("No existe ningún proceso activo en '{}'", canon))?
                }
                otra => {
                    return Err(format!(
                        "La dirección '{}' resolvió a '{}', que no apunta a un proceso",
                        direccion_str, otra
                    ));
                }
            };
            let proc_dest = self
                .obtener_proceso(destino_pid)
                .ok_or_else(|| format!("Proceso destino @{} no encontrado", destino_pid))?;
            if !proc_dest.estado().esta_activo() {
                return Err(format!(
                    "El proceso destino @{} ('{}') no está activo ({})",
                    destino_pid,
                    direccion_canonica,
                    proc_dest.estado().etiqueta()
                ));
            }
            DestinoHandle::Local { destino_pid }
        };

        let mut meta = lock_seguro(&origen_proc.meta);
        if !meta.estado.esta_activo() {
            return Err(format!("El proceso origen @{} no está activo", origen_pid));
        }
        let entrada = HandleIpc {
            direccion_canonica,
            destino,
        };
        if let Some(pos) = meta.handles.iter().position(|slot| slot.is_none()) {
            meta.handles[pos] = Some(entrada);
            return Ok((pos + 1) as u32);
        }
        if meta.handles.len() >= MAX_HANDLES_POR_PROCESO {
            return Err(format!(
                "Límite de handles IPC por proceso alcanzado ({})",
                MAX_HANDLES_POR_PROCESO
            ));
        }
        meta.handles.push(Some(entrada));
        Ok(meta.handles.len() as u32)
    }

    /// Libera el descriptor numérico en O(1), dejando el slot disponible para reutilización.
    pub fn cerrar_handle(&self, origen_pid: u64, handle: u32) -> Result<bool, String> {
        let origen_proc = self
            .obtener_proceso(origen_pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", origen_pid))?;
        if handle == 0 {
            return Ok(false);
        }
        let mut meta = lock_seguro(&origen_proc.meta);
        let Some(slot) = meta.handles.get_mut((handle - 1) as usize) else {
            return Ok(false);
        };
        if slot.is_none() {
            return Ok(false);
        }
        *slot = None;
        Ok(true)
    }

    pub(crate) fn resolver_handle(
        &self,
        origen_pid: u64,
        handle: u32,
    ) -> Result<(String, DestinoHandle), String> {
        if handle == 0 {
            return Err("Handle IPC inválido: 0".to_string());
        }
        let origen_proc = self
            .obtener_proceso(origen_pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", origen_pid))?;
        let meta = lock_seguro(&origen_proc.meta);
        let slot = meta
            .handles
            .get((handle - 1) as usize)
            .and_then(|s| s.as_ref())
            .ok_or_else(|| format!("Handle IPC inválido o cerrado: {}", handle))?;
        Ok((slot.direccion_canonica.clone(), slot.destino.clone()))
    }

    /// Envía un mensaje IPC en O(1) usando un descriptor numérico pre-resuelto.
    pub fn enviar_por_handle(
        &self,
        origen_pid: u64,
        handle: u32,
        op_id: u32,
        carga: &str,
    ) -> Result<bool, String> {
        let (canon, destino) = self.resolver_handle(origen_pid, handle)?;
        match destino {
            DestinoHandle::Local { destino_pid } => {
                let asunto = format!("op:{}", op_id);
                self.enviar_a_pid(origen_pid, destino_pid, &asunto, carga)
            }
            DestinoHandle::Remoto { .. } => Err(format!(
                "El handle {} ('{}') apunta a un destino remoto 'lux://red/*' y requiere transporte del host",
                handle, canon
            )),
        }
    }

    pub fn enviar(
        &self,
        origen_pid: u64,
        destino_str: &str,
        asunto: &str,
        carga: &str,
    ) -> Result<bool, String> {
        let destino_pid = self.resolver_pid(destino_str)?;
        self.enviar_a_pid(origen_pid, destino_pid, asunto, carga)
    }

    pub(crate) fn enviar_a_pid(
        &self,
        origen_pid: u64,
        destino_pid: u64,
        asunto: &str,
        carga: &str,
    ) -> Result<bool, String> {
        let proc_dest = self
            .obtener_proceso(destino_pid)
            .ok_or_else(|| format!("Proceso destino @{} no encontrado", destino_pid))?;
        let origen_uri = self
            .obtener_proceso(origen_pid)
            .map(|p| p.direccion.clone())
            .unwrap_or_else(|| format!("@{}", origen_pid));

        let msg = MensajeIpc {
            id: self.siguiente_msg_id.fetch_add(1, Ordering::Relaxed),
            corr_id: None,
            origen_pid,
            origen_uri,
            destino: proc_dest.direccion.clone(),
            asunto: asunto.to_string(),
            carga: carga.to_string(),
            marca_ms: ahora_ms(),
            deadline: None,
        };
        proc_dest.buzon.enviar(msg)
    }

    pub fn recibir(&self, pid: u64, timeout_ms: u64) -> Result<Option<MensajeIpc>, String> {
        let proc = self
            .obtener_proceso(pid)
            .ok_or_else(|| format!("Proceso @{} no encontrado", pid))?;
        let estado_prev = proc.estado();
        if estado_prev == EstadoProceso::Ejecutando && timeout_ms > 0 {
            lock_seguro(&proc.meta).estado = EstadoProceso::EsperandoIpc;
        }
        let msg = proc.buzon.recibir(timeout_ms);
        if let Some(ref m) = msg {
            if let (Some(cid), Some(dl)) = (m.corr_id, m.deadline) {
                let activos: HashSet<u64> = {
                    let rpcs = lock_seguro(&self.rpcs);
                    let meta = lock_seguro(&proc.meta);
                    meta.contextos_rpc
                        .iter()
                        .filter(|(old_cid, _)| rpcs.contains_key(old_cid))
                        .map(|(old_cid, _)| *old_cid)
                        .collect()
                };
                let mut meta = lock_seguro(&proc.meta);
                if meta.estado == EstadoProceso::EsperandoIpc {
                    meta.estado = EstadoProceso::Ejecutando;
                }
                meta.contextos_rpc
                    .retain(|(old_cid, _)| activos.contains(old_cid));
                meta.contextos_rpc.push((cid, dl));
                return Ok(msg);
            }
        }
        let mut meta = lock_seguro(&proc.meta);
        if meta.estado == EstadoProceso::EsperandoIpc {
            meta.estado = EstadoProceso::Ejecutando;
        }
        Ok(msg)
    }

    fn umbral_cb_efectivo(&self) -> u32 {
        self.config.circuit_breaker_umbral_fallos.max(3)
    }

    fn enfriamiento_cb_efectivo(&self) -> Duration {
        Duration::from_millis(self.config.circuit_breaker_enfriamiento_ms.max(1))
    }

    fn adquirir_permiso_cb(&self, destino_pid: u64, destino_uri: &str) -> Result<bool, ErrorRpc> {
        let ahora = Instant::now();
        let mut cbs = lock_seguro(&self.circuit_breakers);
        match cbs.get_mut(&destino_pid) {
            None | Some(EstadoCircuitBreaker::Cerrado { .. }) => Ok(false),
            Some(st @ EstadoCircuitBreaker::Abierto { .. }) => {
                let hasta = match *st {
                    EstadoCircuitBreaker::Abierto { hasta } => hasta,
                    _ => ahora,
                };
                if ahora < hasta {
                    let restante_ms = hasta.saturating_duration_since(ahora).as_millis();
                    return Err(ErrorRpc {
                        motivo: MotivoFalloRpc::CircuitoAbierto,
                        mensaje: format!(
                            "Circuit breaker abierto para '{}' (@{}): enfriamiento activo ({} ms restantes)",
                            destino_uri, destino_pid, restante_ms
                        ),
                    });
                }
                *st = EstadoCircuitBreaker::SemiAbierto {
                    sonda_en_vuelo: true,
                };
                Ok(true)
            }
            Some(EstadoCircuitBreaker::SemiAbierto { sonda_en_vuelo }) => {
                if *sonda_en_vuelo {
                    return Err(ErrorRpc {
                        motivo: MotivoFalloRpc::CircuitoAbierto,
                        mensaje: format!(
                            "Circuit breaker semi-abierto para '{}' (@{}): sonda en vuelo",
                            destino_uri, destino_pid
                        ),
                    });
                }
                *sonda_en_vuelo = true;
                Ok(true)
            }
        }
    }

    fn registrar_exito_cb(&self, destino_pid: u64) {
        let mut cbs = lock_seguro(&self.circuit_breakers);
        cbs.insert(
            destino_pid,
            EstadoCircuitBreaker::Cerrado {
                fallos_consecutivos: 0,
            },
        );
    }

    fn registrar_fallo_cb(&self, destino_pid: u64) {
        let umbral = self.umbral_cb_efectivo();
        let enfriamiento = self.enfriamiento_cb_efectivo();
        let ahora = Instant::now();
        let mut cbs = lock_seguro(&self.circuit_breakers);
        match cbs.get_mut(&destino_pid) {
            Some(EstadoCircuitBreaker::Cerrado {
                fallos_consecutivos,
            }) => {
                *fallos_consecutivos = fallos_consecutivos.saturating_add(1);
                if *fallos_consecutivos >= umbral {
                    cbs.insert(
                        destino_pid,
                        EstadoCircuitBreaker::Abierto {
                            hasta: ahora + enfriamiento,
                        },
                    );
                }
            }
            Some(EstadoCircuitBreaker::SemiAbierto { .. }) => {
                cbs.insert(
                    destino_pid,
                    EstadoCircuitBreaker::Abierto {
                        hasta: ahora + enfriamiento,
                    },
                );
            }
            Some(EstadoCircuitBreaker::Abierto { .. }) => {}
            None => {
                let fallos = 1;
                if fallos >= umbral {
                    cbs.insert(
                        destino_pid,
                        EstadoCircuitBreaker::Abierto {
                            hasta: ahora + enfriamiento,
                        },
                    );
                } else {
                    cbs.insert(
                        destino_pid,
                        EstadoCircuitBreaker::Cerrado {
                            fallos_consecutivos: fallos,
                        },
                    );
                }
            }
        }
    }

    fn liberar_sonda_cb(&self, destino_pid: u64) {
        let mut cbs = lock_seguro(&self.circuit_breakers);
        if let Some(EstadoCircuitBreaker::SemiAbierto { sonda_en_vuelo }) =
            cbs.get_mut(&destino_pid)
        {
            *sonda_en_vuelo = false;
        }
    }

    /// RPC síncrono correlacionado con detección de ciclos, deadlines jerárquicos y circuit breaker.
    pub fn llamar(
        &self,
        origen_pid: u64,
        destino_str: &str,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, String> {
        self.llamar_detallado(origen_pid, destino_str, asunto, carga, timeout_ms)
            .map_err(|e| e.mensaje)
    }

    /// Ejecuta una llamada RPC síncrona en O(1) usando un descriptor numérico pre-resuelto.
    #[allow(dead_code)]
    pub fn llamar_por_handle(
        &self,
        origen_pid: u64,
        handle: u32,
        op_id: u32,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, String> {
        self.llamar_por_handle_detallado(origen_pid, handle, op_id, carga, timeout_ms)
            .map_err(|e| e.mensaje)
    }

    pub fn llamar_por_handle_detallado(
        &self,
        origen_pid: u64,
        handle: u32,
        op_id: u32,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, ErrorRpc> {
        let err_otro = |mensaje: String| ErrorRpc {
            motivo: MotivoFalloRpc::Otro,
            mensaje,
        };
        let (canon, destino) = self
            .resolver_handle(origen_pid, handle)
            .map_err(&err_otro)?;
        match destino {
            DestinoHandle::Local { destino_pid } => {
                let asunto = format!("op:{}", op_id);
                self.llamar_detallado_pid(origen_pid, destino_pid, &asunto, carga, timeout_ms)
            }
            DestinoHandle::Remoto { .. } => Err(err_otro(format!(
                "El handle {} ('{}') apunta a un destino remoto 'lux://red/*' y requiere transporte del host",
                handle, canon
            ))),
        }
    }

    pub fn llamar_detallado(
        &self,
        origen_pid: u64,
        destino_str: &str,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, ErrorRpc> {
        let err_otro = |mensaje: String| ErrorRpc {
            motivo: MotivoFalloRpc::Otro,
            mensaje,
        };
        let destino_pid = self.resolver_pid(destino_str).map_err(&err_otro)?;
        self.llamar_detallado_pid(origen_pid, destino_pid, asunto, carga, timeout_ms)
    }

    pub(crate) fn llamar_detallado_pid(
        &self,
        origen_pid: u64,
        destino_pid: u64,
        asunto: &str,
        carga: &str,
        timeout_ms: u64,
    ) -> Result<String, ErrorRpc> {
        let err_otro = |mensaje: String| ErrorRpc {
            motivo: MotivoFalloRpc::Otro,
            mensaje,
        };
        if destino_pid == origen_pid && origen_pid != 0 {
            self.ciclos_rpc_bloqueados.fetch_add(1, Ordering::Relaxed);
            return Err(ErrorRpc {
                motivo: MotivoFalloRpc::CicloDetectado,
                mensaje: format!(
                    "Ciclo RPC directo prohibido: auto-llamada síncrona sobre @{} (provocaría deadlock)",
                    origen_pid
                ),
            });
        }
        let proc_dest = self
            .obtener_proceso(destino_pid)
            .ok_or_else(|| err_otro(format!("Proceso destino @{} no encontrado", destino_pid)))?;
        if !proc_dest.estado().esta_activo() {
            return Err(err_otro(format!(
                "El proceso destino @{} no está activo ({})",
                destino_pid,
                proc_dest.estado().etiqueta()
            )));
        }

        let origen_proc = if origen_pid != 0 {
            self.obtener_proceso(origen_pid)
        } else {
            None
        };
        let origen_uri = origen_proc
            .as_ref()
            .map(|p| p.direccion.clone())
            .unwrap_or_else(|| format!("@{}", origen_pid));

        let ahora = Instant::now();
        let deadline_propio = ahora + Duration::from_millis(timeout_ms.max(1));
        let deadline_padre = origen_proc.as_ref().and_then(|p| {
            lock_seguro(&p.meta)
                .contextos_rpc
                .iter()
                .map(|(_, dl)| *dl)
                .min()
        });
        let deadline_efectivo = if let Some(dl_padre) = deadline_padre {
            self.deadlines_propagados.fetch_add(1, Ordering::Relaxed);
            if ahora >= dl_padre {
                return Err(ErrorRpc {
                    motivo: MotivoFalloRpc::DeadlineExpirado,
                    mensaje: format!(
                        "Deadline RPC padre expirado antes de llamar a '{}' (@{})",
                        proc_dest.direccion, destino_pid
                    ),
                });
            }
            deadline_propio.min(dl_padre)
        } else {
            deadline_propio
        };

        // Detección atómica de ciclos transitivos y registro de arista con guardia RAII.
        let _guardia_arista = if origen_pid != 0 {
            let mut grafo = lock_seguro(&self.grafo_rpc);
            if let Some(camino) = buscar_camino_rpc(&grafo, destino_pid, origen_pid) {
                self.ciclos_rpc_bloqueados.fetch_add(1, Ordering::Relaxed);
                let mut traza = Vec::with_capacity(camino.len() + 1);
                traza.push(format!("@{}", origen_pid));
                for nodo in camino {
                    traza.push(format!("@{}", nodo));
                }
                return Err(ErrorRpc {
                    motivo: MotivoFalloRpc::CicloDetectado,
                    mensaje: format!(
                        "Ciclo RPC detectado: {} (bloqueado para evitar deadlock)",
                        traza.join(" -> ")
                    ),
                });
            }
            *grafo
                .entry(origen_pid)
                .or_default()
                .entry(destino_pid)
                .or_insert(0) += 1;
            Some(GuardiaAristaRpc {
                grafo: &self.grafo_rpc,
                origen_pid,
                destino_pid,
            })
        } else {
            None
        };

        let es_sonda = self.adquirir_permiso_cb(destino_pid, &proc_dest.direccion)?;
        let mut guardia_cb = GuardiaSondaCb {
            nucleo: self,
            destino_pid,
            es_sonda,
            finalizado: false,
        };

        let corr_id = self.siguiente_msg_id.fetch_add(1, Ordering::Relaxed);
        let estado_rpc = Arc::new(EstadoRpc {
            destino_pid: AtomicU64::new(destino_pid),
            resultado: Mutex::new(None),
            cv: Condvar::new(),
        });

        lock_seguro(&self.rpcs).insert(corr_id, Arc::clone(&estado_rpc));

        let msg = MensajeIpc {
            id: corr_id,
            corr_id: Some(corr_id),
            origen_pid,
            origen_uri,
            destino: proc_dest.direccion.clone(),
            asunto: asunto.to_string(),
            carga: carga.to_string(),
            marca_ms: ahora_ms(),
            deadline: Some(deadline_efectivo),
        };

        match proc_dest.buzon.enviar(msg) {
            Ok(true) => {}
            Ok(false) => {
                lock_seguro(&self.rpcs).remove(&corr_id);
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                return Err(err_otro(format!(
                    "Buzón lleno en '{}' (@{}): backpressure activado",
                    proc_dest.direccion, destino_pid
                )));
            }
            Err(e) => {
                lock_seguro(&self.rpcs).remove(&corr_id);
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                return Err(err_otro(e));
            }
        }

        let mut res = lock_seguro(&estado_rpc.resultado);
        while res.is_none() {
            let ahora_espera = Instant::now();
            if ahora_espera >= deadline_efectivo {
                drop(res);
                lock_seguro(&self.rpcs).remove(&corr_id);
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                let espera_real_ms = deadline_efectivo
                    .saturating_duration_since(ahora)
                    .as_millis();
                return Err(ErrorRpc {
                    motivo: if deadline_padre.is_some_and(|dl| dl <= deadline_propio) {
                        MotivoFalloRpc::DeadlineExpirado
                    } else {
                        MotivoFalloRpc::Otro
                    },
                    mensaje: format!(
                        "Timeout RPC ({} ms efectivos) esperando respuesta de '{}'",
                        espera_real_ms.max(1),
                        proc_dest.direccion
                    ),
                });
            }
            let (nuevo, _) = estado_rpc
                .cv
                .wait_timeout(res, deadline_efectivo - ahora_espera)
                .unwrap_or_else(|e| e.into_inner());
            res = nuevo;
        }

        let respuesta = res.take().unwrap();
        drop(res);
        lock_seguro(&self.rpcs).remove(&corr_id);
        match respuesta {
            Ok(val) => {
                guardia_cb.registrar_exito();
                Ok(val)
            }
            Err(e) => {
                guardia_cb.registrar_fallo_si_activo(&proc_dest);
                Err(err_otro(e))
            }
        }
    }

    pub fn responder(&self, corr_id: u64, carga: &str) -> Result<bool, String> {
        let Some(estado_rpc) = lock_seguro(&self.rpcs).remove(&corr_id) else {
            return Ok(false);
        };
        let destino_pid = estado_rpc.destino_pid.load(Ordering::Acquire);
        *lock_seguro(&estado_rpc.resultado) = Some(Ok(carga.to_string()));
        estado_rpc.cv.notify_all();
        if let Some(proc) = self.obtener_proceso(destino_pid) {
            lock_seguro(&proc.meta)
                .contextos_rpc
                .retain(|(cid, _)| *cid != corr_id);
        }
        Ok(true)
    }

    pub fn responder_como(
        &self,
        respondedor_pid: u64,
        corr_id: u64,
        carga: &str,
    ) -> Result<bool, String> {
        if respondedor_pid != 0 {
            if let Some(proc) = self.obtener_proceso(respondedor_pid) {
                lock_seguro(&proc.meta)
                    .contextos_rpc
                    .retain(|(cid, _)| *cid != corr_id);
            }
        }
        self.responder(corr_id, carga)
    }

    // ==================== 4. SEGMENTOS DE MEMORIA `lux://mem/*` ====================

    pub fn mem_crear(
        &self,
        propietario_pid: u64,
        direccion_str: &str,
        tamano: usize,
    ) -> Result<(), String> {
        let dir = self.resolver_direccion(direccion_str)?;
        if !matches!(
            dir,
            DireccionKernel::Logica {
                espacio: EspacioKernel::Mem,
                ..
            }
        ) {
            return Err(format!(
                "Los segmentos de memoria deben vivir bajo 'lux://mem/<nombre>', no '{}'",
                dir
            ));
        }
        if tamano == 0 || tamano > self.config.max_segmento_bytes {
            return Err(format!(
                "Tamaño de segmento inválido ({} bytes; máximo permitido: {} bytes)",
                tamano, self.config.max_segmento_bytes
            ));
        }
        let canon = dir.canonica();

        let mut segs = write_seguro(&self.segmentos);
        if segs.contains_key(&canon) {
            return Err(format!("El segmento '{}' ya existe", canon));
        }

        let mut usada = lock_seguro(&self.mem_usada_bytes);
        if usada.saturating_add(tamano) > self.config.cuota_memoria_total_bytes {
            return Err(format!(
                "Cuota global de memoria compartida excedida ({} + {} > {} bytes)",
                *usada, tamano, self.config.cuota_memoria_total_bytes
            ));
        }

        let mut permisos = HashMap::new();
        permisos.insert(propietario_pid, PermisoMem::LecturaEscritura);
        let datos = vec![0u8; tamano];
        let digest_sha256 = calcular_sha256_segmento(&datos);

        segs.insert(
            canon.clone(),
            SegmentoMemoria {
                propietario_pid,
                datos,
                frente: None,
                ultimo_delta: Vec::new(),
                frame_version: 0,
                senal: Arc::new(SenalSegmento::nueva()),
                permisos,
                version: 1,
                ultimo_escritor_pid: propietario_pid,
                digest_sha256,
                frente_digest_sha256: None,
            },
        );
        *usada += tamano;
        drop(usada);
        drop(segs);

        self.registrar_evento(
            "mem_creada",
            propietario_pid,
            &canon,
            &format!("{} bytes", tamano),
        );
        Ok(())
    }

    pub fn mem_otorgar(
        &self,
        solicitante_pid: u64,
        direccion_str: &str,
        destino_pid: u64,
        permiso: PermisoMem,
    ) -> Result<(), String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let mut segs = write_seguro(&self.segmentos);
        let seg = segs
            .get_mut(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
        if solicitante_pid != 0 && seg.propietario_pid != solicitante_pid {
            return Err(format!(
                "Solo el propietario (@{}) puede otorgar permisos sobre '{}'",
                seg.propietario_pid, canon
            ));
        }
        seg.permisos.insert(destino_pid, permiso);
        Ok(())
    }

    pub fn mem_otorgar_modo(
        &self,
        solicitante_pid: u64,
        direccion_str: &str,
        destino_pid: u64,
        modo: &str,
    ) -> Result<(), String> {
        let m = modo.trim().to_ascii_lowercase();
        if matches!(m.as_str(), "ninguno" | "revocar" | "none" | "") {
            let canon = self.resolver_direccion(direccion_str)?.canonica();
            let mut segs = write_seguro(&self.segmentos);
            let seg = segs
                .get_mut(&canon)
                .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
            if solicitante_pid != 0 && seg.propietario_pid != solicitante_pid {
                return Err(format!(
                    "Solo el propietario (@{}) puede revocar permisos sobre '{}'",
                    seg.propietario_pid, canon
                ));
            }
            seg.permisos.remove(&destino_pid);
            return Ok(());
        }
        let permiso = PermisoMem::desde_str(&m).ok_or_else(|| {
            format!(
                "Modo de memoria inválido '{}'. Usa 'r', 'w', 'rw' o 'ninguno'",
                modo
            )
        })?;
        self.mem_otorgar(solicitante_pid, direccion_str, destino_pid, permiso)
    }

    pub fn mem_presentar(&self, pid: u64, direccion_str: &str) -> Result<u64, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let (nueva_version, senal) = {
            let mut segs = write_seguro(&self.segmentos);
            let seg = segs
                .get_mut(&canon)
                .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
            let autorizado = pid == 0
                || seg.propietario_pid == pid
                || seg
                    .permisos
                    .get(&pid)
                    .map(|p| p.puede_escribir())
                    .unwrap_or(false);
            if !autorizado {
                return Err(format!(
                    "Permiso denegado: @{} no tiene escritura para presentar '{}'",
                    pid, canon
                ));
            }
            seg.verificar_consistencia_datos(&canon)?;
            seg.verificar_consistencia_frente(&canon)?;
            let next_ver = seg.frame_version + 1;
            let paquete = match seg.frente.as_deref() {
                Some(anterior) => codificar_delta_bloques(next_ver, anterior, &seg.datos)?,
                None => codificar_frame_completo(next_ver, &seg.datos)?,
            };
            if let Some(frente) = seg.frente.as_mut() {
                frente.copy_from_slice(&seg.datos);
            } else {
                seg.frente = Some(seg.datos.clone());
            }
            seg.ultimo_delta = paquete;
            seg.frame_version = next_ver;
            seg.frente_digest_sha256 = Some(seg.digest_sha256);
            seg.ultimo_escritor_pid = pid;
            (next_ver, Arc::clone(&seg.senal))
        };
        senal.notificar(nueva_version);
        Ok(nueva_version)
    }

    pub fn mem_esperar(
        &self,
        pid: u64,
        direccion_str: &str,
        version_conocida: u64,
        timeout_ms: u64,
    ) -> Result<u64, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let senal = {
            let segs = read_seguro(&self.segmentos);
            let seg = segs
                .get(&canon)
                .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
            let autorizado = pid == 0
                || seg.propietario_pid == pid
                || seg
                    .permisos
                    .get(&pid)
                    .map(|p| p.puede_leer())
                    .unwrap_or(false);
            if !autorizado {
                return Err(format!(
                    "Permiso denegado: @{} no tiene lectura para esperar '{}'",
                    pid, canon
                ));
            }
            Arc::clone(&seg.senal)
        };
        if pid == 0 {
            return Ok(senal.esperar_cambio(version_conocida, timeout_ms));
        }
        let Some(proc) = self.obtener_proceso(pid) else {
            return Ok(senal.esperar_cambio(version_conocida, timeout_ms));
        };

        struct GuardiaEspera<'a> {
            proc: &'a RegistroProceso,
            weak: Weak<SenalSegmento>,
        }
        impl Drop for GuardiaEspera<'_> {
            fn drop(&mut self) {
                let mut meta = lock_seguro(&self.proc.meta);
                meta.senales_esperando
                    .retain(|w| !Weak::ptr_eq(w, &self.weak) && w.strong_count() > 0);
            }
        }

        let weak_reg = Arc::downgrade(&senal);
        {
            let mut meta = lock_seguro(&proc.meta);
            if !meta.estado.esta_activo() {
                return Ok(senal.esperar_cambio_con_proceso(
                    version_conocida,
                    0,
                    Some(&proc.activo),
                ));
            }
            meta.senales_esperando.retain(|w| w.strong_count() > 0);
            meta.senales_esperando.push(weak_reg.clone());
        }
        let _guardia = GuardiaEspera {
            proc: proc.as_ref(),
            weak: weak_reg,
        };
        Ok(senal.esperar_cambio_con_proceso(version_conocida, timeout_ms, Some(&proc.activo)))
    }

    pub fn mem_delta(
        &self,
        pid: u64,
        direccion_str: &str,
        desde_version: u64,
    ) -> Result<Vec<u8>, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let segs = read_seguro(&self.segmentos);
        let seg = segs
            .get(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;
        let autorizado = pid == 0
            || seg.propietario_pid == pid
            || seg
                .permisos
                .get(&pid)
                .map(|p| p.puede_leer())
                .unwrap_or(false);
        if !autorizado {
            return Err(format!(
                "Permiso denegado: @{} no tiene lectura sobre '{}'",
                pid, canon
            ));
        }
        if seg.frame_version == 0 || desde_version >= seg.frame_version {
            return Ok(Vec::new());
        }
        if seg.frente.is_some() {
            seg.verificar_consistencia_frente(&canon)?;
        } else {
            seg.verificar_consistencia_datos(&canon)?;
        }
        if desde_version.saturating_add(1) == seg.frame_version && !seg.ultimo_delta.is_empty() {
            return Ok(seg.ultimo_delta.clone());
        }
        let frente = seg.frente.as_deref().unwrap_or(&seg.datos);
        codificar_frame_completo(seg.frame_version, frente)
    }

    pub fn mem_escribir(
        &self,
        pid: u64,
        direccion_str: &str,
        offset: usize,
        datos: &[u8],
    ) -> Result<u64, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let mut segs = write_seguro(&self.segmentos);
        let seg = segs
            .get_mut(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;

        let autorizado = pid == 0
            || seg.propietario_pid == pid
            || seg
                .permisos
                .get(&pid)
                .map(|p| p.puede_escribir())
                .unwrap_or(false);
        if !autorizado {
            return Err(format!(
                "Permiso denegado: @{} no tiene escritura sobre '{}'",
                pid, canon
            ));
        }

        let fin = offset
            .checked_add(datos.len())
            .ok_or_else(|| "Desbordamiento de offset en segmento de memoria".to_string())?;
        if fin > seg.datos.len() {
            return Err(format!(
                "Escritura fuera de límites en '{}' ({}..{} > {})",
                canon,
                offset,
                fin,
                seg.datos.len()
            ));
        }
        seg.verificar_consistencia_datos(&canon)?;
        seg.datos[offset..fin].copy_from_slice(datos);
        seg.version += 1;
        seg.ultimo_escritor_pid = pid;
        seg.digest_sha256 = calcular_sha256_segmento(&seg.datos);
        Ok(seg.version)
    }

    pub fn mem_leer(
        &self,
        pid: u64,
        direccion_str: &str,
        offset: usize,
        longitud: usize,
    ) -> Result<(Vec<u8>, u64), String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let segs = read_seguro(&self.segmentos);
        let seg = segs
            .get(&canon)
            .ok_or_else(|| format!("Segmento '{}' no encontrado", canon))?;

        let autorizado = pid == 0
            || seg.propietario_pid == pid
            || seg
                .permisos
                .get(&pid)
                .map(|p| p.puede_leer())
                .unwrap_or(false);
        if !autorizado {
            return Err(format!(
                "Permiso denegado: @{} no tiene lectura sobre '{}'",
                pid, canon
            ));
        }

        let fin = offset
            .checked_add(longitud)
            .ok_or_else(|| "Desbordamiento de offset en segmento de memoria".to_string())?;
        if fin > seg.datos.len() {
            return Err(format!(
                "Lectura fuera de límites en '{}' ({}..{} > {})",
                canon,
                offset,
                fin,
                seg.datos.len()
            ));
        }
        seg.verificar_consistencia_datos(&canon)?;
        Ok((seg.datos[offset..fin].to_vec(), seg.version))
    }

    pub fn mem_liberar(&self, pid: u64, direccion_str: &str) -> Result<bool, String> {
        let canon = self.resolver_direccion(direccion_str)?.canonica();
        let mut segs = write_seguro(&self.segmentos);
        let Some(seg) = segs.get(&canon) else {
            return Ok(false);
        };
        if pid != 0 && seg.propietario_pid != pid {
            return Err(format!(
                "Solo el propietario (@{}) puede liberar '{}'",
                seg.propietario_pid, canon
            ));
        }
        let tam = seg.datos.len();
        if let Some(eliminado) = segs.remove(&canon) {
            eliminado.senal.cerrar();
        }
        let mut usada = lock_seguro(&self.mem_usada_bytes);
        *usada = usada.saturating_sub(tam);
        Ok(true)
    }

    /// Transfiere atómicamente la propiedad y permisos de los segmentos `lux://mem/*` de `pid_viejo` a `pid_nuevo`.
    pub fn transferir_segmentos(&self, pid_viejo: u64, pid_nuevo: u64) -> usize {
        self.transferir_segmentos_con_snapshot(pid_viejo, pid_nuevo)
            .0
            .len()
    }

    fn transferir_segmentos_con_snapshot(
        &self,
        pid_viejo: u64,
        pid_nuevo: u64,
    ) -> (Vec<String>, Vec<(String, PermisoMem)>) {
        if pid_viejo == pid_nuevo {
            return (Vec::new(), Vec::new());
        }
        let mut propios = Vec::new();
        let mut compartidos = Vec::new();
        let mut segs = write_seguro(&self.segmentos);
        for (canon, seg) in segs.iter_mut() {
            if seg.propietario_pid == pid_viejo {
                seg.propietario_pid = pid_nuevo;
                if let Some(perm) = seg.permisos.remove(&pid_viejo) {
                    seg.permisos.entry(pid_nuevo).or_insert(perm);
                }
                propios.push(canon.clone());
            } else if let Some(perm) = seg.permisos.remove(&pid_viejo) {
                seg.permisos.entry(pid_nuevo).or_insert(perm);
                compartidos.push((canon.clone(), perm));
            }
        }
        (propios, compartidos)
    }

    fn reclamar_segmentos_de(&self, pid: u64) -> usize {
        let mut segs = write_seguro(&self.segmentos);
        let mut a_borrar = Vec::new();
        let mut bytes_liberados = 0usize;
        for (clave, seg) in segs.iter() {
            if seg.propietario_pid == pid {
                a_borrar.push(clave.clone());
                bytes_liberados += seg.datos.len();
            }
        }
        for k in &a_borrar {
            if let Some(eliminado) = segs.remove(k) {
                eliminado.senal.cerrar();
            }
        }
        if bytes_liberados > 0 {
            let mut usada = lock_seguro(&self.mem_usada_bytes);
            *usada = usada.saturating_sub(bytes_liberados);
        }
        a_borrar.len()
    }

    // ==================== 5. /proc VIRTUAL (`lux://sistema/*`) ====================

    /// Introspección en JSON sobre el espacio virtual `lux://sistema/*`.
    pub fn inspeccionar(&self, direccion_str: &str) -> Result<String, String> {
        let dir = DireccionKernel::parsear(direccion_str)?;
        let DireccionKernel::Logica {
            espacio: EspacioKernel::Sistema,
            ruta,
        } = dir
        else {
            return Err(format!(
                "La introspección requiere una dirección 'lux://sistema/*', no '{}'",
                dir
            ));
        };

        match ruta.as_str() {
            "procesos" => {
                let procs = read_seguro(&self.procesos);
                let mut lista: Vec<&Arc<RegistroProceso>> = procs.values().collect();
                lista.sort_by_key(|p| p.pid);
                let items: Vec<String> = lista
                    .into_iter()
                    .map(|p| {
                        let meta = lock_seguro(&p.meta);
                        let (pend, env, rec, rech) = p.buzon.metricas();
                        format!(
                            "{{\"pid\":{},\"padre\":{},\"direccion\":{},\"estado\":{},\"politica\":{},\"max_fuel\":{},\"fuel_consumido\":{},\"reinicios\":{},\"buzon\":{{\"pendientes\":{},\"enviados\":{},\"recibidos\":{},\"rechazados\":{}}}}}",
                            p.pid,
                            p.padre_pid
                                .map(|x| x.to_string())
                                .unwrap_or_else(|| "null".to_string()),
                            json_esc(&p.direccion),
                            json_esc(meta.estado.etiqueta()),
                            json_esc(p.politica.como_str()),
                            p.max_fuel,
                            meta.fuel_consumido,
                            meta.total_reinicios,
                            pend,
                            env,
                            rec,
                            rech
                        )
                    })
                    .collect();
                Ok(format!("[{}]", items.join(",")))
            }
            "montajes" => {
                let tabla = read_seguro(&self.montajes);
                let mut pares: Vec<(&String, &String)> = tabla.iter().collect();
                pares.sort_by(|a, b| a.0.cmp(b.0));
                let items: Vec<String> = pares
                    .into_iter()
                    .map(|(k, v)| format!("{{\"alias\":{},\"destino\":{}}}", json_esc(k), json_esc(v)))
                    .collect();
                Ok(format!("[{}]", items.join(",")))
            }
            "memoria" => {
                let segs = read_seguro(&self.segmentos);
                let usada = *lock_seguro(&self.mem_usada_bytes);
                let mut nombres: Vec<&String> = segs.keys().collect();
                nombres.sort();
                let items: Vec<String> = nombres
                    .into_iter()
                    .map(|k| {
                        let s = &segs[k];
                        let digest_hex = crate::cripto::hex_codificar(&s.digest_sha256);
                        let frente_hex = s
                            .frente_digest_sha256
                            .as_ref()
                            .map(|d| json_esc(&crate::cripto::hex_codificar(d)))
                            .unwrap_or_else(|| "null".to_string());
                        let integridad_ok = s.verificar_consistencia_datos(k).is_ok()
                            && s.verificar_consistencia_frente(k).is_ok();
                        format!(
                            "{{\"direccion\":{},\"propietario_pid\":{},\"bytes\":{},\"version\":{},\"frame_version\":{},\"ultimo_escritor_pid\":{},\"digest_sha256\":{},\"frente_digest_sha256\":{},\"integridad_ok\":{},\"clientes\":{}}}",
                            json_esc(k),
                            s.propietario_pid,
                            s.datos.len(),
                            s.version,
                            s.frame_version,
                            s.ultimo_escritor_pid,
                            json_esc(&digest_hex),
                            frente_hex,
                            integridad_ok,
                            s.permisos.len()
                        )
                    })
                    .collect();
                Ok(format!(
                    "{{\"usada_bytes\":{},\"cuota_bytes\":{},\"segmentos\":[{}]}}",
                    usada,
                    self.config.cuota_memoria_total_bytes,
                    items.join(",")
                ))
            }
            "eventos" => {
                let evs = lock_seguro(&self.eventos);
                let items: Vec<String> = evs
                    .iter()
                    .map(|e| {
                        format!(
                            "{{\"seq\":{},\"marca_ms\":{},\"tipo\":{},\"pid\":{},\"direccion\":{},\"detalle\":{}}}",
                            e.seq,
                            e.marca_ms,
                            json_esc(&e.tipo),
                            e.pid,
                            json_esc(&e.direccion),
                            json_esc(&e.detalle)
                        )
                    })
                    .collect();
                Ok(format!("[{}]", items.join(",")))
            }
            "resumen" => {
                let procs = read_seguro(&self.procesos);
                let total_procs = procs.len();
                let activos = procs.values().filter(|p| p.estado().esta_activo()).count();
                let montajes = read_seguro(&self.montajes).len();
                let segmentos = read_seguro(&self.segmentos).len();
                let usada = *lock_seguro(&self.mem_usada_bytes);
                let rpcs_activos = lock_seguro(&self.rpcs).len();
                let ahora = Instant::now();
                let cb_abiertos = lock_seguro(&self.circuit_breakers)
                    .values()
                    .filter(|st| {
                        matches!(st, EstadoCircuitBreaker::Abierto { hasta } if ahora < *hasta)
                    })
                    .count();
                let ciclos_bloq = self.ciclos_rpc_bloqueados.load(Ordering::Relaxed);
                let deadlines_prop = self.deadlines_propagados.load(Ordering::Relaxed);
                Ok(format!(
                    "{{\"procesos_totales\":{},\"procesos_activos\":{},\"montajes\":{},\"segmentos_mem\":{},\"memoria_usada_bytes\":{},\"cuota_memoria_bytes\":{},\"rpcs_en_vuelo\":{},\"ciclos_rpc_bloqueados\":{},\"deadlines_propagados\":{},\"circuit_breakers_abiertos\":{}}}",
                    total_procs,
                    activos,
                    montajes,
                    segmentos,
                    usada,
                    self.config.cuota_memoria_total_bytes,
                    rpcs_activos,
                    ciclos_bloq,
                    deadlines_prop,
                    cb_abiertos
                ))
            }
            otro => Err(format!(
                "Recurso virtual desconocido 'lux://sistema/{}' (disponibles: procesos, montajes, memoria, eventos, resumen)",
                otro
            )),
        }
    }

    fn registrar_evento(&self, tipo: &str, pid: u64, direccion: &str, detalle: &str) {
        let mut evs = lock_seguro(&self.eventos);
        if evs.len() >= MAX_EVENTOS_KERNEL {
            evs.pop_front();
        }
        evs.push_back(EventoKernel {
            seq: self.siguiente_evento.fetch_add(1, Ordering::Relaxed),
            marca_ms: ahora_ms(),
            tipo: tipo.to_string(),
            pid,
            direccion: direccion.to_string(),
            detalle: detalle.to_string(),
        });
    }
}

struct GuardiaAristaRpc<'a> {
    grafo: &'a Mutex<HashMap<u64, HashMap<u64, usize>>>,
    origen_pid: u64,
    destino_pid: u64,
}

impl Drop for GuardiaAristaRpc<'_> {
    fn drop(&mut self) {
        let mut grafo = lock_seguro(self.grafo);
        if let Some(dests) = grafo.get_mut(&self.origen_pid) {
            if let Some(cnt) = dests.get_mut(&self.destino_pid) {
                if *cnt > 1 {
                    *cnt -= 1;
                } else {
                    dests.remove(&self.destino_pid);
                }
            }
            if dests.is_empty() {
                grafo.remove(&self.origen_pid);
            }
        }
    }
}

struct GuardiaSondaCb<'a> {
    nucleo: &'a NucleoLux,
    destino_pid: u64,
    es_sonda: bool,
    finalizado: bool,
}

impl GuardiaSondaCb<'_> {
    fn registrar_exito(&mut self) {
        self.finalizado = true;
        self.nucleo.registrar_exito_cb(self.destino_pid);
    }

    fn registrar_fallo_si_activo(&mut self, proc_dest: &RegistroProceso) {
        self.finalizado = true;
        if proc_dest.estado().esta_activo() {
            self.nucleo.registrar_fallo_cb(self.destino_pid);
        } else {
            self.nucleo.liberar_sonda_cb(self.destino_pid);
        }
    }
}

impl Drop for GuardiaSondaCb<'_> {
    fn drop(&mut self) {
        if !self.finalizado && self.es_sonda {
            self.nucleo.liberar_sonda_cb(self.destino_pid);
        }
    }
}

fn buscar_camino_rpc(
    grafo: &HashMap<u64, HashMap<u64, usize>>,
    inicio: u64,
    objetivo: u64,
) -> Option<Vec<u64>> {
    let mut visitados = HashSet::new();
    let mut padres: HashMap<u64, u64> = HashMap::new();
    let mut cola = VecDeque::new();
    visitados.insert(inicio);
    cola.push_back(inicio);

    while let Some(actual) = cola.pop_front() {
        if actual == objetivo {
            let mut camino = vec![objetivo];
            let mut cursor = objetivo;
            while let Some(&prev) = padres.get(&cursor) {
                camino.push(prev);
                cursor = prev;
            }
            camino.reverse();
            return Some(camino);
        }
        if let Some(vecinos) = grafo.get(&actual) {
            for (&sig, &cnt) in vecinos {
                if cnt > 0 && visitados.insert(sig) {
                    padres.insert(sig, actual);
                    cola.push_back(sig);
                }
            }
        }
    }
    None
}

fn parsear_prefijo_montaje(
    entrada: &str,
    permitir_pid: bool,
) -> Result<(Option<EspacioKernel>, String), String> {
    let limpia = entrada.trim().trim_end_matches('/');
    if limpia.is_empty() {
        return Err("La dirección del montaje no puede estar vacía".to_string());
    }
    if limpia.starts_with('@') {
        if !permitir_pid {
            return Err("No se puede montar un alias sobre un PID físico '@<pid>'".to_string());
        }
        let dir = DireccionKernel::parsear(limpia)?;
        return Ok((None, dir.canonica()));
    }
    if let Some(resto) = limpia.strip_prefix("lux://") {
        if !resto.contains('/') {
            let espacio = EspacioKernel::desde_str(resto).ok_or_else(|| {
                format!(
                    "Espacio de kernel desconocido '{}' en '{}' (válidos: sistema, proc, mem, servicio, red)",
                    resto, entrada
                )
            })?;
            return Ok((Some(espacio), format!("lux://{}", espacio.como_str())));
        }
    }
    let dir = DireccionKernel::parsear(limpia)?;
    let espacio = match &dir {
        DireccionKernel::Logica { espacio, .. } => Some(*espacio),
        DireccionKernel::Pid(_) => None,
    };
    Ok((espacio, dir.canonica()))
}

fn resolver_un_salto(tabla: &HashMap<String, String>, actual: &str) -> Option<String> {
    if let Some(exacto) = tabla.get(actual) {
        return Some(exacto.clone());
    }
    // Resolución por prefijo más largo (estilo Plan 9):
    // ej. montaje "lux://servicio" -> "lux://proc" traduce "lux://servicio/auth" -> "lux://proc/auth"
    let mut mejor_prefijo: Option<(&str, &str)> = None;
    for (alias, destino) in tabla {
        if actual.starts_with(alias.as_str())
            && actual.as_bytes().get(alias.len()) == Some(&b'/')
            && mejor_prefijo
                .map(|(p, _)| alias.len() > p.len())
                .unwrap_or(true)
        {
            mejor_prefijo = Some((alias.as_str(), destino.as_str()));
        }
    }
    let (prefijo, destino) = mejor_prefijo?;
    let sufijo = &actual[prefijo.len()..]; // incluye '/' inicial
    Some(format!("{}{}", destino, sufijo))
}

fn ahora_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn json_esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn test_v35_direcciones_canonicas_y_validacion_estricta() {
        assert_eq!(DireccionKernel::parsear("@42").unwrap().canonica(), "@42");
        assert_eq!(
            DireccionKernel::parsear("lux://proc/auth/worker_1/")
                .unwrap()
                .canonica(),
            "lux://proc/auth/worker_1"
        );
        assert!(DireccionKernel::parsear("@0").is_err());
        assert!(DireccionKernel::parsear("lux://proc/../secreto").is_err());
        assert!(DireccionKernel::parsear("lux://proc/a\0b").is_err());
        assert!(DireccionKernel::parsear("lux://desconocido/x").is_err());
        assert!(DireccionKernel::parsear("http://ejemplo.com").is_err());

        let patrones = vec!["lux://proc/*".to_string(), "lux://mem/audio".to_string()];
        assert!(direccion_autorizada("lux://proc/auth", &patrones, false));
        assert!(direccion_autorizada("lux://mem/audio", &patrones, false));
        assert!(!direccion_autorizada("lux://mem/otro", &patrones, false));
        assert!(direccion_autorizada("lux://sistema/procesos", &[], true));
    }

    #[test]
    fn test_v35_tabla_montajes_prefijos_hotswap_y_anticiclos() {
        let k = NucleoLux::por_defecto();
        let pid1 = k
            .registrar_proceso(
                None,
                "lux://proc/auth_v1",
                Capacidades::default(),
                1000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid2 = k
            .registrar_proceso(
                None,
                "lux://proc/auth_v2",
                Capacidades::default(),
                1000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        // Montaje directo y Hot-Swap sin tocar al cliente
        k.montar("lux://servicio/auth", "lux://proc/auth_v1")
            .unwrap();
        assert_eq!(k.resolver_pid("lux://servicio/auth").unwrap(), pid1);

        k.montar("lux://servicio/auth", "lux://proc/auth_v2")
            .unwrap();
        assert_eq!(k.resolver_pid("lux://servicio/auth").unwrap(), pid2);

        // Montaje por prefijo estilo Plan 9
        k.montar("lux://servicio/prod", "lux://proc").unwrap();
        assert_eq!(k.resolver_pid("lux://servicio/prod/auth_v2").unwrap(), pid2);

        // Protección contra ciclos y espacio lux://sistema/*
        k.montar("lux://servicio/a", "lux://servicio/b").unwrap();
        assert!(k.montar("lux://servicio/b", "lux://servicio/a").is_err());
        assert!(k
            .montar("lux://sistema/procesos", "lux://proc/auth_v1")
            .is_err());
    }

    #[test]
    fn test_v35_atenuacion_capacidades_y_pid_monotonico() {
        let k = NucleoLux::por_defecto();
        let caps_padre = Capacidades {
            consola: true,
            archivos: true,
            rutas_archivos: vec!["./datos".to_string()],
            ..Default::default()
        };

        let pid_padre = k
            .registrar_proceso(
                None,
                "lux://proc/padre",
                caps_padre,
                50_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_padre, EstadoProceso::Ejecutando)
            .unwrap();

        // Hijo con subconjunto válido (solo consola) -> permitido
        let caps_hijo_ok = Capacidades {
            consola: true,
            ..Default::default()
        };
        let pid_hijo = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/hijo_ok",
                caps_hijo_ok,
                10_000,
                PoliticaReinicio::SiFalla,
            )
            .unwrap();
        assert!(pid_hijo > pid_padre);

        // Hijo intentando escalar a 'red' -> rechazado por atenuación
        let caps_escalado = Capacidades {
            consola: true,
            red: true,
            ..Default::default()
        };
        let err = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/malicioso",
                caps_escalado,
                10_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap_err();
        assert!(
            err.contains("Atenuación de capacidades violada"),
            "err: {}",
            err
        );

        // PID monotónico: tras finalizar hijo_ok, el nuevo proceso en la misma ruta recibe un PID nuevo
        k.finalizar_proceso(pid_hijo, EstadoProceso::Terminado)
            .unwrap();
        let pid_reemplazo = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/hijo_ok",
                Capacidades::default(),
                10_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        assert!(pid_reemplazo > pid_hijo);
    }

    #[test]
    fn test_v35_ipc_backpressure_y_rpc_concurrente() {
        let cfg = ConfigKernel {
            capacidad_buzon: 2,
            ..Default::default()
        };
        let k = NucleoLux::nuevo(cfg);

        let pid_cli = k
            .registrar_proceso(
                None,
                "lux://proc/cliente",
                Capacidades::default(),
                10_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_srv = k
            .registrar_proceso(
                None,
                "lux://proc/eco",
                Capacidades::default(),
                10_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_cli, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_srv, EstadoProceso::Ejecutando)
            .unwrap();
        k.montar("lux://servicio/eco", "lux://proc/eco").unwrap();

        // 1. Backpressure en buzón acotado (capacidad 2)
        assert!(k
            .enviar(pid_cli, "lux://servicio/eco", "ping", "1")
            .unwrap());
        assert!(k
            .enviar(pid_cli, "lux://servicio/eco", "ping", "2")
            .unwrap());
        assert!(!k
            .enviar(pid_cli, "lux://servicio/eco", "ping", "3")
            .unwrap());
        assert_eq!(k.recibir(pid_srv, 0).unwrap().unwrap().carga, "1");
        assert_eq!(k.recibir(pid_srv, 0).unwrap().unwrap().carga, "2");

        // 2. RPC síncrono correlacionado entre hilos
        let k_srv = Arc::clone(&k);
        let hilo = thread::spawn(move || {
            let req = k_srv
                .recibir(pid_srv, 2000)
                .unwrap()
                .expect("debe recibir RPC");
            assert_eq!(req.asunto, "doblar");
            let cid = req.corr_id.expect("RPC requiere corr_id");
            k_srv.responder(cid, &format!("ok:{}", req.carga)).unwrap();
        });

        let resp = k
            .llamar(pid_cli, "lux://servicio/eco", "doblar", "hola_kernel", 2000)
            .expect("RPC debe responder");
        assert_eq!(resp, "ok:hola_kernel");
        hilo.join().unwrap();
    }

    #[test]
    fn test_v35_rpc_antideadlock_al_morir_destino() {
        let k = NucleoLux::por_defecto();
        let pid_cli = k
            .registrar_proceso(
                None,
                "lux://proc/cli",
                Capacidades::default(),
                10_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_srv = k
            .registrar_proceso(
                None,
                "lux://proc/fragil",
                Capacidades::default(),
                10_000,
                PoliticaReinicio::SiFalla,
            )
            .unwrap();
        k.actualizar_estado(pid_cli, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_srv, EstadoProceso::Ejecutando)
            .unwrap();

        let k_kill = Arc::clone(&k);
        let killer = thread::spawn(move || {
            // Esperar a que el RPC esté en buzón y simular fallo fatal del destino
            let _ = k_kill.recibir(pid_srv, 1000);
            k_kill
                .finalizar_proceso(pid_srv, EstadoProceso::Fallido("fuel agotado".to_string()))
                .unwrap();
        });

        let inicio = Instant::now();
        let err = k
            .llamar(pid_cli, "lux://proc/fragil", "trabajo", "x", 5000)
            .unwrap_err();
        assert!(err.contains("terminó antes de responder"), "err: {}", err);
        assert!(
            inicio.elapsed() < Duration::from_millis(1500),
            "no debe esperar al timeout completo"
        );
        killer.join().unwrap();
    }

    #[test]
    fn test_v35_memoria_compartida_permisos_cuota_y_reclamo() {
        let cfg = ConfigKernel {
            cuota_memoria_total_bytes: 128,
            ..Default::default()
        };
        let k = NucleoLux::nuevo(cfg);

        let pid_a = k
            .registrar_proceso(
                None,
                "lux://proc/a",
                Capacidades::default(),
                1000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_b = k
            .registrar_proceso(
                None,
                "lux://proc/b",
                Capacidades::default(),
                1000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        k.mem_crear(pid_a, "lux://mem/audio", 64).unwrap();
        // Exceder cuota global -> bloqueado
        assert!(k.mem_crear(pid_a, "lux://mem/grande", 100).is_err());

        // B sin permiso -> bloqueado
        assert!(k.mem_leer(pid_b, "lux://mem/audio", 0, 4).is_err());

        // A escribe y otorga solo lectura a B
        let ver = k
            .mem_escribir(pid_a, "lux://mem/audio", 0, b"LUX!")
            .unwrap();
        assert_eq!(ver, 2);
        k.mem_otorgar(pid_a, "lux://mem/audio", pid_b, PermisoMem::Lectura)
            .unwrap();

        let (datos, ver_leida) = k.mem_leer(pid_b, "lux://mem/audio", 0, 4).unwrap();
        assert_eq!(datos, b"LUX!");
        assert_eq!(ver_leida, 2);
        // B intenta escribir con permiso solo lectura -> bloqueado
        assert!(k
            .mem_escribir(pid_b, "lux://mem/audio", 0, b"XXXX")
            .is_err());

        // Al finalizar A, el kernel reclama automáticamente su segmento
        k.finalizar_proceso(pid_a, EstadoProceso::Terminado)
            .unwrap();
        assert!(k.mem_leer(pid_b, "lux://mem/audio", 0, 4).is_err());
        assert!(k
            .inspeccionar("lux://sistema/memoria")
            .unwrap()
            .contains("\"usada_bytes\":0"));
    }

    #[test]
    fn test_v35_supervisor_crash_loop_y_proc_virtual() {
        let cfg = ConfigKernel {
            max_reinicios_ventana: 2,
            ..Default::default()
        };
        let k = NucleoLux::nuevo(cfg);

        let pid_padre = k
            .registrar_proceso(
                None,
                "lux://proc/init",
                Capacidades::default(),
                10_000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_padre, EstadoProceso::Ejecutando)
            .unwrap();

        let pid_w = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/worker",
                Capacidades::default(),
                5_000,
                PoliticaReinicio::SiFalla,
            )
            .unwrap();
        k.actualizar_estado(pid_w, EstadoProceso::Ejecutando)
            .unwrap();

        // Política SiFalla: reinicia solo en fallos hasta el tope (2)
        assert!(!k.evaluar_reinicio(pid_w, false));
        assert!(k.evaluar_reinicio(pid_w, true));
        assert!(k.evaluar_reinicio(pid_w, true));
        assert!(
            !k.evaluar_reinicio(pid_w, true),
            "debe frenar crash-loop al superar el tope"
        );

        // Al morir worker, el padre recibe notificación automática en su buzón
        k.finalizar_proceso(pid_w, EstadoProceso::Fallido("panic".to_string()))
            .unwrap();
        let aviso = k
            .recibir(pid_padre, 0)
            .unwrap()
            .expect("padre debe recibir evento");
        assert_eq!(aviso.asunto, "proceso_finalizado");
        assert!(aviso.carga.contains("lux://proc/worker"));

        // Introspección /proc virtual en JSON
        let procs = k.inspeccionar("lux://sistema/procesos").unwrap();
        assert!(procs.contains("lux://proc/init") && procs.contains("\"reinicios\":2"));
        let resumen = k.inspeccionar("lux://sistema/resumen").unwrap();
        assert!(
            resumen.contains("\"procesos_totales\":2")
                && resumen.contains("\"procesos_activos\":1")
        );
        let eventos = k.inspeccionar("lux://sistema/eventos").unwrap();
        assert!(eventos.contains("proceso_finalizado"));
    }

    #[test]
    fn test_v37_mem_permisos_solo_escritura_y_revocacion() {
        let k = NucleoLux::por_defecto();
        let padre = k
            .registrar_proceso(
                None,
                "lux://proc/vnc_srv",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let app = k
            .registrar_proceso(
                Some(padre),
                "lux://proc/app_gfx",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        k.mem_crear(padre, "lux://mem/fb_acl", 64).unwrap();
        k.mem_otorgar_modo(padre, "lux://mem/fb_acl", app, "w")
            .unwrap();

        // La app solo-escritura puede escribir y presentar, pero NO leer ni esperar ni pedir delta
        k.mem_escribir(app, "lux://mem/fb_acl", 0, b"PIX!").unwrap();
        assert_eq!(k.mem_presentar(app, "lux://mem/fb_acl").unwrap(), 1);
        assert!(k.mem_leer(app, "lux://mem/fb_acl", 0, 4).is_err());
        assert!(k.mem_esperar(app, "lux://mem/fb_acl", 0, 10).is_err());
        assert!(k.mem_delta(app, "lux://mem/fb_acl", 0).is_err());

        // El padre sí lee el fotograma presentado
        let pkg = k.mem_delta(padre, "lux://mem/fb_acl", 0).unwrap();
        let mut copia = Vec::new();
        assert_eq!(aplicar_delta_memoria(&mut copia, &pkg).unwrap(), 1);
        assert_eq!(&copia[0..4], b"PIX!");

        // Revocar permiso bloquea escrituras futuras
        k.mem_otorgar_modo(padre, "lux://mem/fb_acl", app, "ninguno")
            .unwrap();
        assert!(k.mem_escribir(app, "lux://mem/fb_acl", 0, b"NOPE").is_err());
    }

    #[test]
    fn test_v37_mem_doble_buffer_sin_tearing_y_deltas_compactos() {
        let k = NucleoLux::por_defecto();
        let padre = k
            .registrar_proceso(
                None,
                "lux://proc/srv",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let app = k
            .registrar_proceso(
                Some(padre),
                "lux://proc/app",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        // Framebuffer 80x24x4 = 7,680 bytes
        let tam = 80 * 24 * 4;
        k.mem_crear(padre, "lux://mem/vnc_fb", tam).unwrap();
        k.mem_otorgar_modo(padre, "lux://mem/vnc_fb", app, "w")
            .unwrap();

        // Antes de presentar, no hay fotograma listo
        assert!(k
            .mem_delta(padre, "lux://mem/vnc_fb", 0)
            .unwrap()
            .is_empty());

        // Fotograma 1: escribir cabecera y presentar
        k.mem_escribir(app, "lux://mem/vnc_fb", 0, b"A\x07\x00\x01").unwrap();
        assert_eq!(k.mem_presentar(app, "lux://mem/vnc_fb").unwrap(), 1);

        let pkg1 = k.mem_delta(padre, "lux://mem/vnc_fb", 0).unwrap();
        assert_eq!(pkg1[4], TIPO_DELTA_COMPLETO);
        let mut pantalla_cliente = Vec::new();
        assert_eq!(
            aplicar_delta_memoria(&mut pantalla_cliente, &pkg1).unwrap(),
            1
        );
        assert_eq!(pantalla_cliente.len(), tam);
        assert_eq!(&pantalla_cliente[0..4], b"A\x07\x00\x01");

        // Modificación parcial en back buffer SIN presentar no debe filtrarse al front buffer
        k.mem_escribir(app, "lux://mem/vnc_fb", 400, b"Z\x0f\x04\x00")
            .unwrap();
        assert!(k
            .mem_delta(padre, "lux://mem/vnc_fb", 1)
            .unwrap()
            .is_empty());

        // Presentar fotograma 2 -> debe emitir delta compacto (~33 bytes en vez de 7,680)
        assert_eq!(k.mem_presentar(app, "lux://mem/vnc_fb").unwrap(), 2);
        let pkg2 = k.mem_delta(padre, "lux://mem/vnc_fb", 1).unwrap();
        assert_eq!(pkg2[4], TIPO_DELTA_BLOQUES);
        assert!(
            pkg2.len() < 64,
            "Delta esperado < 64 bytes, obtuvo {}",
            pkg2.len()
        );
        assert_eq!(
            aplicar_delta_memoria(&mut pantalla_cliente, &pkg2).unwrap(),
            2
        );
        assert_eq!(&pantalla_cliente[400..404], b"Z\x0f\x04\x00");

        // Cliente atrasado (pidiendo desde v0 cuando estamos en v2) recibe fotograma completo
        let pkg_sync = k.mem_delta(padre, "lux://mem/vnc_fb", 0).unwrap();
        assert_eq!(pkg_sync[4], TIPO_DELTA_COMPLETO);
        let mut nuevo_cliente = Vec::new();
        assert_eq!(
            aplicar_delta_memoria(&mut nuevo_cliente, &pkg_sync).unwrap(),
            2
        );
        assert_eq!(nuevo_cliente, pantalla_cliente);
    }

    #[test]
    fn test_v37_mem_esperar_condvar_despierta_sin_espera_activa() {
        let k = NucleoLux::por_defecto();
        let pid = k
            .registrar_proceso(
                None,
                "lux://proc/lector",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.mem_crear(pid, "lux://mem/sync", 16).unwrap();

        let k_bg = Arc::clone(&k);
        let h = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(25));
            k_bg.mem_escribir(pid, "lux://mem/sync", 0, b"LISTO")
                .unwrap();
            k_bg.mem_presentar(pid, "lux://mem/sync").unwrap()
        });

        let ver = k.mem_esperar(pid, "lux://mem/sync", 0, 1000).unwrap();
        assert_eq!(ver, 1);
        assert_eq!(h.join().unwrap(), 1);
    }

    #[test]
    fn test_v46_mem_integridad_sha256_ultimo_escritor_y_corrupcion() {
        let k = NucleoLux::por_defecto();
        let padre = k
            .registrar_proceso(
                None,
                "lux://proc/padre",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let escritor = k
            .registrar_proceso(
                Some(padre),
                "lux://proc/escritor",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let lector = k
            .registrar_proceso(
                Some(padre),
                "lux://proc/lector",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        k.mem_crear(padre, "lux://mem/seg_int", 16).unwrap();
        k.mem_otorgar_modo(padre, "lux://mem/seg_int", escritor, "rw")
            .unwrap();
        k.mem_otorgar_modo(padre, "lux://mem/seg_int", lector, "r")
            .unwrap();

        let digest_cero = crate::cripto::sha256_hex(&[0u8; 16]);
        let proc_ini = k.inspeccionar("lux://sistema/memoria").unwrap();
        assert!(
            proc_ini.contains(&format!("\"ultimo_escritor_pid\":{}", padre)),
            "{}",
            proc_ini
        );
        assert!(proc_ini.contains("\"version\":1"), "{}", proc_ini);
        assert!(
            proc_ini.contains(&format!("\"digest_sha256\":\"{}\"", digest_cero)),
            "{}",
            proc_ini
        );
        assert!(proc_ini.contains("\"integridad_ok\":true"), "{}", proc_ini);

        // Lector sin permiso de escritura debe ser rechazado y no alterar digest ni metadatos
        assert!(k
            .mem_escribir(lector, "lux://mem/seg_int", 0, b"MAL")
            .is_err());
        let proc_tras_rechazo = k.inspeccionar("lux://sistema/memoria").unwrap();
        assert_eq!(proc_ini, proc_tras_rechazo);

        // Escritura autorizada actualiza digest SHA-256, version y ultimo_escritor_pid atómicamente
        let ver = k
            .mem_escribir(escritor, "lux://mem/seg_int", 0, b"LUX46!")
            .unwrap();
        assert_eq!(ver, 2);
        let mut esperado = [0u8; 16];
        esperado[..6].copy_from_slice(b"LUX46!");
        let digest_esperado = crate::cripto::sha256_hex(&esperado);
        assert_ne!(digest_esperado, digest_cero);

        let proc_despues = k.inspeccionar("lux://sistema/memoria").unwrap();
        assert!(
            proc_despues.contains(&format!("\"ultimo_escritor_pid\":{}", escritor)),
            "{}",
            proc_despues
        );
        assert!(proc_despues.contains("\"version\":2"), "{}", proc_despues);
        assert!(
            proc_despues.contains(&format!("\"digest_sha256\":\"{}\"", digest_esperado)),
            "{}",
            proc_despues
        );
        assert!(
            proc_despues.contains("\"integridad_ok\":true"),
            "{}",
            proc_despues
        );

        // Presentar también registra el digest del front buffer
        assert_eq!(k.mem_presentar(escritor, "lux://mem/seg_int").unwrap(), 1);
        let proc_pres = k.inspeccionar("lux://sistema/memoria").unwrap();
        assert!(
            proc_pres.contains(&format!("\"frente_digest_sha256\":\"{}\"", digest_esperado)),
            "{}",
            proc_pres
        );

        // Simular corrupción silenciosa en memoria -> detección inmediata al leer, presentar e inspeccionar
        {
            let mut segs = k.segmentos.write().unwrap();
            let seg = segs.get_mut("lux://mem/seg_int").unwrap();
            seg.datos[10] ^= 0xff;
        }
        assert!(k.mem_leer(lector, "lux://mem/seg_int", 0, 6).is_err());
        assert!(k.mem_presentar(escritor, "lux://mem/seg_int").is_err());
        let proc_corrupto = k.inspeccionar("lux://sistema/memoria").unwrap();
        assert!(
            proc_corrupto.contains("\"integridad_ok\":false"),
            "{}",
            proc_corrupto
        );
    }

    #[test]
    fn test_v46_rpc_ciclo_directo_y_transitivo_rapido() {
        let k = NucleoLux::por_defecto();
        let pid_a = k
            .registrar_proceso(
                None,
                "lux://proc/a",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_b = k
            .registrar_proceso(
                Some(pid_a),
                "lux://proc/b",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_c = k
            .registrar_proceso(
                Some(pid_a),
                "lux://proc/c",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_a, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_b, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_c, EstadoProceso::Ejecutando)
            .unwrap();

        // 1. Auto-llamada síncrona A -> A debe rechazarse al instante (<200 ms) aunque timeout sea 5000 ms
        let t0 = Instant::now();
        let err_auto = k
            .llamar_detallado(pid_a, "lux://proc/a", "auto", "", 5000)
            .expect_err("auto-llamada debe rechazarse");
        assert_eq!(err_auto.motivo, MotivoFalloRpc::CicloDetectado);
        assert!(
            t0.elapsed() < Duration::from_millis(200),
            "tardó {:?}",
            t0.elapsed()
        );

        // 2. Ciclo transitivo A -> B -> C -> A debe rechazarse al instante (<200 ms)
        let kc = Arc::clone(&k);
        let hc = std::thread::spawn(move || {
            let msg = kc
                .recibir(pid_c, 2000)
                .unwrap()
                .expect("C debe recibir de B");
            let t_ciclo = Instant::now();
            let err_c = kc
                .llamar_detallado(pid_c, "lux://proc/a", "volver_a", "", 5000)
                .expect_err("ciclo C -> A debe detectarse");
            assert_eq!(err_c.motivo, MotivoFalloRpc::CicloDetectado);
            assert!(
                t_ciclo.elapsed() < Duration::from_millis(200),
                "detección de ciclo C->A tardó {:?}",
                t_ciclo.elapsed()
            );
            assert!(
                err_c.mensaje.contains("Ciclo RPC detectado"),
                "{}",
                err_c.mensaje
            );
            kc.responder_como(pid_c, msg.corr_id.unwrap(), "ciclo_bloqueado_en_c")
                .unwrap();
        });

        let kb = Arc::clone(&k);
        let hb = std::thread::spawn(move || {
            let msg = kb
                .recibir(pid_b, 2000)
                .unwrap()
                .expect("B debe recibir de A");
            let resp_c = kb.llamar(pid_b, "lux://proc/c", "ir_c", "", 5000).unwrap();
            kb.responder_como(pid_b, msg.corr_id.unwrap(), &format!("b:{}", resp_c))
                .unwrap();
        });

        let t_cadena = Instant::now();
        let resp_a = k.llamar(pid_a, "lux://proc/b", "ir_b", "", 5000).unwrap();
        assert_eq!(resp_a, "b:ciclo_bloqueado_en_c");
        assert!(
            t_cadena.elapsed() < Duration::from_millis(500),
            "cadena con ciclo tardó {:?}",
            t_cadena.elapsed()
        );
        hb.join().unwrap();
        hc.join().unwrap();

        assert!(
            k.grafo_rpc.lock().unwrap().is_empty(),
            "aristas deben quedar limpias"
        );
        let resumen = k.inspeccionar("lux://sistema/resumen").unwrap();
        assert!(
            resumen.contains("\"ciclos_rpc_bloqueados\":2"),
            "{}",
            resumen
        );
    }

    #[test]
    fn test_v46_rpc_deadline_jerarquico_propagado() {
        let k = NucleoLux::por_defecto();
        let pid_a = k
            .registrar_proceso(
                None,
                "lux://proc/a",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_b = k
            .registrar_proceso(
                Some(pid_a),
                "lux://proc/b",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_c = k
            .registrar_proceso(
                Some(pid_a),
                "lux://proc/c",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_a, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_b, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_c, EstadoProceso::Ejecutando)
            .unwrap();

        // A llama con 220ms; B llama a C lento con 5000ms -> B->C expira acotado a ~220ms
        let kb = Arc::clone(&k);
        let hb = std::thread::spawn(move || {
            let msg = kb
                .recibir(pid_b, 2000)
                .unwrap()
                .expect("B debe recibir de A");
            let t_bc = Instant::now();
            let err_bc = kb
                .llamar_detallado(pid_b, "lux://proc/c", "lento", "", 5000)
                .expect_err("B->C debe expirar al deadline de A");
            assert_eq!(err_bc.motivo, MotivoFalloRpc::DeadlineExpirado);
            assert!(
                t_bc.elapsed() < Duration::from_millis(700),
                "B->C no respetó deadline padre: {:?}",
                t_bc.elapsed()
            );
            let _ = kb.responder_como(pid_b, msg.corr_id.unwrap(), "b_to_c");
        });

        let t_a = Instant::now();
        match k.llamar(pid_a, "lux://proc/b", "inicio", "", 220) {
            Ok(resp) => assert_eq!(resp, "b_to_c"),
            Err(err_a) => assert!(err_a.contains("Timeout RPC"), "{}", err_a),
        }
        assert!(
            t_a.elapsed() < Duration::from_millis(700),
            "A tardó {:?}",
            t_a.elapsed()
        );
        hb.join().unwrap();

        // Drenar mensaje antiguo en buzón de C antes de probar deadline ya vencido
        let _ = k.recibir(pid_c, 0);

        // Si deadline_padre ya expiró antes de llamar a C, falla inmediato sin encolar en C
        let kb2 = Arc::clone(&k);
        let hb2 = std::thread::spawn(move || {
            let msg = kb2
                .recibir(pid_b, 2000)
                .unwrap()
                .expect("B debe recibir 2da petición");
            std::thread::sleep(Duration::from_millis(120));
            let t_imm = Instant::now();
            let err_imm = kb2
                .llamar_detallado(pid_b, "lux://proc/c", "no_encolar", "", 5000)
                .expect_err("deadline ya expirado debe fallar inmediato");
            assert_eq!(err_imm.motivo, MotivoFalloRpc::DeadlineExpirado);
            assert!(t_imm.elapsed() < Duration::from_millis(50));
            let _ = kb2.responder_como(pid_b, msg.corr_id.unwrap(), "fin");
        });
        let _ = k.llamar(pid_a, "lux://proc/b", "corto", "", 80);
        hb2.join().unwrap();

        assert!(
            k.recibir(pid_c, 0).unwrap().is_none(),
            "C no debió recibir mensaje cuando deadline_padre ya expiró"
        );
        let resumen = k.inspeccionar("lux://sistema/resumen").unwrap();
        assert!(
            resumen.contains("\"deadlines_propagados\":2"),
            "{}",
            resumen
        );
    }

    #[test]
    fn test_v46_rpc_circuit_breaker_umbral_minimo_enfriamiento_y_reinicio() {
        let cfg = ConfigKernel {
            // Aunque se configure < 3, el núcleo impone piso de 3 para no romper reinicio único
            circuit_breaker_umbral_fallos: 1,
            circuit_breaker_enfriamiento_ms: 140,
            ..Default::default()
        };
        let k = NucleoLux::nuevo(cfg);
        let pid_a = k
            .registrar_proceso(
                None,
                "lux://proc/a",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_b = k
            .registrar_proceso(
                Some(pid_a),
                "lux://proc/b",
                Capacidades::default(),
                0,
                PoliticaReinicio::SiFalla,
            )
            .unwrap();
        k.actualizar_estado(pid_a, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_b, EstadoProceso::Ejecutando)
            .unwrap();

        // 2 timeouts aún NO abren el circuito (piso efectivo >= 3)
        for _ in 0..2 {
            let e = k
                .llamar_detallado(pid_a, "lux://proc/b", "t", "", 20)
                .unwrap_err();
            assert_eq!(e.motivo, MotivoFalloRpc::Otro);
        }
        assert!(k
            .inspeccionar("lux://sistema/resumen")
            .unwrap()
            .contains("\"circuit_breakers_abiertos\":0"));

        // 3er timeout abre el circuito
        let e3 = k
            .llamar_detallado(pid_a, "lux://proc/b", "t", "", 20)
            .unwrap_err();
        assert_eq!(e3.motivo, MotivoFalloRpc::Otro);
        assert!(k
            .inspeccionar("lux://sistema/resumen")
            .unwrap()
            .contains("\"circuit_breakers_abiertos\":1"));

        // Con circuito abierto, la 4ta llamada falla inmediato (< 50ms) aunque timeout sea 5000ms
        let t_rej = Instant::now();
        let e_abierto = k
            .llamar_detallado(pid_a, "lux://proc/b", "bloqueada", "", 5000)
            .expect_err("circuito abierto debe rechazar inmediato");
        assert_eq!(e_abierto.motivo, MotivoFalloRpc::CircuitoAbierto);
        assert!(t_rej.elapsed() < Duration::from_millis(50));

        // Esperar enfriamiento y responder correctamente en la sonda SemiAbierto -> Cerrado
        std::thread::sleep(Duration::from_millis(165));
        let kb = Arc::clone(&k);
        let h = std::thread::spawn(move || loop {
            let m = kb.recibir(pid_b, 500).unwrap().expect("B recibe mensajes");
            if m.asunto == "sonda_ok" {
                kb.responder_como(pid_b, m.corr_id.unwrap(), "recuperado")
                    .unwrap();
                break;
            }
        });
        let resp = k
            .llamar(pid_a, "lux://proc/b", "sonda_ok", "", 1000)
            .expect("sonda tras enfriamiento debe cerrar el circuito");
        assert_eq!(resp, "recuperado");
        h.join().unwrap();
        assert!(k
            .inspeccionar("lux://sistema/resumen")
            .unwrap()
            .contains("\"circuit_breakers_abiertos\":0"));

        // Reinicio limpio del supervisor limpia circuito abierto en ese destino
        for _ in 0..3 {
            let _ = k.llamar_detallado(pid_a, "lux://proc/b", "fallar", "", 15);
        }
        assert!(k
            .inspeccionar("lux://sistema/resumen")
            .unwrap()
            .contains("\"circuit_breakers_abiertos\":1"));
        k.registrar_reinicio(pid_b, "reinicio_limpio");
        assert!(k
            .inspeccionar("lux://sistema/resumen")
            .unwrap()
            .contains("\"circuit_breakers_abiertos\":0"));
    }

    #[test]
    fn test_v472_anti_fork_bomb_concurrente() {
        use std::sync::Barrier;
        use std::thread;

        let config = ConfigKernel {
            max_procesos: 4,
            ..ConfigKernel::default()
        };
        let kernel = NucleoLux::nuevo(config);
        let hilos = 16;
        let barrera = Arc::new(Barrier::new(hilos));

        let handles: Vec<_> = (0..hilos)
            .map(|i| {
                let k = Arc::clone(&kernel);
                let b = Arc::clone(&barrera);
                thread::spawn(move || {
                    b.wait();
                    k.registrar_proceso(
                        None,
                        &format!("lux://proc/bomb_{}", i),
                        Capacidades::default(),
                        100_000,
                        PoliticaReinicio::desde_str("nunca").unwrap(),
                    )
                })
            })
            .collect();

        let mut exitosos = 0usize;
        let mut rechazados = 0usize;
        for h in handles {
            match h.join().expect("el hilo no debe entrar en pánico") {
                Ok(_) => exitosos += 1,
                Err(e) => {
                    assert!(
                        e.contains("Límite de procesos activos alcanzado"),
                        "error inesperado: {}",
                        e
                    );
                    rechazados += 1;
                }
            }
        }

        assert_eq!(
            exitosos, 4,
            "no debe superar max_procesos bajo concurrencia"
        );
        assert_eq!(rechazados, hilos - 4);
    }

    #[test]
    fn test_v473_poda_historial_procesos_conserva_activos() {
        let k = NucleoLux::por_defecto();

        // Dos procesos activos con PIDs más antiguos deben conservarse siempre tras la poda.
        let pid_activo_1 = k
            .registrar_proceso(
                None,
                "lux://proc/activo_1",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_activo_2 = k
            .registrar_proceso(
                None,
                "lux://proc/activo_2",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_activo_1, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_activo_2, EstadoProceso::Ejecutando)
            .unwrap();

        let total_terminados = MAX_HISTORIAL_PROCESOS + 10;
        let mut pids_terminados = Vec::with_capacity(total_terminados);
        for i in 0..total_terminados {
            let pid = k
                .registrar_proceso(
                    None,
                    &format!("lux://proc/hist_{}", i),
                    Capacidades::default(),
                    0,
                    PoliticaReinicio::Nunca,
                )
                .unwrap();
            k.actualizar_estado(pid, EstadoProceso::Ejecutando).unwrap();
            k.finalizar_proceso(pid, EstadoProceso::Terminado).unwrap();
            pids_terminados.push(pid);
        }

        let procs = read_seguro(&k.procesos);
        assert_eq!(procs.len(), MAX_HISTORIAL_PROCESOS);
        assert!(procs.contains_key(&pid_activo_1));
        assert!(procs.contains_key(&pid_activo_2));
        drop(procs);

        // Con 2 activos + (MAX_HISTORIAL_PROCESOS - 2) terminados recientes, los 12 más antiguos se podaron.
        let podados_esperados = total_terminados - (MAX_HISTORIAL_PROCESOS - 2);
        for &pid in &pids_terminados[..podados_esperados] {
            assert!(
                k.obtener_proceso(pid).is_none(),
                "el PID terminado antiguo @{} debió podarse",
                pid
            );
        }
        for &pid in &pids_terminados[podados_esperados..] {
            assert!(
                k.obtener_proceso(pid).is_some(),
                "el PID terminado reciente @{} debía conservarse",
                pid
            );
        }

        let resumen = k.inspeccionar("lux://sistema/resumen").unwrap();
        assert!(resumen.contains(&format!("\"procesos_totales\":{}", MAX_HISTORIAL_PROCESOS)));
        assert!(resumen.contains("\"procesos_activos\":2"));

        // Si hay más de MAX_HISTORIAL_PROCESOS activos configurados, ninguno activo se poda.
        let k_grande = NucleoLux::nuevo(ConfigKernel {
            max_procesos: MAX_HISTORIAL_PROCESOS + 32,
            ..ConfigKernel::default()
        });
        let mut pids_activos = Vec::new();
        for i in 0..(MAX_HISTORIAL_PROCESOS + 10) {
            let pid = k_grande
                .registrar_proceso(
                    None,
                    &format!("lux://proc/vivo_{}", i),
                    Capacidades::default(),
                    0,
                    PoliticaReinicio::Nunca,
                )
                .unwrap();
            k_grande
                .actualizar_estado(pid, EstadoProceso::Ejecutando)
                .unwrap();
            pids_activos.push(pid);
        }
        let pid_cerrado = pids_activos.remove(0);
        k_grande
            .finalizar_proceso(pid_cerrado, EstadoProceso::Terminado)
            .unwrap();
        assert!(k_grande.obtener_proceso(pid_cerrado).is_none());
        assert_eq!(
            read_seguro(&k_grande.procesos).len(),
            MAX_HISTORIAL_PROCESOS + 9
        );
    }

    #[test]
    fn test_v473_tope_montajes_permite_hot_swap() {
        let k = NucleoLux::por_defecto();

        for i in 0..MAX_MONTAJES {
            k.montar(
                &format!("lux://servicio/srv_{}", i),
                &format!("lux://proc/worker_{}", i),
            )
            .unwrap();
        }

        // Un alias nuevo por encima del límite debe fallar.
        let err = k
            .montar("lux://servicio/extra", "lux://proc/worker_extra")
            .unwrap_err();
        assert!(
            err.contains("Límite máximo de montajes alcanzado"),
            "error inesperado: {}",
            err
        );

        // Sobrescribir un alias existente (hot-swap) debe seguir funcionando al tope.
        k.montar("lux://servicio/srv_0", "lux://proc/worker_v2")
            .unwrap();
        assert_eq!(
            k.resolver_direccion("lux://servicio/srv_0")
                .unwrap()
                .canonica(),
            "lux://proc/worker_v2"
        );

        // Al desmontar uno, vuelve a haber espacio para un nuevo montaje.
        assert!(k.desmontar("lux://servicio/srv_1").unwrap());
        k.montar("lux://servicio/extra", "lux://proc/worker_extra")
            .unwrap();
    }

    #[test]
    fn test_v473_recuperacion_poison_error_locks() {
        let k = NucleoLux::por_defecto();

        let k_rw = Arc::clone(&k);
        let h1 = thread::spawn(move || {
            let _guard = k_rw.montajes.write().unwrap();
            panic!("envenenamiento simulado de RwLock");
        });
        assert!(h1.join().is_err());
        assert!(k.montajes.is_poisoned());

        let k_mx = Arc::clone(&k);
        let h2 = thread::spawn(move || {
            let _guard = k_mx.eventos.lock().unwrap();
            panic!("envenenamiento simulado de Mutex");
        });
        assert!(h2.join().is_err());
        assert!(k.eventos.is_poisoned());

        // Las operaciones del núcleo deben recuperarse sin propagar pánico.
        k.montar("lux://servicio/resiliente", "lux://proc/worker")
            .unwrap();
        assert_eq!(
            k.resolver_direccion("lux://servicio/resiliente")
                .unwrap()
                .canonica(),
            "lux://proc/worker"
        );
        let pid = k
            .registrar_proceso(
                None,
                "lux://proc/worker",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.finalizar_proceso(pid, EstadoProceso::Terminado).unwrap();
        let eventos = k.inspeccionar("lux://sistema/eventos").unwrap();
        assert!(eventos.contains("proceso_finalizado"));
    }

    #[test]
    fn test_v480_handles_ipc_abrir_enviar_llamar_cerrar_y_reutilizar() {
        let k = NucleoLux::por_defecto();
        let pid_a = k
            .registrar_proceso(
                None,
                "lux://proc/cli",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_b = k
            .registrar_proceso(
                Some(pid_a),
                "lux://proc/srv",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_a, EstadoProceso::Ejecutando)
            .unwrap();
        k.actualizar_estado(pid_b, EstadoProceso::Ejecutando)
            .unwrap();
        k.montar("lux://servicio/fast", "lux://proc/srv").unwrap();

        let h1 = k.abrir_handle(pid_a, "lux://servicio/fast").unwrap();
        let h2 = k.abrir_handle(pid_a, &format!("@{}", pid_b)).unwrap();
        assert_eq!(h1, 1);
        assert_eq!(h2, 2);

        // Envío asíncrono O(1) por handle
        assert!(k.enviar_por_handle(pid_a, h1, 7, "msg_async").unwrap());
        let msg = k
            .recibir(pid_b, 200)
            .unwrap()
            .expect("srv recibe msg_async");
        assert_eq!(msg.asunto, "op:7");
        assert_eq!(msg.carga, "msg_async");

        // RPC síncrono O(1) por handle
        let kb = Arc::clone(&k);
        let hilo = thread::spawn(move || {
            let req = kb.recibir(pid_b, 500).unwrap().expect("srv recibe rpc");
            kb.responder_como(
                pid_b,
                req.corr_id.unwrap(),
                &format!("{}:{}", req.asunto, req.carga),
            )
            .unwrap();
        });
        let resp = k.llamar_por_handle(pid_a, h2, 42, "rpc_fast", 500).unwrap();
        assert_eq!(resp, "op:42:rpc_fast");
        hilo.join().unwrap();

        // Protección anti-ciclos preservada en llamar_por_handle
        let h_self = k.abrir_handle(pid_a, "lux://proc/cli").unwrap();
        assert_eq!(h_self, 3);
        let err_ciclo = k
            .llamar_por_handle_detallado(pid_a, h_self, 1, "auto", 200)
            .unwrap_err();
        assert_eq!(err_ciclo.motivo, MotivoFalloRpc::CicloDetectado);

        // Cerrar h1 libera slot 1 y el siguiente abrir_handle lo reutiliza
        assert!(k.cerrar_handle(pid_a, h1).unwrap());
        assert!(!k.cerrar_handle(pid_a, h1).unwrap());
        assert!(k.enviar_por_handle(pid_a, h1, 1, "cerrado").is_err());
        assert!(k.llamar_por_handle(pid_a, h1, 1, "cerrado", 100).is_err());

        let h_reuso = k.abrir_handle(pid_a, "lux://proc/srv").unwrap();
        assert_eq!(h_reuso, 1);
    }

    #[test]
    fn test_v480_handles_ipc_invalidos_tope_y_limpieza() {
        let k = NucleoLux::por_defecto();
        let pid_a = k
            .registrar_proceso(
                None,
                "lux://proc/origen",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let _pid_b = k
            .registrar_proceso(
                None,
                "lux://proc/destino",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        // Handles inválidos (0 o fuera de rango)
        assert!(k.enviar_por_handle(pid_a, 0, 1, "x").is_err());
        assert!(k.llamar_por_handle(pid_a, 0, 1, "x", 50).is_err());
        assert!(k.enviar_por_handle(pid_a, 999, 1, "x").is_err());
        assert!(k.llamar_por_handle(pid_a, 999, 1, "x", 50).is_err());
        assert!(!k.cerrar_handle(pid_a, 0).unwrap());
        assert!(!k.cerrar_handle(pid_a, 999).unwrap());

        // Direcciones inválidas o que no apuntan a un proceso
        assert!(k.abrir_handle(pid_a, "invalida").is_err());
        assert!(k.abrir_handle(pid_a, "lux://mem/buf").is_err());
        assert!(k.abrir_handle(pid_a, "lux://proc/inexistente").is_err());

        // Tope MAX_HANDLES_POR_PROCESO
        for i in 1..=MAX_HANDLES_POR_PROCESO {
            let h = k.abrir_handle(pid_a, "lux://proc/destino").unwrap();
            assert_eq!(h as usize, i);
        }
        let err_tope = k.abrir_handle(pid_a, "lux://proc/destino").unwrap_err();
        assert!(
            err_tope.contains("Límite de handles IPC por proceso alcanzado"),
            "error inesperado: {}",
            err_tope
        );

        // Finalizar limpia todos los handles en MetaProceso
        let proc_a = k.obtener_proceso(pid_a).unwrap();
        k.finalizar_proceso(pid_a, EstadoProceso::Terminado)
            .unwrap();
        assert!(lock_seguro(&proc_a.meta).handles.is_empty());
    }

    #[test]
    fn test_v500_hotswap_transferencia_cola_ipc_segmentos_y_handles() {
        let k = NucleoLux::por_defecto();
        let mut caps_padre = Capacidades::default();
        caps_padre.agregar_kernel(None);

        let pid_padre = k
            .registrar_proceso(
                None,
                "lux://proc/init",
                caps_padre.clone(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_v1 = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/worker",
                caps_padre.clone(),
                5000,
                PoliticaReinicio::SiFalla,
            )
            .unwrap();
        let pid_cli = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/cliente",
                caps_padre.clone(),
                5000,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        let h_cli = k.abrir_handle(pid_cli, "lux://proc/worker").unwrap();

        // v1 crea segmento propio + otorga lectura al cliente; padre comparte otro segmento con v1
        k.mem_crear(pid_v1, "lux://mem/estado", 32).unwrap();
        k.mem_escribir(pid_v1, "lux://mem/estado", 0, b"SALDO=9001")
            .unwrap();
        k.mem_otorgar(pid_v1, "lux://mem/estado", pid_cli, PermisoMem::Lectura)
            .unwrap();

        k.mem_crear(pid_padre, "lux://mem/config", 16).unwrap();
        k.mem_otorgar_modo(pid_padre, "lux://mem/config", pid_v1, "rw")
            .unwrap();

        // Encolar mensaje antes del relevo
        assert!(k
            .enviar(pid_cli, "lux://proc/worker", "cmd", "antes")
            .unwrap());

        let prep = k
            .preparar_hotswap(
                Some(pid_padre),
                "lux://proc/worker",
                caps_padre.clone(),
                5000,
                None,
            )
            .unwrap();
        let pid_v2 = prep.pid_nuevo;
        assert_ne!(pid_v1, pid_v2);

        // El buzón del PID viejo queda pausado y no entrega nuevos mensajes
        let proc_v1 = k.obtener_proceso(pid_v1).unwrap();
        assert!(proc_v1.buzon.esta_pausado());
        assert!(k.recibir(pid_v1, 0).unwrap().is_none());

        // Mensajes enviados por handle pre-abierto y por ruta durante el relevo quedan en cola
        assert!(k
            .enviar_por_handle(pid_cli, h_cli, 10, "durante_h")
            .unwrap());
        assert!(k
            .enviar(pid_cli, "lux://proc/worker", "cmd", "durante_ruta")
            .unwrap());

        let k_rpc = Arc::clone(&k);
        let rpc_thread = std::thread::spawn(move || {
            k_rpc.llamar_por_handle(pid_cli, h_cli, 77, "rpc_en_vuelo", 2000)
        });

        // Esperar determinísticamente a que la llamada RPC entre al buzón de v1 antes de confirmar
        let inicio_esp = Instant::now();
        while proc_v1.buzon.metricas().0 < 2 && inicio_esp.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(1));
        }

        let res = k.confirmar_hotswap(&prep).unwrap();
        assert_eq!(res.pid_viejo, pid_v1);
        assert_eq!(res.pid_nuevo, pid_v2);
        assert_eq!(res.segmentos_preservados, 1);
        assert_eq!(res.mensajes_transferidos, 2); // "antes" + "durante_h" (más rpc si cayó en v1 o v2)

        assert_eq!(k.resolver_pid("lux://proc/worker").unwrap(), pid_v2);
        assert_eq!(proc_v1.estado(), EstadoProceso::Detenido);
        assert!(k.recibir(pid_v1, 0).unwrap().is_none());

        // Segmentos preservados intactos con propietario pid_v2 tras finalizar pid_v1
        let (datos, _) = k.mem_leer(pid_v2, "lux://mem/estado", 0, 10).unwrap();
        assert_eq!(&datos, b"SALDO=9001");
        let (datos_cli, _) = k.mem_leer(pid_cli, "lux://mem/estado", 0, 10).unwrap();
        assert_eq!(&datos_cli, b"SALDO=9001");
        assert!(k.mem_leer(pid_v1, "lux://mem/estado", 0, 10).is_err());
        assert!(k
            .mem_escribir(pid_v2, "lux://mem/config", 0, b"CFG2")
            .is_ok());

        // Recibir en v2 toda la cola sin pérdida y responder al RPC en vuelo
        let mut recibidos = Vec::new();
        while let Some(m) = k.recibir(pid_v2, 200).unwrap() {
            if let Some(cid) = m.corr_id {
                k.responder_como(pid_v2, cid, "rpc_ok_v2").unwrap();
            }
            recibidos.push((m.asunto, m.carga));
            if recibidos.len() >= 4 {
                break;
            }
        }
        assert_eq!(rpc_thread.join().unwrap().unwrap(), "rpc_ok_v2");
        assert!(recibidos.contains(&("cmd".to_string(), "antes".to_string())));
        assert!(recibidos.contains(&("op:10".to_string(), "durante_h".to_string())));
        assert!(recibidos.contains(&("cmd".to_string(), "durante_ruta".to_string())));
        assert!(recibidos.contains(&("op:77".to_string(), "rpc_en_vuelo".to_string())));

        // El handle numérico pre-abierto apunta ahora en O(1) a pid_v2
        assert!(k
            .enviar_por_handle(pid_cli, h_cli, 99, "post_swap")
            .unwrap());
        let post = k.recibir(pid_v2, 100).unwrap().unwrap();
        assert_eq!(post.asunto, "op:99");
        assert_eq!(post.carga, "post_swap");

        let evs = k.inspeccionar("lux://sistema/eventos").unwrap();
        assert!(evs.contains("\"tipo\":\"hotswap\""), "eventos: {}", evs);
        assert!(evs.contains("mensajes_transferidos=2"), "eventos: {}", evs);
        assert!(evs.contains("segmentos_preservados=1"), "eventos: {}", evs);
    }

    #[test]
    fn test_v500_hotswap_transferir_segmentos_directo_y_rollback() {
        let k = NucleoLux::por_defecto();
        let pid_padre = k
            .registrar_proceso(
                None,
                "lux://proc/sup",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_a = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/seg",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_b = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/seg_b",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();

        k.mem_crear(pid_a, "lux://mem/directo", 16).unwrap();
        k.mem_escribir(pid_a, "lux://mem/directo", 0, b"CRITICO")
            .unwrap();
        assert_eq!(k.transferir_segmentos(pid_a, pid_b), 1);
        k.finalizar_proceso(pid_a, EstadoProceso::Terminado)
            .unwrap();
        let (buf, _) = k.mem_leer(pid_b, "lux://mem/directo", 0, 7).unwrap();
        assert_eq!(&buf, b"CRITICO");

        // Probar rollback ante fallo de arranque del candidato
        assert!(k
            .enviar(pid_padre, "lux://proc/seg_b", "msg", "previo")
            .unwrap());
        let prep = k
            .preparar_hotswap(
                Some(pid_padre),
                "lux://proc/seg_b",
                Capacidades::default(),
                0,
                None,
            )
            .unwrap();
        let pid_fallido = prep.pid_nuevo;
        assert!(k
            .enviar(pid_padre, "lux://proc/seg_b", "msg", "durante")
            .unwrap());

        k.revertir_hotswap(&prep, "fallo_arranque_simulado")
            .unwrap();

        assert_eq!(k.resolver_pid("lux://proc/seg_b").unwrap(), pid_b);
        let (buf_rev, _) = k.mem_leer(pid_b, "lux://mem/directo", 0, 7).unwrap();
        assert_eq!(&buf_rev, b"CRITICO");
        assert!(k.mem_leer(pid_fallido, "lux://mem/directo", 0, 7).is_err());

        let m1 = k.recibir(pid_b, 50).unwrap().unwrap();
        let m2 = k.recibir(pid_b, 50).unwrap().unwrap();
        assert_eq!(m1.carga, "previo");
        assert_eq!(m2.carga, "durante");

        let proc_fail = k.obtener_proceso(pid_fallido).unwrap();
        assert!(
            matches!(proc_fail.estado(), EstadoProceso::Fallido(ref e) if e.contains("fallo_arranque_simulado"))
        );

        let evs = k.inspeccionar("lux://sistema/eventos").unwrap();
        assert!(evs.contains("hotswap_revertido"), "eventos: {}", evs);
    }

    #[test]
    fn test_v500_audit_hotswap_seguido_concurrencia_y_terminado() {
        let k = NucleoLux::por_defecto();
        let pid_padre = k
            .registrar_proceso(
                None,
                "lux://proc/sup",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_v1 = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/srv",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_v1, EstadoProceso::Ejecutando).unwrap();
        k.mem_crear(pid_v1, "lux://mem/estado", 16).unwrap();
        k.mem_escribir(pid_v1, "lux://mem/estado", 0, b"V1")
            .unwrap();

        // Swap concurrente duplicado mientras el primero sigue en curso debe rechazarse
        let prep1 = k
            .preparar_hotswap(
                Some(pid_padre),
                "lux://proc/srv",
                Capacidades::default(),
                0,
                None,
            )
            .unwrap();
        let err_conc = k
            .preparar_hotswap(
                Some(pid_padre),
                "lux://proc/srv",
                Capacidades::default(),
                0,
                None,
            )
            .unwrap_err();
        assert!(
            err_conc.contains("hot-swap en curso") || err_conc.contains("ya está"),
            "err: {}",
            err_conc
        );

        let pid_v2 = prep1.pid_nuevo;
        k.actualizar_estado(pid_v2, EstadoProceso::Ejecutando).unwrap();
        k.confirmar_hotswap(&prep1).unwrap();

        // Confirmar dos veces el mismo prep1 debe fallar cleanly sin tocar v2
        let err_doble_conf = k.confirmar_hotswap(&prep1).unwrap_err();
        assert!(err_doble_conf.contains("no está activo"), "{}", err_doble_conf);

        // Segundo hot-swap consecutivo v2 -> v3 en el mismo servicio
        let (leido_v2, _) = k.mem_leer(pid_v2, "lux://mem/estado", 0, 2).unwrap();
        assert_eq!(&leido_v2, b"V1");
        k.mem_escribir(pid_v2, "lux://mem/estado", 0, b"V2")
            .unwrap();

        let prep2 = k
            .preparar_hotswap(
                Some(pid_padre),
                "lux://proc/srv",
                Capacidades::default(),
                0,
                None,
            )
            .unwrap();
        let pid_v3 = prep2.pid_nuevo;
        k.actualizar_estado(pid_v3, EstadoProceso::Ejecutando).unwrap();
        k.confirmar_hotswap(&prep2).unwrap();

        assert_eq!(k.resolver_pid("lux://proc/srv").unwrap(), pid_v3);
        let (leido_v3, _) = k.mem_leer(pid_v3, "lux://mem/estado", 0, 2).unwrap();
        assert_eq!(&leido_v3, b"V2");

        // Hot-swap sobre proceso ya terminado debe fallar limpiamente
        k.finalizar_proceso(pid_v3, EstadoProceso::Terminado)
            .unwrap();
        let err_dead = k
            .preparar_hotswap(
                Some(pid_padre),
                &format!("@{}", pid_v3),
                Capacidades::default(),
                0,
                None,
            )
            .unwrap_err();
        assert!(err_dead.contains("no está activo"), "{}", err_dead);
    }

    #[test]
    fn test_v500_audit_hotswap_despierta_mem_esperar_en_pid_viejo() {
        let k = std::sync::Arc::new(NucleoLux::por_defecto());
        let pid_padre = k
            .registrar_proceso(
                None,
                "lux://proc/sup_mem",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        let pid_v1 = k
            .registrar_proceso(
                Some(pid_padre),
                "lux://proc/worker_mem",
                Capacidades::default(),
                0,
                PoliticaReinicio::Nunca,
            )
            .unwrap();
        k.actualizar_estado(pid_v1, EstadoProceso::Ejecutando).unwrap();
        k.mem_crear(pid_v1, "lux://mem/latido", 16).unwrap();

        let (tx_listo, rx_listo) = std::sync::mpsc::channel();
        let k_hilo = std::sync::Arc::clone(&k);
        let hilo_v1 = std::thread::spawn(move || {
            let t0 = Instant::now();
            tx_listo.send(()).unwrap();
            let v = k_hilo
                .mem_esperar(pid_v1, "lux://mem/latido", 0, 15_000)
                .unwrap();
            (v, t0.elapsed())
        });
        rx_listo.recv().unwrap();
        std::thread::sleep(Duration::from_millis(25));

        let prep = k
            .preparar_hotswap(
                Some(pid_padre),
                "lux://proc/worker_mem",
                Capacidades::default(),
                0,
                None,
            )
            .unwrap();
        k.actualizar_estado(prep.pid_nuevo, EstadoProceso::Ejecutando).unwrap();
        k.confirmar_hotswap(&prep).unwrap();

        let (_ver, duracion) = hilo_v1.join().unwrap();
        assert!(
            duracion < Duration::from_secs(2),
            "pid_viejo bloqueado en mem_esperar debe despertar inmediatamente tras confirmar hotswap (tardó {:?})",
            duracion
        );
    }
}
