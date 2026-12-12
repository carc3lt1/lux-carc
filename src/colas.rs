use crate::ast::Capacidades;
use crate::ejecutor::{
    construir_linker, crear_estado_worker, CachesHttp, ColasMapa, EnrutadoresRed, KvCompartido,
    LimitesEjecucion, PoolsWorkers, TareasCronMapa,
};
use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG, ADDR_HEAP_BASE, ADDR_HEAP_PTR};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wasmi::{Config, Engine, Memory, Module, Store, TypedFunc};

const MAX_COMBUSTIBLE_COLA: u64 = 5_000_000;
const MAX_COMBUSTIBLE_CRON: u64 = 2_000_000;
const MAX_WORKERS_COLA: usize = 32;
const MAX_DLQ_RETENIDOS: usize = 1024;

#[derive(Clone, Debug)]
struct MensajeEncolado {
    id: u64,
    carga: String,
    intento: u32,
    disponible_en: Instant,
}

#[derive(Clone, Debug)]
struct MensajeDlq {
    id: u64,
    carga: String,
    intentos: u32,
    error: String,
}

struct EstadoCola {
    max_mensajes: usize,
    max_reintentos: u32,
    siguiente_id: u64,
    listos: VecDeque<MensajeEncolado>,
    dlq: VecDeque<MensajeDlq>,
    procesados: u64,
    reintentos: u64,
    rechazados: u64,
    workers: usize,
    cerrada: bool,
}

pub struct ColaInterna {
    estado: Mutex<EstadoCola>,
    cv: Condvar,
}

impl ColaInterna {
    pub fn nueva(max_mensajes: usize, max_reintentos: u32) -> Self {
        Self {
            estado: Mutex::new(EstadoCola {
                max_mensajes: max_mensajes.max(1),
                max_reintentos,
                siguiente_id: 1,
                listos: VecDeque::new(),
                dlq: VecDeque::new(),
                procesados: 0,
                reintentos: 0,
                rechazados: 0,
                workers: 0,
                cerrada: false,
            }),
            cv: Condvar::new(),
        }
    }

    pub fn enviar(&self, carga: String) -> bool {
        let Ok(mut st) = self.estado.lock() else {
            return false;
        };
        if st.cerrada || st.listos.len() >= st.max_mensajes {
            st.rechazados = st.rechazados.saturating_add(1);
            return false;
        }
        let id = st.siguiente_id;
        st.siguiente_id = st.siguiente_id.saturating_add(1);
        st.listos.push_back(MensajeEncolado {
            id,
            carga,
            intento: 1,
            disponible_en: Instant::now(),
        });
        self.cv.notify_one();
        true
    }

    fn tomar_o_esperar(&self, detener: &AtomicBool) -> Option<MensajeEncolado> {
        let mut guard = self.estado.lock().ok()?;
        loop {
            if detener.load(Ordering::Relaxed) || guard.cerrada {
                return None;
            }
            let ahora = Instant::now();
            if let Some(idx) = guard.listos.iter().position(|m| m.disponible_en <= ahora) {
                return guard.listos.remove(idx);
            }
            let espera = guard
                .listos
                .iter()
                .map(|m| m.disponible_en.saturating_duration_since(ahora))
                .min()
                .unwrap_or_else(|| Duration::from_millis(25))
                .clamp(Duration::from_millis(2), Duration::from_millis(25));
            let res = self.cv.wait_timeout(guard, espera);
            guard = match res {
                Ok((g, _)) => g,
                Err(_) => return None,
            };
        }
    }

    fn registrar_exito(&self) {
        if let Ok(mut st) = self.estado.lock() {
            st.procesados = st.procesados.saturating_add(1);
        }
    }

    fn registrar_fallo(&self, msg: MensajeEncolado, motivo: String) {
        let Ok(mut st) = self.estado.lock() else {
            return;
        };
        if msg.intento <= st.max_reintentos {
            st.reintentos = st.reintentos.saturating_add(1);
            let exp = msg.intento.saturating_sub(1).min(8);
            let backoff_ms = 50u64.saturating_mul(1u64 << exp).min(2000);
            st.listos.push_back(MensajeEncolado {
                id: msg.id,
                carga: msg.carga,
                intento: msg.intento + 1,
                disponible_en: Instant::now() + Duration::from_millis(backoff_ms),
            });
            self.cv.notify_all();
        } else {
            if st.dlq.len() >= MAX_DLQ_RETENIDOS {
                st.dlq.pop_front();
            }
            st.dlq.push_back(MensajeDlq {
                id: msg.id,
                carga: msg.carga,
                intentos: msg.intento,
                error: motivo,
            });
        }
    }

    pub fn dlq_json(&self, limite: usize) -> String {
        let Ok(st) = self.estado.lock() else {
            return "[]".to_string();
        };
        let lim = limite.min(st.dlq.len());
        let items: Vec<String> = st
            .dlq
            .iter()
            .rev()
            .take(lim)
            .map(|m| {
                format!(
                    "{{\"id\":{},\"carga\":{},\"intentos\":{},\"error\":{}}}",
                    m.id,
                    escapar_json(&m.carga),
                    m.intentos,
                    escapar_json(&m.error)
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    pub fn estadisticas(&self) -> Vec<(String, String)> {
        let Ok(st) = self.estado.lock() else {
            return Vec::new();
        };
        vec![
            ("pendientes".to_string(), st.listos.len().to_string()),
            ("procesados".to_string(), st.procesados.to_string()),
            ("reintentos".to_string(), st.reintentos.to_string()),
            ("dlq".to_string(), st.dlq.len().to_string()),
            ("rechazados".to_string(), st.rechazados.to_string()),
            ("workers".to_string(), st.workers.to_string()),
        ]
    }

    pub fn metricas_crudas(&self) -> Option<(usize, u64, u64, usize, u64, usize)> {
        let st = self.estado.lock().ok()?;
        Some((
            st.listos.len(),
            st.procesados,
            st.reintentos,
            st.dlq.len(),
            st.rechazados,
            st.workers,
        ))
    }

    pub fn cerrar(&self) {
        if let Ok(mut st) = self.estado.lock() {
            st.cerrada = true;
        }
        self.cv.notify_all();
    }
}

fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub struct ManejadorSegundoPlano {
    detener: Arc<AtomicBool>,
    hilos: Vec<thread::JoinHandle<()>>,
    colas: Option<ColasMapa>,
}

impl ManejadorSegundoPlano {
    pub fn detener_todo(&mut self) {
        self.detener.store(true, Ordering::SeqCst);
        if let Some(ref cols) = self.colas {
            if let Ok(mapa) = cols.lock() {
                for c in mapa.values() {
                    c.cerrar();
                }
            }
        }
        while let Some(h) = self.hilos.pop() {
            let _ = h.join();
        }
    }
}

impl Drop for ManejadorSegundoPlano {
    fn drop(&mut self) {
        self.detener_todo();
    }
}

fn reiniciar_arena(store: &mut Store<crate::ejecutor::EstadoHost>, memory: &Memory, heap_base: u32) {
    let data = memory.data_mut(store);
    let escribir_i32 = |buf: &mut [u8], addr: i32, val: i32| {
        let off = addr as usize;
        if off + 4 <= buf.len() {
            buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
        }
    };
    escribir_i32(data, ADDR_ERR_FLAG, 0);
    escribir_i32(data, ADDR_ERR_MSG, ADDR_EMPTY_STR);
    escribir_i32(data, ADDR_HEAP_BASE, heap_base as i32);
    escribir_i32(data, ADDR_HEAP_PTR, heap_base as i32);
}

fn escribir_texto(
    store: &mut Store<crate::ejecutor::EstadoHost>,
    memory: &Memory,
    func_alloc: &TypedFunc<i32, i32>,
    s: &str,
) -> Result<i32, String> {
    let bytes = s.as_bytes();
    let total = (4 + bytes.len()) as i32;
    let ptr = func_alloc
        .call(&mut *store, total)
        .map_err(|e| format!("error alloc en segundo plano: {}", e))?;
    let data = memory.data_mut(store);
    let p = ptr as usize;
    if p + 4 + bytes.len() > data.len() {
        return Err("memoria insuficiente en segundo plano".to_string());
    }
    data[p..p + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    data[p + 4..p + 4 + bytes.len()].copy_from_slice(bytes);
    Ok(ptr)
}

fn hubo_error_lux(store: &Store<crate::ejecutor::EstadoHost>, memory: &Memory) -> Option<String> {
    let data = memory.data(store);
    let off = ADDR_ERR_FLAG as usize;
    if off + 4 > data.len() {
        return Some("lectura inválida de flag de error".to_string());
    }
    let flag = i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
    if flag == 0 {
        return None;
    }
    let msg_off = ADDR_ERR_MSG as usize;
    if msg_off + 4 <= data.len() {
        let mptr = i32::from_le_bytes([
            data[msg_off],
            data[msg_off + 1],
            data[msg_off + 2],
            data[msg_off + 3],
        ]) as usize;
        if mptr + 4 <= data.len() {
            let mlen =
                u32::from_le_bytes([data[mptr], data[mptr + 1], data[mptr + 2], data[mptr + 3]])
                    as usize;
            if mptr + 4 + mlen <= data.len() {
                let txt = String::from_utf8_lossy(&data[mptr + 4..mptr + 4 + mlen]).into_owned();
                if !txt.is_empty() {
                    return Some(txt);
                }
            }
        }
    }
    Some("error no capturado en handler de cola".to_string())
}

#[allow(clippy::too_many_arguments)]
pub fn arrancar_consumidores_cola(
    cola: Arc<ColaInterna>,
    colas_mapa: ColasMapa,
    nombre_cola: String,
    nombre_fn: String,
    num_workers: i64,
    wasm_bytes: Vec<u8>,
    memoria_estatica: Vec<u8>,
    caps: Capacidades,
    args: Vec<String>,
    estado_persistente: Arc<Mutex<HashMap<String, String>>>,
    kv: KvCompartido,
    caches_http: CachesHttp,
    pools_workers: PoolsWorkers,
    enrutadores: EnrutadoresRed,
    tareas_cron: TareasCronMapa,
    limites: LimitesEjecucion,
    entorno_proyecto: Arc<std::collections::BTreeMap<String, String>>,
) -> Result<ManejadorSegundoPlano, String> {
    let n_workers = if num_workers <= 0 {
        2
    } else {
        (num_workers as usize).clamp(1, MAX_WORKERS_COLA)
    };

    let mut cfg = Config::default();
    cfg.consume_fuel(true);
    let engine = Engine::new(&cfg);
    let module = Module::new(&engine, &wasm_bytes)
        .map_err(|e| format!("Error compilando módulo para cola '{}': {}", nombre_cola, e))?;
    crate::ejecutor::validar_imports_modulo_wasm(&module, &caps)?;

    {
        let mut st = cola
            .estado
            .lock()
            .map_err(|_| "error bloqueando estado de cola".to_string())?;
        st.workers = n_workers;
    }

    let heap_base = if memoria_estatica.len() >= 256 {
        memoria_estatica.len() as u32
    } else {
        16384
    };
    let combustible = if limites.max_combustible > 0 {
        limites.max_combustible.min(MAX_COMBUSTIBLE_COLA)
    } else {
        MAX_COMBUSTIBLE_COLA
    };

    let detener = Arc::new(AtomicBool::new(false));
    let (tx_init, rx_init) = std::sync::mpsc::channel::<Result<(), String>>();
    let mut hilos = Vec::with_capacity(n_workers);

    for _ in 0..n_workers {
        let engine_w = engine.clone();
        let module_w = module.clone();
        let cola_w = Arc::clone(&cola);
        let colas_w = Arc::clone(&colas_mapa);
        let detener_w = Arc::clone(&detener);
        let nombre_cola_w = nombre_cola.clone();
        let nombre_fn_w = nombre_fn.clone();
        let mem_est_w = memoria_estatica.clone();
        let caps_w = caps.clone();
        let args_w = args.clone();
        let wasm_w = wasm_bytes.clone();
        let est_w = Arc::clone(&estado_persistente);
        let kv_w = Arc::clone(&kv);
        let cache_w = Arc::clone(&caches_http);
        let pools_w = Arc::clone(&pools_workers);
        let enr_w = Arc::clone(&enrutadores);
        let crons_w = Arc::clone(&tareas_cron);
        let entorno_w = Arc::clone(&entorno_proyecto);
        let tx_init_w = tx_init.clone();

        let h = thread::spawn(move || {
            let estado = crear_estado_worker(
                &caps_w,
                args_w,
                wasm_w,
                est_w,
                kv_w,
                cache_w,
                colas_w,
                crons_w,
                pools_w,
                enr_w,
                None,
                limites,
                entorno_w,
            );
            let mut store = Store::new(&engine_w, estado);
            store.limiter(|s| &mut s.limites);
            if let Err(e) = store.set_fuel(combustible) {
                let _ = tx_init_w.send(Err(format!("Error combustible cola: {}", e)));
                return;
            }
            let linker = match construir_linker(&engine_w, &caps_w) {
                Ok(l) => l,
                Err(e) => {
                    let _ = tx_init_w.send(Err(e));
                    return;
                }
            };
            let instance = match linker.instantiate_and_start(&mut store, &module_w) {
                Ok(i) => i,
                Err(e) => {
                    let _ = tx_init_w.send(Err(format!("Error instanciando cola WASM: {}", e)));
                    return;
                }
            };
            let Some(memory) = instance.get_memory(&store, "memory") else {
                let _ = tx_init_w.send(Err("Módulo de cola sin 'memory'".to_string()));
                return;
            };
            if !mem_est_w.is_empty() {
                let actual = memory.data(&store).len();
                if mem_est_w.len() > actual {
                    let faltan = mem_est_w.len() - actual;
                    let paginas = faltan.div_ceil(65536);
                    if let Err(e) = memory.grow(&mut store, paginas as u64) {
                        let _ = tx_init_w.send(Err(format!("Error memoria cola: {}", e)));
                        return;
                    }
                }
                memory.data_mut(&mut store)[..mem_est_w.len()].copy_from_slice(&mem_est_w);
            }

            let func_alloc = match instance.get_typed_func::<i32, i32>(&store, "__lux_alloc") {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx_init_w.send(Err(format!("Falta __lux_alloc: {}", e)));
                    return;
                }
            };
            let func_map_new = match instance.get_typed_func::<i32, i32>(&store, "__lux_map_new") {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx_init_w.send(Err(format!("Falta __lux_map_new: {}", e)));
                    return;
                }
            };
            let func_map_set =
                match instance.get_typed_func::<(i32, i32, i64), ()>(&store, "__lux_map_set") {
                    Ok(f) => f,
                    Err(e) => {
                        let _ = tx_init_w.send(Err(format!("Falta __lux_map_set: {}", e)));
                        return;
                    }
                };
            let func_handler = match instance.get_typed_func::<i32, ()>(&store, &nombre_fn_w) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx_init_w.send(Err(format!(
                        "La función '{}' no existe o no tiene firma '(mapa<texto>) -> vacio': {}",
                        nombre_fn_w, e
                    )));
                    return;
                }
            };

            let _ = tx_init_w.send(Ok(()));
            drop(tx_init_w);

            while let Some(msg) = cola_w.tomar_o_esperar(&detener_w) {
                reiniciar_arena(&mut store, &memory, heap_base);
                let _ = store.set_fuel(combustible);

                let id_str = msg.id.to_string();
                let int_str = msg.intento.to_string();
                let pares = [
                    ("id", id_str.as_str()),
                    ("cola", nombre_cola_w.as_str()),
                    ("carga", msg.carga.as_str()),
                    ("intento", int_str.as_str()),
                ];

                let fallo_opt = match func_map_new.call(&mut store, 8) {
                    Ok(hdr) => {
                        let mut err_mapa = None;
                        for (k, v) in pares {
                            let kp = match escribir_texto(&mut store, &memory, &func_alloc, k) {
                                Ok(p) => p,
                                Err(e) => {
                                    err_mapa = Some(e);
                                    break;
                                }
                            };
                            let vp = match escribir_texto(&mut store, &memory, &func_alloc, v) {
                                Ok(p) => p,
                                Err(e) => {
                                    err_mapa = Some(e);
                                    break;
                                }
                            };
                            if let Err(e) =
                                func_map_set.call(&mut store, (hdr, kp, (vp as u32) as i64))
                            {
                                err_mapa = Some(format!("error poblando mapa mensaje: {}", e));
                                break;
                            }
                        }
                        if let Some(em) = err_mapa {
                            Some(em)
                        } else {
                            match func_handler.call(&mut store, hdr) {
                                Ok(()) => hubo_error_lux(&store, &memory),
                                Err(e) => Some(format!("trap en worker de cola: {}", e)),
                            }
                        }
                    }
                    Err(e) => Some(format!("error creando mapa mensaje: {}", e)),
                };

                match fallo_opt {
                    None => cola_w.registrar_exito(),
                    Some(motivo) => cola_w.registrar_fallo(msg, motivo),
                }
            }
        });
        hilos.push(h);
    }
    drop(tx_init);

    for _ in 0..n_workers {
        match rx_init.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                detener.store(true, Ordering::SeqCst);
                cola.cerrar();
                for h in hilos {
                    let _ = h.join();
                }
                return Err(e);
            }
            Err(_) => break,
        }
    }

    Ok(ManejadorSegundoPlano {
        detener,
        hilos,
        colas: Some(colas_mapa),
    })
}

pub struct ControlCron {
    pub detener: Arc<AtomicBool>,
    pub ejecuciones: Arc<AtomicU64>,
    pub errores: Arc<AtomicU64>,
    hilo: Option<thread::JoinHandle<()>>,
}

impl ControlCron {
    pub fn detener_y_esperar(&mut self) {
        self.detener.store(true, Ordering::SeqCst);
        if let Some(h) = self.hilo.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ControlCron {
    fn drop(&mut self) {
        self.detener_y_esperar();
    }
}

#[allow(clippy::too_many_arguments)]
pub fn arrancar_tarea_cron(
    _nombre: String,
    intervalo_ms: i64,
    nombre_fn: String,
    wasm_bytes: Vec<u8>,
    memoria_estatica: Vec<u8>,
    caps: Capacidades,
    args: Vec<String>,
    estado_persistente: Arc<Mutex<HashMap<String, String>>>,
    kv: KvCompartido,
    caches_http: CachesHttp,
    colas_mapa: ColasMapa,
    pools_workers: PoolsWorkers,
    enrutadores: EnrutadoresRed,
    tareas_cron: TareasCronMapa,
    limites: LimitesEjecucion,
    entorno_proyecto: Arc<std::collections::BTreeMap<String, String>>,
) -> Result<Arc<Mutex<ControlCron>>, String> {
    let periodo = Duration::from_millis(intervalo_ms.max(10) as u64);

    let mut cfg = Config::default();
    cfg.consume_fuel(true);
    let engine = Engine::new(&cfg);
    let module = Module::new(&engine, &wasm_bytes)
        .map_err(|e| format!("Error compilando módulo para tarea cron: {}", e))?;
    crate::ejecutor::validar_imports_modulo_wasm(&module, &caps)?;

    let heap_base = if memoria_estatica.len() >= 256 {
        memoria_estatica.len() as u32
    } else {
        16384
    };
    let combustible = if limites.max_combustible > 0 {
        limites.max_combustible.min(MAX_COMBUSTIBLE_CRON)
    } else {
        MAX_COMBUSTIBLE_CRON
    };

    let detener = Arc::new(AtomicBool::new(false));
    let ejecuciones = Arc::new(AtomicU64::new(0));
    let errores = Arc::new(AtomicU64::new(0));
    let detener_h = Arc::clone(&detener);
    let ejec_h = Arc::clone(&ejecuciones);
    let err_h = Arc::clone(&errores);

    let (tx_init, rx_init) = std::sync::mpsc::channel::<Result<(), String>>();

    let hilo = thread::spawn(move || {
        let estado = crear_estado_worker(
            &caps,
            args,
            wasm_bytes,
            estado_persistente,
            kv,
            caches_http,
            colas_mapa,
            tareas_cron,
            pools_workers,
            enrutadores,
            None,
            limites,
            entorno_proyecto,
        );
        let mut store = Store::new(&engine, estado);
        store.limiter(|s| &mut s.limites);
        if let Err(e) = store.set_fuel(combustible) {
            let _ = tx_init.send(Err(format!("Error combustible cron: {}", e)));
            return;
        }
        let linker = match construir_linker(&engine, &caps) {
            Ok(l) => l,
            Err(e) => {
                let _ = tx_init.send(Err(e));
                return;
            }
        };
        let instance = match linker.instantiate_and_start(&mut store, &module) {
            Ok(i) => i,
            Err(e) => {
                let _ = tx_init.send(Err(format!("Error instanciando cron WASM: {}", e)));
                return;
            }
        };
        let Some(memory) = instance.get_memory(&store, "memory") else {
            let _ = tx_init.send(Err("Módulo cron sin 'memory'".to_string()));
            return;
        };
        if !memoria_estatica.is_empty() {
            let actual = memory.data(&store).len();
            if memoria_estatica.len() > actual {
                let faltan = memoria_estatica.len() - actual;
                let paginas = faltan.div_ceil(65536);
                if let Err(e) = memory.grow(&mut store, paginas as u64) {
                    let _ = tx_init.send(Err(format!("Error memoria cron: {}", e)));
                    return;
                }
            }
            memory.data_mut(&mut store)[..memoria_estatica.len()].copy_from_slice(&memoria_estatica);
        }

        let func_cron = match instance.get_typed_func::<(), ()>(&store, &nombre_fn) {
            Ok(f) => f,
            Err(e) => {
                let _ = tx_init.send(Err(format!(
                    "La función cron '{}' no existe o no tiene firma '() -> vacio': {}",
                    nombre_fn, e
                )));
                return;
            }
        };

        let _ = tx_init.send(Ok(()));
        drop(tx_init);

        let mut proximo = Instant::now() + periodo;
        while !detener_h.load(Ordering::Relaxed) {
            let ahora = Instant::now();
            if ahora < proximo {
                let rest = proximo
                    .saturating_duration_since(ahora)
                    .min(Duration::from_millis(15));
                thread::sleep(rest);
                continue;
            }
            proximo = Instant::now() + periodo;
            if detener_h.load(Ordering::Relaxed) {
                break;
            }

            reiniciar_arena(&mut store, &memory, heap_base);
            let _ = store.set_fuel(combustible);
            match func_cron.call(&mut store, ()) {
                Ok(()) if hubo_error_lux(&store, &memory).is_none() => {
                    ejec_h.fetch_add(1, Ordering::Relaxed);
                }
                _ => {
                    err_h.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });

    match rx_init.recv() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            detener.store(true, Ordering::SeqCst);
            let _ = hilo.join();
            return Err(e);
        }
        Err(_) => {}
    }

    Ok(Arc::new(Mutex::new(ControlCron {
        detener,
        ejecuciones,
        errores,
        hilo: Some(hilo),
    })))
}
