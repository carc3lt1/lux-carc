mod direccion;
mod ipc;
mod memoria;
mod procesos;

pub use direccion::{DireccionKernel, EspacioKernel, direccion_autorizada};
use direccion::{parsear_prefijo_montaje, resolver_un_salto};
pub use memoria::{PermisoMem, aplicar_delta_memoria};
use memoria::{SegmentoMemoria, SenalSegmento};
pub use ipc::{ErrorRpc, MotivoFalloRpc};
use ipc::{BuzonIpc, EstadoCircuitBreaker, EstadoRpc};

use crate::ast::Capacidades;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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
