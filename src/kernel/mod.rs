mod direccion;
mod memoria;

pub use direccion::{DireccionKernel, EspacioKernel, direccion_autorizada};
use direccion::{parsear_prefijo_montaje, resolver_un_salto};
pub use memoria::{PermisoMem, aplicar_delta_memoria};
use memoria::{SegmentoMemoria, SenalSegmento};

use crate::ast::Capacidades;
use std::collections::{HashMap, HashSet, VecDeque};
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
mod tests;
