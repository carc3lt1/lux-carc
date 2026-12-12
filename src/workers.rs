use crate::ast::Capacidades;
use crate::ejecutor::{
    construir_linker, crear_estado_worker, CachesHttp, ColasMapa, EnrutadoresRed, KvCompartido,
    LimitesEjecucion, PoolsWorkers, TareasCronMapa,
};
use crate::firewall::FiltroFirewall;
use crate::red::{preparar_peticion_http_entrante, ServidorHttpExtraido};
use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG, ADDR_HEAP_BASE, ADDR_HEAP_PTR};
use std::io::{ErrorKind, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;
use wasmi::{Config, Engine, Memory, Module, Store, TypedFunc};

/// Presupuesto de instrucciones WASM por petición dentro de un worker (protección anti-DoS).
const MAX_COMBUSTIBLE_PETICION: u64 = 5_000_000;
const MAX_WORKERS: usize = 64;

pub struct ControlPoolWorkers {
    pub detener: AtomicBool,
    pub activo: AtomicBool,
    pub num_workers: usize,
    pub procesadas: AtomicU64,
    pub en_vuelo: AtomicU64,
    pub errores: AtomicU64,
    pub cola_rechazadas: AtomicU64,
    pub firewall: Mutex<Option<Arc<Mutex<FiltroFirewall>>>>,
}

impl ControlPoolWorkers {
    pub fn nuevo(num_workers: usize, firewall: Option<Arc<Mutex<FiltroFirewall>>>) -> Self {
        Self {
            detener: AtomicBool::new(false),
            activo: AtomicBool::new(true),
            num_workers,
            procesadas: AtomicU64::new(0),
            en_vuelo: AtomicU64::new(0),
            errores: AtomicU64::new(0),
            cola_rechazadas: AtomicU64::new(0),
            firewall: Mutex::new(firewall),
        }
    }

    pub fn estadisticas(&self) -> Vec<(String, String)> {
        vec![
            (
                "activo".to_string(),
                if self.activo.load(Ordering::Relaxed) {
                    "verdadero"
                } else {
                    "falso"
                }
                .to_string(),
            ),
            ("workers".to_string(), self.num_workers.to_string()),
            (
                "procesadas".to_string(),
                self.procesadas.load(Ordering::Relaxed).to_string(),
            ),
            (
                "en_vuelo".to_string(),
                self.en_vuelo.load(Ordering::Relaxed).to_string(),
            ),
            (
                "errores".to_string(),
                self.errores.load(Ordering::Relaxed).to_string(),
            ),
            (
                "cola_rechazadas".to_string(),
                self.cola_rechazadas.load(Ordering::Relaxed).to_string(),
            ),
        ]
    }

    pub fn estadisticas_firewall(&self) -> Option<Vec<(String, String)>> {
        let guard = self.firewall.lock().ok()?;
        let fw = guard.as_ref()?;
        let lock = fw.lock().ok()?;
        Some(lock.estadisticas())
    }
}

struct TrabajoHttp {
    stream: TcpStream,
    peer_ip: String,
    tls_config: Option<Arc<rustls::ServerConfig>>,
}

pub struct ConfigPoolWorkers {
    pub srv_id: i64,
    pub nombre_fn: String,
    pub num_workers: i64,
    pub wasm_bytes: Vec<u8>,
    pub memoria_estatica: Vec<u8>,
    pub caps: Capacidades,
    pub args: Vec<String>,
    pub estado_persistente: Arc<Mutex<std::collections::HashMap<String, String>>>,
    pub kv: KvCompartido,
    pub caches_http: CachesHttp,
    pub colas: ColasMapa,
    pub tareas_cron: TareasCronMapa,
    pub pools_workers: PoolsWorkers,
    pub enrutadores: EnrutadoresRed,
    pub senal_recarga: Option<Arc<AtomicBool>>,
    pub limites: LimitesEjecucion,
    pub entorno_proyecto: Arc<std::collections::BTreeMap<String, String>>,
}

fn reiniciar_arena_worker(
    store: &mut Store<crate::ejecutor::EstadoHost>,
    memory: &Memory,
    heap_base: u32,
) {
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

fn escribir_texto_worker(
    store: &mut Store<crate::ejecutor::EstadoHost>,
    memory: &Memory,
    func_alloc: &TypedFunc<i32, i32>,
    s: &str,
) -> Result<i32, String> {
    let bytes = s.as_bytes();
    let total = (4 + bytes.len()) as i32;
    let ptr = func_alloc
        .call(&mut *store, total)
        .map_err(|e| format!("error reservando memoria en worker: {}", e))?;
    let data = memory.data_mut(store);
    let p = ptr as usize;
    if p + 4 + bytes.len() > data.len() {
        return Err("memoria insuficiente en worker".to_string());
    }
    data[p..p + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    data[p + 4..p + 4 + bytes.len()].copy_from_slice(bytes);
    Ok(ptr)
}

fn escribir_mapa_worker(
    store: &mut Store<crate::ejecutor::EstadoHost>,
    memory: &Memory,
    func_alloc: &TypedFunc<i32, i32>,
    func_map_new: &TypedFunc<i32, i32>,
    func_map_set: &TypedFunc<(i32, i32, i64), ()>,
    pares: &[(&str, &str)],
) -> Result<i32, String> {
    let init_cap = std::cmp::max(8, (pares.len() * 2) as i32);
    let hdr = func_map_new
        .call(&mut *store, init_cap)
        .map_err(|e| format!("error creando mapa req en worker: {}", e))?;
    for (k, v) in pares {
        let k_ptr = escribir_texto_worker(store, memory, func_alloc, k)?;
        let v_ptr = escribir_texto_worker(store, memory, func_alloc, v)?;
        func_map_set
            .call(&mut *store, (hdr, k_ptr, (v_ptr as u32) as i64))
            .map_err(|e| format!("error poblando mapa req en worker: {}", e))?;
    }
    Ok(hdr)
}

fn hubo_error_lux_worker(store: &Store<crate::ejecutor::EstadoHost>, memory: &Memory) -> bool {
    let data = memory.data(store);
    let off = ADDR_ERR_FLAG as usize;
    if off + 4 > data.len() {
        return true;
    }
    i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) != 0
}

pub fn ejecutar_pool_http(
    cfg: ConfigPoolWorkers,
    mut extraido: ServidorHttpExtraido,
) -> (ServidorHttpExtraido, Result<bool, String>) {
    let num_workers = if cfg.num_workers <= 0 {
        thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 32)
    } else {
        (cfg.num_workers as usize).clamp(1, MAX_WORKERS)
    };

    let mut wasmi_cfg = Config::default();
    wasmi_cfg.consume_fuel(true);
    let engine = Engine::new(&wasmi_cfg);
    let module = match Module::new(&engine, &cfg.wasm_bytes) {
        Ok(m) => m,
        Err(e) => {
            return (
                extraido,
                Err(format!("Error compilando módulo para workers WASM: {}", e)),
            );
        }
    };
    if let Err(e) = crate::ejecutor::validar_imports_modulo_wasm(&module, &cfg.caps) {
        return (extraido, Err(e));
    }

    let filtro_compartido = extraido.filtro.take().map(|f| Arc::new(Mutex::new(f)));
    let cache_http_srv = cfg
        .caches_http
        .lock()
        .ok()
        .and_then(|m| m.get(&cfg.srv_id).cloned());
    let control = Arc::new(ControlPoolWorkers::nuevo(
        num_workers,
        filtro_compartido.clone(),
    ));

    if let Ok(mut mapa) = cfg.pools_workers.lock() {
        mapa.insert(cfg.srv_id, Arc::clone(&control));
    }

    let capacidad_cola = (num_workers * 64).clamp(64, 4096);
    let (tx, rx) = mpsc::sync_channel::<TrabajoHttp>(capacidad_cola);
    let rx = Arc::new(Mutex::new(rx));

    let heap_base = if cfg.memoria_estatica.len() >= 256 {
        cfg.memoria_estatica.len() as u32
    } else {
        16384
    };
    let combustible_peticion = if cfg.limites.max_combustible > 0 {
        cfg.limites.max_combustible.min(MAX_COMBUSTIBLE_PETICION)
    } else {
        MAX_COMBUSTIBLE_PETICION
    };

    // Validar que los workers pueden instanciar y resolver la función manejadora
    let (tx_init, rx_init) = mpsc::channel::<Result<(), String>>();
    let mut handles = Vec::with_capacity(num_workers);

    for idx in 0..num_workers {
        let engine_w = engine.clone();
        let module_w = module.clone();
        let rx_w = Arc::clone(&rx);
        let control_w = Arc::clone(&control);
        let filtro_w = filtro_compartido.clone();
        let nombre_fn_w = cfg.nombre_fn.clone();
        let mem_estatica_w = cfg.memoria_estatica.clone();
        let caps_w = cfg.caps.clone();
        let args_w = cfg.args.clone();
        let wasm_w = cfg.wasm_bytes.clone();
        let estado_pers_w = Arc::clone(&cfg.estado_persistente);
        let kv_w = Arc::clone(&cfg.kv);
        let caches_w = Arc::clone(&cfg.caches_http);
        let cache_srv_w = cache_http_srv.clone();
        let colas_w = Arc::clone(&cfg.colas);
        let crons_w = Arc::clone(&cfg.tareas_cron);
        let pools_w = Arc::clone(&cfg.pools_workers);
        let enr_w = Arc::clone(&cfg.enrutadores);
        let senal_w = cfg.senal_recarga.clone();
        let limites_w = cfg.limites;
        let entorno_w = Arc::clone(&cfg.entorno_proyecto);
        let tx_init_w = tx_init.clone();
        let worker_id_str = idx.to_string();

        let handle = thread::spawn(move || {
            let estado = crear_estado_worker(
                &caps_w,
                args_w,
                wasm_w,
                estado_pers_w,
                kv_w,
                caches_w,
                colas_w,
                crons_w,
                pools_w,
                enr_w,
                senal_w,
                limites_w,
                entorno_w,
            );
            let mut store = Store::new(&engine_w, estado);
            store.limiter(|st| &mut st.limites);
            if let Err(e) = store.set_fuel(combustible_peticion) {
                let _ = tx_init_w.send(Err(format!("Error combustible worker {}: {}", idx, e)));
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
                    let _ = tx_init_w.send(Err(format!(
                        "Error instanciando worker {} WASM: {}",
                        idx, e
                    )));
                    return;
                }
            };
            let Some(memory) = instance.get_memory(&store, "memory") else {
                let _ = tx_init_w.send(Err("El módulo worker no exporta 'memory'".to_string()));
                return;
            };
            if !mem_estatica_w.is_empty() {
                let actual = memory.data(&store).len();
                if mem_estatica_w.len() > actual {
                    let faltan = mem_estatica_w.len() - actual;
                    let paginas = faltan.div_ceil(65536);
                    if let Err(e) = memory.grow(&mut store, paginas as u64) {
                        let _ = tx_init_w
                            .send(Err(format!("Error memoria estática worker {}: {}", idx, e)));
                        return;
                    }
                }
                let dest = memory.data_mut(&mut store);
                dest[..mem_estatica_w.len()].copy_from_slice(&mem_estatica_w);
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
            let func_manejador = match instance.get_typed_func::<i32, ()>(&store, &nombre_fn_w) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx_init_w.send(Err(format!(
                            "La función manejadora '{}' no existe o no tiene firma '(mapa<texto>) -> vacio': {}",
                            nombre_fn_w, e
                        )));
                    return;
                }
            };

            let _ = tx_init_w.send(Ok(()));
            drop(tx_init_w);

            loop {
                let trabajo = {
                    let Ok(guard) = rx_w.lock() else {
                        break;
                    };
                    match guard.recv() {
                        Ok(t) => t,
                        Err(_) => break,
                    }
                };

                control_w.en_vuelo.fetch_add(1, Ordering::Relaxed);

                let preparada = preparar_peticion_http_entrante(
                    trabajo.stream,
                    trabajo.peer_ip,
                    trabajo.tls_config,
                    filtro_w.as_ref(),
                );

                match preparada {
                    Ok(Some((mut flujo, peticion))) => {
                        let clave_cache = crate::cache::clave_cache_http(
                            &peticion.metodo,
                            &peticion.ruta,
                            &peticion.consulta,
                        );
                        let hit_bytes = match (&cache_srv_w, &clave_cache) {
                            (Some(cache_arc), Some(clave)) => {
                                cache_arc.lock().ok().and_then(|mut c| c.obtener(clave))
                            }
                            _ => None,
                        };
                        if let Some(bytes_hit) = hit_bytes {
                            if crate::red::escribir_flujo_crudo(&mut flujo, &bytes_hit).is_ok() {
                                control_w.procesadas.fetch_add(1, Ordering::Relaxed);
                            } else {
                                control_w.errores.fetch_add(1, Ordering::Relaxed);
                            }
                            control_w.en_vuelo.fetch_sub(1, Ordering::Relaxed);
                            continue;
                        }

                        let conn_id = store.data_mut().red.registrar_conexion_http(flujo);
                        if let Some(clave) = clave_cache {
                            store
                                .data_mut()
                                .red
                                .registrar_clave_cache_http(conn_id, clave);
                        }
                        let id_str = conn_id.to_string();

                        reiniciar_arena_worker(&mut store, &memory, heap_base);
                        let _ = store.set_fuel(combustible_peticion);

                        let pares = [
                            ("id", id_str.as_str()),
                            ("metodo", peticion.metodo.as_str()),
                            ("ruta", peticion.ruta.as_str()),
                            ("consulta", peticion.consulta.as_str()),
                            ("cabeceras", peticion.cabeceras_json.as_str()),
                            ("cuerpo", peticion.cuerpo.as_str()),
                            ("ip", peticion.ip.as_str()),
                            ("worker", worker_id_str.as_str()),
                        ];

                        let fallo = match escribir_mapa_worker(
                            &mut store,
                            &memory,
                            &func_alloc,
                            &func_map_new,
                            &func_map_set,
                            &pares,
                        ) {
                            Ok(req_ptr) => {
                                !matches!(func_manejador.call(&mut store, req_ptr), Ok(()) if !hubo_error_lux_worker(&store, &memory))
                            }
                            Err(_) => true,
                        };

                        if fallo {
                            control_w.errores.fetch_add(1, Ordering::Relaxed);
                            if store.data().red.tiene_conexion_http(conn_id) {
                                let _ = store.data_mut().red.http_responder(
                                    &id_str,
                                    500,
                                    &[],
                                    "Error interno en worker WASM",
                                );
                            }
                        } else {
                            control_w.procesadas.fetch_add(1, Ordering::Relaxed);
                            if store.data().red.tiene_conexion_http(conn_id) {
                                let _ = store.data_mut().red.http_responder(&id_str, 204, &[], "");
                            }
                        }
                        store.data_mut().red.descartar_conexion_http(conn_id);
                    }
                    Ok(None) => {
                        // Bloqueado por firewall en HTTPS tras handshake
                    }
                    Err(_) => {
                        control_w.errores.fetch_add(1, Ordering::Relaxed);
                    }
                }

                control_w.en_vuelo.fetch_sub(1, Ordering::Relaxed);
            }
        });

        handles.push(handle);
    }
    drop(tx_init);

    let mut error_inicio: Option<String> = None;
    for _ in 0..num_workers {
        match rx_init.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                error_inicio = Some(e);
                break;
            }
            Err(_) => break,
        }
    }

    let mut detenido_por_recarga = false;

    if error_inicio.is_none() {
        let _ = extraido.listener.set_nonblocking(true);

        loop {
            if control.detener.load(Ordering::Relaxed) {
                break;
            }
            if let Some(ref s) = cfg.senal_recarga {
                if s.load(Ordering::Relaxed) {
                    detenido_por_recarga = true;
                    break;
                }
            }

            match extraido.listener.accept() {
                Ok((stream, addr)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_nodelay(true);
                    let peer_ip = addr.ip().to_string();

                    // Nivel 0 (Fast-Path) + Nivel 1 (TcpStream::peek en HTTP plano) antes de encolar
                    if let Some(ref f_arc) = filtro_compartido {
                        let bloqueado = if let Ok(mut f) = f_arc.lock() {
                            if f.esta_baneada(&peer_ip) {
                                true
                            } else if extraido.tls_config.is_none() {
                                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                                let mut buf = [0u8; 2048];
                                let n = stream.peek(&mut buf).unwrap_or(0);
                                let payload = String::from_utf8_lossy(&buf[..n]);
                                !f.evaluar(&peer_ip, &payload)
                            } else {
                                false
                            }
                        } else {
                            true
                        };
                        if bloqueado {
                            drop(stream);
                            continue;
                        }
                    }

                    let trabajo = TrabajoHttp {
                        stream,
                        peer_ip,
                        tls_config: extraido.tls_config.clone(),
                    };
                    if let Err(mpsc::TrySendError::Full(mut t)) = tx.try_send(trabajo) {
                        control.cola_rechazadas.fetch_add(1, Ordering::Relaxed);
                        let _ = t.stream.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 17\r\nConnection: close\r\n\r\nServidor saturado",
                        );
                        let _ = t.stream.flush();
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }

        let _ = extraido.listener.set_nonblocking(false);
    }

    // Cerrar canal y esperar a que todos los workers drenen peticiones en vuelo
    drop(tx);
    for h in handles {
        let _ = h.join();
    }

    control.activo.store(false, Ordering::Relaxed);
    if let Ok(mut guard) = control.firewall.lock() {
        *guard = None;
    }

    if let Some(f_arc) = filtro_compartido {
        if let Ok(mutex_f) = Arc::try_unwrap(f_arc) {
            if let Ok(f) = mutex_f.into_inner() {
                extraido.filtro = Some(f);
            }
        }
    }

    match error_inicio {
        Some(e) => (extraido, Err(e)),
        None => (extraido, Ok(detenido_por_recarga)),
    }
}

#[cfg(test)]
mod tests {
    use crate::{cargador, codegen, ejecutor, verificador};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;
    use std::time::{Duration, Instant};

    fn puerto_libre() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind puerto libre");
        l.local_addr().unwrap().port()
    }

    fn enviar_http_crudo(puerto: u16, req: &str) -> String {
        let inicio = Instant::now();
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", puerto)) {
                Ok(s) => break s,
                Err(_) if inicio.elapsed() < Duration::from_secs(3) => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("no se pudo conectar al puerto {}: {}", puerto, e),
            }
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn test_v27_workers_paralelismo_real_multinucleo() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide tiempo
pide estado

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/lento" => {{
            dormir(150)
            http_responder(id, 200, {{}}, "worker:" + req["worker"])
        }}
        "/parar" => {{
            sea st = http_workers_estadisticas(srv)
            http_responder(id, 200, {{"Content-Type": "application/json"}}, mapa_a_json(st))
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "no")
    }}
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
http_servir_con(srv, manejar, 4)
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo_srv = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        // Calentar conexión para garantizar que el listener ya está aceptando
        let _ = enviar_http_crudo(puerto, "GET /warmup HTTP/1.1\r\nHost: localhost\r\n\r\n");

        // Lanzar 4 peticiones de 150 ms en paralelo (secuencial = >= 600 ms; 4 workers = ~150-350 ms)
        let t0 = Instant::now();
        let mut clientes = Vec::new();
        for _ in 0..4 {
            clientes.push(thread::spawn(move || {
                enviar_http_crudo(puerto, "GET /lento HTTP/1.1\r\nHost: localhost\r\n\r\n")
            }));
        }
        for c in clientes {
            let r = c.join().expect("cliente");
            assert!(r.contains("200 OK"), "respuesta esperada 200 OK: {}", r);
            assert!(r.contains("worker:"), "debía incluir id de worker: {}", r);
        }
        let dur = t0.elapsed();
        assert!(
            dur < Duration::from_millis(500),
            "4 peticiones de 150ms en 4 workers debían ejecutarse en paralelo (<500ms), tardó {:?}",
            dur
        );

        let r_parar = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_parar.contains("200 OK"), "parar ok: {}", r_parar);
        assert!(
            r_parar.contains("\"workers\":\"4\""),
            "4 workers: {}",
            r_parar
        );
        assert!(
            r_parar.contains("\"errores\":\"0\""),
            "0 errores: {}",
            r_parar
        );

        hilo_srv
            .join()
            .expect("hilo servidor")
            .expect("servidor ok");
    }

    #[test]
    fn test_v27_workers_estado_compartido_y_aislamiento_de_fallos() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/guardar" => {{
            estado_guardar("saludo", "hola_multinucleo")
            http_responder(id, 200, {{}}, "guardado")
        }}
        "/leer" => {{
            http_responder(id, 200, {{}}, estado_leer("saludo"))
        }}
        "/fallar" => {{
            lanzar "boom_en_worker"
        }}
        "/colgar" => {{
            mientras verdadero {{
                sea x = 1 + 1
            }}
        }}
        "/parar" => {{
            sea st = http_workers_estadisticas(srv)
            http_responder(id, 200, {{"Content-Type": "application/json"}}, mapa_a_json(st))
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
http_servir_con(srv, manejar, 2)
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo_srv = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        let r1 = enviar_http_crudo(puerto, "GET /guardar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r1.contains("guardado"), "guardar: {}", r1);

        let r2 = enviar_http_crudo(puerto, "GET /leer HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r2.contains("hola_multinucleo"), "estado compartido: {}", r2);

        // Error no capturado -> 500 automático sin tumbar el pool
        let r3 = enviar_http_crudo(puerto, "GET /fallar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r3.contains("500 Internal Server Error"),
            "error aislado: {}",
            r3
        );

        // Bucle infinito -> combustible por petición corta -> 500 automático sin tumbar el pool
        let r4 = enviar_http_crudo(puerto, "GET /colgar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r4.contains("500 Internal Server Error"),
            "combustible aislado: {}",
            r4
        );

        // El pool sigue sano y reporta exactamente 2 errores aislados
        let r5 = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r5.contains("200 OK"), "pool vivo: {}", r5);
        assert!(
            r5.contains("\"errores\":\"2\""),
            "2 errores registrados: {}",
            r5
        );
        assert!(
            r5.contains("\"procesadas\":\"2\""),
            "2 previas procesadas: {}",
            r5
        );

        hilo_srv
            .join()
            .expect("hilo servidor")
            .expect("servidor ok");
    }

    #[test]
    fn test_v27_workers_integracion_con_firewall_v26() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion waf(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "../") {{
        retorna falso
    }}
    retorna verdadero
}}

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    sea fw = red_filtro_estadisticas(srv)
    http_responder(id, 200, {{"Content-Type": "application/json"}}, mapa_a_json(fw))
    http_servir_detener(srv)
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
red_filtrar_con(srv, waf)
http_servir_con(srv, manejar, 2)
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo_srv = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        // Ataque descartado por el firewall antes de tocar ningún worker
        let r_malo = enviar_http_crudo(
            puerto,
            "GET /../../etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            r_malo.is_empty(),
            "WAF debía cortar socket antes del pool: {:?}",
            r_malo
        );

        // Tráfico limpio atendido por un worker con métricas en vivo del firewall
        let r_ok = enviar_http_crudo(puerto, "GET /stats HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_ok.contains("200 OK"), "worker debía responder: {}", r_ok);
        assert!(
            r_ok.contains("\"bloqueadas\":\"1\""),
            "stats bloqueadas: {}",
            r_ok
        );
        assert!(
            r_ok.contains("\"permitidas\":\"1\""),
            "stats permitidas: {}",
            r_ok
        );

        hilo_srv
            .join()
            .expect("hilo servidor")
            .expect("servidor ok");
    }

    #[test]
    fn test_v27_workers_verificador_rechaza_firma_invalida() {
        let codigo = r#"
pide red "127.0.0.1:0"

funcion mal_handler(x: texto) -> entero {
    retorna 1
}

sea srv = http_escuchar("127.0.0.1:0")
http_servir_con(srv, mal_handler, 4)
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).expect("parsear");
        let err = verificador::verificar(&prog).expect_err("debía rechazar firma inválida");
        assert!(
            err.contains("(mapa<texto>) -> vacio"),
            "error inesperado: {}",
            err
        );
    }
}
