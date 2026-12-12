use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG, ADDR_HEAP_BASE, ADDR_HEAP_PTR};
use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::time::{Duration, Instant};
use wasmi::{
    AsContextMut, Caller, Config, Engine, ExternType, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedFunc, Val,
};

/// Presupuesto máximo de instrucciones WASM por conexión (protección anti-DoS estilo eBPF).
const MAX_COMBUSTIBLE_FILTRO: u64 = 250_000;
/// Memoria máxima permitida para la mini-instancia aislada del firewall (8 MiB).
const MAX_MEMORIA_FILTRO_BYTES: usize = 8 * 1024 * 1024;
/// Límite de salida por consola (`muestra`) por paquete evaluado (4 KiB).
const MAX_LOG_PAQUETE_BYTES: usize = 4096;
/// Topes fijos anti-OOM para mapas del host estilo eBPF.
const MAX_ENTRADAS_TASA: usize = 8_192;
const MAX_BANEOS_IP: usize = 4_096;

struct VentanaTasa {
    ventana_ms: u64,
    inicio: Instant,
    actual: u64,
    anterior: u64,
    ultimo_uso: Instant,
}

impl VentanaTasa {
    fn nueva(ventana_ms: u64, ahora: Instant) -> Self {
        Self {
            ventana_ms,
            inicio: ahora,
            actual: 1,
            anterior: 0,
            ultimo_uso: ahora,
        }
    }

    fn expirada(&self, ahora: Instant) -> bool {
        ahora.saturating_duration_since(self.inicio).as_millis() as u64
            >= self.ventana_ms.saturating_mul(2)
    }

    /// Algoritmo Sliding Window Counter en O(1) sin asignaciones por petición.
    fn incrementar(&mut self, ventana_ms: u64, ahora: Instant) -> u64 {
        self.ultimo_uso = ahora;
        if self.ventana_ms != ventana_ms {
            self.ventana_ms = ventana_ms;
            self.inicio = ahora;
            self.actual = 1;
            self.anterior = 0;
            return 1;
        }

        let transcurrido = ahora.saturating_duration_since(self.inicio).as_millis() as u64;
        if transcurrido >= ventana_ms.saturating_mul(2) {
            self.inicio = ahora;
            self.anterior = 0;
            self.actual = 1;
            return 1;
        }

        let transcurrido_actual = if transcurrido >= ventana_ms {
            self.anterior = self.actual;
            self.actual = 1;
            self.inicio += Duration::from_millis(ventana_ms);
            transcurrido - ventana_ms
        } else {
            self.actual = self.actual.saturating_add(1);
            transcurrido
        };

        let restante = ventana_ms.saturating_sub(transcurrido_actual);
        let aporte_anterior =
            ((self.anterior as u128) * (restante as u128) / (ventana_ms as u128)) as u64;
        self.actual.saturating_add(aporte_anterior)
    }
}

struct EstadoFiltro {
    limites: StoreLimits,
    error_sandbox: Option<String>,
    bytes_log_paquete: usize,
    tasas: HashMap<String, VentanaTasa>,
    baneos: HashMap<String, Instant>,
}

impl EstadoFiltro {
    fn contar_tasa(&mut self, clave: String, ventana_ms: i64) -> i64 {
        let ventana = ventana_ms.max(1) as u64;
        let ahora = Instant::now();

        if let Some(v) = self.tasas.get_mut(&clave) {
            return v.incrementar(ventana, ahora) as i64;
        }

        if self.tasas.len() >= MAX_ENTRADAS_TASA {
            self.tasas.retain(|_, v| !v.expirada(ahora));
            if self.tasas.len() >= MAX_ENTRADAS_TASA {
                if let Some(mas_antigua) = self
                    .tasas
                    .iter()
                    .min_by_key(|(_, v)| v.ultimo_uso)
                    .map(|(k, _)| k.clone())
                {
                    self.tasas.remove(&mas_antigua);
                }
            }
        }

        self.tasas.insert(clave, VentanaTasa::nueva(ventana, ahora));
        1
    }

    fn banear_ip(&mut self, ip: String, duracion_ms: i64) {
        if ip.is_empty() || duracion_ms <= 0 {
            return;
        }
        let ahora = Instant::now();
        let expira = ahora + Duration::from_millis(duracion_ms as u64);

        if !self.baneos.contains_key(&ip) && self.baneos.len() >= MAX_BANEOS_IP {
            self.baneos.retain(|_, exp| *exp > ahora);
            if self.baneos.len() >= MAX_BANEOS_IP {
                if let Some(mas_cercana) = self
                    .baneos
                    .iter()
                    .min_by_key(|(_, exp)| **exp)
                    .map(|(k, _)| k.clone())
                {
                    self.baneos.remove(&mas_cercana);
                }
            }
        }

        self.baneos.insert(ip, expira);
    }
}

fn leer_texto_filtro(caller: &Caller<'_, EstadoFiltro>, ptr: i32) -> String {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return String::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return String::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return String::new();
    }
    String::from_utf8_lossy(&data[p + 4..p + 4 + len]).into_owned()
}

pub struct FiltroFirewall {
    nombre_fn: String,
    store: Store<EstadoFiltro>,
    memory: Memory,
    func_filtro: TypedFunc<(i32, i32), i32>,
    func_alloc: TypedFunc<i32, i32>,
    heap_base: u32,
    permitidas: u64,
    bloqueadas: u64,
    bloqueadas_ban: u64,
    errores: u64,
    ultimo_us: u64,
    total_us: u64,
}

impl fmt::Debug for FiltroFirewall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FiltroFirewall")
            .field("nombre_fn", &self.nombre_fn)
            .field("permitidas", &self.permitidas)
            .field("bloqueadas", &self.bloqueadas)
            .field("bloqueadas_ban", &self.bloqueadas_ban)
            .field("errores", &self.errores)
            .finish()
    }
}

impl FiltroFirewall {
    /// Crea una mini-instancia WASM aislada y precalentada para evaluar tráfico de red.
    pub fn nuevo(
        wasm_bytes: &[u8],
        nombre_fn: &str,
        memoria_estatica: &[u8],
    ) -> Result<Self, String> {
        if wasm_bytes.is_empty() {
            return Err("No hay bytecode WASM cargado para inicializar el firewall".to_string());
        }

        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm_bytes)
            .map_err(|e| format!("Error cargando bytecode para firewall: {}", e))?;

        let limites = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORIA_FILTRO_BYTES)
            .instances(1)
            .tables(1)
            .memories(1)
            .build();

        let mut store = Store::new(
            &engine,
            EstadoFiltro {
                limites,
                error_sandbox: None,
                bytes_log_paquete: 0,
                tasas: HashMap::new(),
                baneos: HashMap::new(),
            },
        );
        store.limiter(|st| &mut st.limites);
        store
            .set_fuel(MAX_COMBUSTIBLE_FILTRO)
            .map_err(|e| format!("Error configurando combustible del firewall: {}", e))?;

        let mut linker = <Linker<EstadoFiltro>>::new(&engine);

        for imp in module.imports() {
            let mod_name = imp.module();
            let field_name = imp.name();
            if let ExternType::Func(func_ty) = imp.ty() {
                if mod_name == "wasi_snapshot_preview1" && field_name == "fd_write" {
                    linker
                        .func_wrap(
                            "wasi_snapshot_preview1",
                            "fd_write",
                            |mut caller: Caller<'_, EstadoFiltro>,
                             _fd: i32,
                             iovs: i32,
                             iovs_len: i32,
                             nwritten: i32|
                             -> i32 {
                                let Some(mem) =
                                    caller.get_export("memory").and_then(|e| e.into_memory())
                                else {
                                    return 1;
                                };
                                let mut buf = Vec::new();
                                {
                                    let data = mem.data(&caller);
                                    for i in 0..iovs_len.max(0) as usize {
                                        let base = iovs as usize + i * 8;
                                        if base + 8 > data.len() {
                                            break;
                                        }
                                        let ptr = u32::from_le_bytes([
                                            data[base],
                                            data[base + 1],
                                            data[base + 2],
                                            data[base + 3],
                                        ])
                                            as usize;
                                        let len = u32::from_le_bytes([
                                            data[base + 4],
                                            data[base + 5],
                                            data[base + 6],
                                            data[base + 7],
                                        ])
                                            as usize;
                                        if ptr + len <= data.len() {
                                            buf.extend_from_slice(&data[ptr..ptr + len]);
                                        }
                                    }
                                }
                                let escrito = buf.len() as u32;
                                let usado = caller.data().bytes_log_paquete;
                                if usado < MAX_LOG_PAQUETE_BYTES {
                                    let disponible = MAX_LOG_PAQUETE_BYTES - usado;
                                    let corte = buf.len().min(disponible);
                                    let _ = std::io::stdout().write_all(&buf[..corte]);
                                    let _ = std::io::stdout().flush();
                                    caller.data_mut().bytes_log_paquete = usado + corte;
                                }
                                let data_mut = mem.data_mut(&mut caller);
                                let nw = nwritten as usize;
                                if nw + 4 <= data_mut.len() {
                                    data_mut[nw..nw + 4].copy_from_slice(&escrito.to_le_bytes());
                                }
                                0
                            },
                        )
                        .map_err(|e| format!("Error enlazando consola del firewall: {}", e))?;
                } else if mod_name == "lux" && field_name == "firewall_contar" {
                    linker
                        .func_wrap(
                            "lux",
                            "firewall_contar",
                            |mut caller: Caller<'_, EstadoFiltro>,
                             clave_ptr: i32,
                             ventana_ms: i64|
                             -> i64 {
                                let clave = leer_texto_filtro(&caller, clave_ptr);
                                caller.data_mut().contar_tasa(clave, ventana_ms)
                            },
                        )
                        .map_err(|e| format!("Error enlazando firewall_contar: {}", e))?;
                } else if mod_name == "lux" && field_name == "firewall_banear" {
                    linker
                        .func_wrap(
                            "lux",
                            "firewall_banear",
                            |mut caller: Caller<'_, EstadoFiltro>,
                             ip_ptr: i32,
                             duracion_ms: i64| {
                                let ip = leer_texto_filtro(&caller, ip_ptr);
                                caller.data_mut().banear_ip(ip, duracion_ms);
                            },
                        )
                        .map_err(|e| format!("Error enlazando firewall_banear: {}", e))?;
                } else {
                    let nombre_prohibido = format!("{}.{}", mod_name, field_name);
                    linker
                        .func_new(
                            mod_name,
                            field_name,
                            func_ty.clone(),
                            move |mut caller: Caller<'_, EstadoFiltro>,
                                  _params: &[Val],
                                  _results: &mut [Val]| {
                                caller.data_mut().error_sandbox = Some(format!(
                                    "llamada prohibida a '{}' dentro del filtro de firewall",
                                    nombre_prohibido
                                ));
                                let _ = caller.as_context_mut().set_fuel(0);
                                Ok(())
                            },
                        )
                        .map_err(|e| {
                            format!(
                                "Error aislando import '{}.{}' en firewall: {}",
                                mod_name, field_name, e
                            )
                        })?;
                }
            }
        }

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| format!("Error instanciando firewall WASM: {}", e))?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| "El módulo WASM del firewall no exporta 'memory'".to_string())?;

        let func_alloc = instance
            .get_typed_func::<i32, i32>(&store, "__lux_alloc")
            .map_err(|e| format!("El módulo del firewall no exporta '__lux_alloc': {}", e))?;

        let func_filtro = instance
            .get_typed_func::<(i32, i32), i32>(&store, nombre_fn)
            .map_err(|e| {
                format!(
                    "La función de filtro '{}' no existe o no tiene firma '(texto, texto) -> booleano': {}",
                    nombre_fn, e
                )
            })?;

        if !memoria_estatica.is_empty() {
            let actual = memory.data(&store).len();
            if memoria_estatica.len() > actual {
                let faltan = memoria_estatica.len() - actual;
                let paginas = faltan.div_ceil(65536);
                memory.grow(&mut store, paginas as u64).map_err(|e| {
                    format!("Error reservando memoria estática del firewall: {}", e)
                })?;
            }
            let dest = memory.data_mut(&mut store);
            dest[..memoria_estatica.len()].copy_from_slice(memoria_estatica);
        }

        let heap_base_real = if memoria_estatica.len() >= 256 {
            memoria_estatica.len() as u32
        } else {
            16384
        };

        Ok(Self {
            nombre_fn: nombre_fn.to_string(),
            store,
            memory,
            func_filtro,
            func_alloc,
            heap_base: heap_base_real,
            permitidas: 0,
            bloqueadas: 0,
            bloqueadas_ban: 0,
            errores: 0,
            ultimo_us: 0,
            total_us: 0,
        })
    }

    /// Nivel 0 (Fast-Path en Rust): verifica lista negra por IP antes de `TcpStream::peek` y sin invocar WASM.
    pub fn esta_baneada(&mut self, ip: &str) -> bool {
        let ahora = Instant::now();
        let baneos = &mut self.store.data_mut().baneos;
        if let Some(&expira) = baneos.get(ip) {
            if ahora < expira {
                self.bloqueadas += 1;
                self.bloqueadas_ban += 1;
                return true;
            }
            baneos.remove(ip);
        }
        false
    }

    fn reiniciar_arena(&mut self) {
        let data = self.memory.data_mut(&mut self.store);
        let escribir_i32 = |buf: &mut [u8], addr: i32, val: i32| {
            let off = addr as usize;
            if off + 4 <= buf.len() {
                buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
            }
        };
        escribir_i32(data, ADDR_ERR_FLAG, 0);
        escribir_i32(data, ADDR_ERR_MSG, ADDR_EMPTY_STR);
        escribir_i32(data, ADDR_HEAP_BASE, self.heap_base as i32);
        escribir_i32(data, ADDR_HEAP_PTR, self.heap_base as i32);
    }

    fn escribir_texto(&mut self, s: &str) -> Result<i32, String> {
        let bytes = s.as_bytes();
        let total = (4 + bytes.len()) as i32;
        let ptr = self
            .func_alloc
            .call(&mut self.store, total)
            .map_err(|e| format!("error reservando memoria en firewall: {}", e))?;
        let data = self.memory.data_mut(&mut self.store);
        let p = ptr as usize;
        if p + 4 + bytes.len() > data.len() {
            return Err("memoria insuficiente en filtro de firewall".to_string());
        }
        data[p..p + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        data[p + 4..p + 4 + bytes.len()].copy_from_slice(bytes);
        Ok(ptr)
    }

    fn hubo_error_lux(&self) -> bool {
        let data = self.memory.data(&self.store);
        let off = ADDR_ERR_FLAG as usize;
        if off + 4 > data.len() {
            return true;
        }
        i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) != 0
    }

    /// Evalúa la conexión entrante en microsegundos.
    /// Política fail-closed: cualquier trampa, error o combustible agotado bloquea la conexión.
    pub fn evaluar(&mut self, ip: &str, payload: &str) -> bool {
        let t0 = Instant::now();
        self.reiniciar_arena();
        self.store.data_mut().error_sandbox = None;
        self.store.data_mut().bytes_log_paquete = 0;

        if self.store.set_fuel(MAX_COMBUSTIBLE_FILTRO).is_err() {
            self.errores += 1;
            self.bloqueadas += 1;
            return false;
        }

        let ip_ptr = match self.escribir_texto(ip) {
            Ok(p) => p,
            Err(_) => {
                self.errores += 1;
                self.bloqueadas += 1;
                return false;
            }
        };
        let payload_ptr = match self.escribir_texto(payload) {
            Ok(p) => p,
            Err(_) => {
                self.errores += 1;
                self.bloqueadas += 1;
                return false;
            }
        };

        let resultado = self
            .func_filtro
            .call(&mut self.store, (ip_ptr, payload_ptr));
        let dur_us = t0.elapsed().as_micros() as u64;
        self.ultimo_us = dur_us;
        self.total_us = self.total_us.saturating_add(dur_us);

        if self.store.data().error_sandbox.is_some() {
            self.errores += 1;
            self.bloqueadas += 1;
            return false;
        }

        match resultado {
            Ok(val) if !self.hubo_error_lux() => {
                if val != 0 {
                    self.permitidas += 1;
                    true
                } else {
                    self.bloqueadas += 1;
                    false
                }
            }
            _ => {
                self.errores += 1;
                self.bloqueadas += 1;
                false
            }
        }
    }

    pub fn estadisticas(&self) -> Vec<(String, String)> {
        let evals_wasm = self
            .permitidas
            .saturating_add(self.bloqueadas.saturating_sub(self.bloqueadas_ban));
        let promedio_us = self.total_us.checked_div(evals_wasm).unwrap_or(0);
        let ahora = Instant::now();
        let st = self.store.data();
        let ips_baneadas = st.baneos.values().filter(|exp| **exp > ahora).count();
        let claves_tasa = st.tasas.len();

        vec![
            ("activo".to_string(), "verdadero".to_string()),
            ("funcion".to_string(), self.nombre_fn.clone()),
            ("permitidas".to_string(), self.permitidas.to_string()),
            ("bloqueadas".to_string(), self.bloqueadas.to_string()),
            (
                "bloqueadas_ban".to_string(),
                self.bloqueadas_ban.to_string(),
            ),
            ("ips_baneadas".to_string(), ips_baneadas.to_string()),
            ("claves_tasa".to_string(), claves_tasa.to_string()),
            ("errores".to_string(), self.errores.to_string()),
            ("ultimo_us".to_string(), self.ultimo_us.to_string()),
            ("promedio_us".to_string(), promedio_us.to_string()),
        ]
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
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn test_v26_firewall_http_bloquea_ataques_y_permite_trafico_limpio() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide consola
pide red "127.0.0.1:{puerto}"

funcion filtro_waf(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "../") o contiene_texto(payload, "UNION SELECT") {{
        retorna falso
    }}
    retorna verdadero
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
red_filtrar_con(srv, filtro_waf)

sea req = http_aceptar(srv)
sea stats = red_filtro_estadisticas(srv)
http_responder(req["id"], 200, {{"Content-Type": "application/json"}}, mapa_a_json(stats))
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        let r1 = enviar_http_crudo(
            puerto,
            "GET /../../etc/passwd HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            r1.is_empty(),
            "Path traversal debía ser abortado a nivel de socket, recibido: {:?}",
            r1
        );

        let r2 = enviar_http_crudo(
            puerto,
            "GET /items?q=1 UNION SELECT * FROM users HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            r2.is_empty(),
            "SQLi debía ser abortado a nivel de socket, recibido: {:?}",
            r2
        );

        let r3 = enviar_http_crudo(puerto, "GET /salud HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r3.contains("200 OK"), "tráfico limpio debía pasar: {}", r3);
        assert!(
            r3.contains("\"bloqueadas\":\"2\""),
            "stats bloqueadas: {}",
            r3
        );
        assert!(
            r3.contains("\"permitidas\":\"1\""),
            "stats permitidas: {}",
            r3
        );
        assert!(r3.contains("\"errores\":\"0\""), "stats errores: {}", r3);

        hilo.join().expect("hilo servidor").expect("servidor ok");
    }

    #[test]
    fn test_v26_firewall_bucle_infinito_fail_closed_ebpf() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"

funcion filtro_con_bug(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "colgar") {{
        mientras verdadero {{
            sea x = 1 + 1
        }}
    }}
    retorna verdadero
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
red_filtrar_con(srv, filtro_con_bug)

sea req = http_aceptar(srv)
sea stats = red_filtro_estadisticas(srv)
http_responder(req["id"], 200, {{}}, mapa_a_json(stats))
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        let t0 = Instant::now();
        let r_malo = enviar_http_crudo(puerto, "GET /colgar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r_malo.is_empty(),
            "bucle infinito debía cortar conexión fail-closed"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "el tope de combustible eBPF debía cortar en milisegundos"
        );

        let r_ok = enviar_http_crudo(puerto, "GET /vivo HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r_ok.contains("200 OK"),
            "servidor debía seguir vivo: {}",
            r_ok
        );
        assert!(
            r_ok.contains("\"errores\":\"1\""),
            "debía contar 1 error: {}",
            r_ok
        );
        assert!(
            r_ok.contains("\"bloqueadas\":\"1\""),
            "debía contar 1 bloqueo: {}",
            r_ok
        );
        assert!(
            r_ok.contains("\"permitidas\":\"1\""),
            "debía contar 1 permitida: {}",
            r_ok
        );

        hilo.join().expect("hilo servidor").expect("servidor ok");
    }

    #[test]
    fn test_v26_firewall_sandbox_bloquea_llamada_prohibida() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide tiempo

funcion filtro_escape(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "escape") {{
        dormir(5000)
    }}
    retorna verdadero
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
red_filtrar_con(srv, filtro_escape)

sea req = http_aceptar(srv)
sea stats = red_filtro_estadisticas(srv)
http_responder(req["id"], 200, {{}}, mapa_a_json(stats))
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        let t0 = Instant::now();
        let r_esc = enviar_http_crudo(puerto, "GET /escape HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r_esc.is_empty(),
            "intento de escape debía abortar fail-closed"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "dormir(5000) no debía ejecutarse dentro del sandbox del firewall"
        );

        let r_ok = enviar_http_crudo(puerto, "GET /ok HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r_ok.contains("200 OK"),
            "tráfico limpio debía pasar: {}",
            r_ok
        );
        assert!(
            r_ok.contains("\"errores\":\"1\""),
            "debía contar 1 error sandbox: {}",
            r_ok
        );

        hilo.join().expect("hilo servidor").expect("servidor ok");
    }

    #[test]
    fn test_v26_firewall_rate_limit_ventana_deslizante() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"

funcion filtro_rl(ip: texto, payload: texto) -> booleano {{
    si empieza_con(payload, "GET /login") {{
        si firewall_contar("${{ip}}:login", 5000) > 2 {{
            retorna falso
        }}
    }}
    retorna verdadero
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
red_filtrar_con(srv, filtro_rl)

para i en 0..3 {{
    sea req = http_aceptar(srv)
    sea stats = red_filtro_estadisticas(srv)
    http_responder(req["id"], 200, {{}}, mapa_a_json(stats))
}}
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        let r1 = enviar_http_crudo(puerto, "GET /login HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r1.contains("200 OK"), "1ra /login debía pasar: {}", r1);

        let r2 = enviar_http_crudo(puerto, "GET /login HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r2.contains("200 OK"), "2da /login debía pasar: {}", r2);

        let r3 = enviar_http_crudo(puerto, "GET /login HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r3.is_empty(),
            "3ra /login debía ser bloqueada por rate-limit: {:?}",
            r3
        );

        let r4 = enviar_http_crudo(puerto, "GET /salud HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r4.contains("200 OK"), "/salud debía pasar: {}", r4);
        assert!(
            r4.contains("\"bloqueadas\":\"1\""),
            "stats bloqueadas: {}",
            r4
        );
        assert!(
            r4.contains("\"claves_tasa\":\"1\""),
            "stats claves_tasa: {}",
            r4
        );

        hilo.join().expect("hilo servidor").expect("servidor ok");
    }

    #[test]
    fn test_v26_firewall_banear_fast_path_y_expiracion_ttl() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"

funcion filtro_ban(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "ataque") {{
        firewall_banear(ip, 250)
        retorna falso
    }}
    retorna verdadero
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
red_filtrar_con(srv, filtro_ban)

sea req = http_aceptar(srv)
sea stats = red_filtro_estadisticas(srv)
http_responder(req["id"], 200, {{}}, mapa_a_json(stats))
http_cerrar(srv)
"#
        );

        let prog = cargador::cargar_desde_codigo(&codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");

        let hilo = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        // 1. Dispara el ban de 250 ms
        let r1 = enviar_http_crudo(puerto, "GET /ataque HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r1.is_empty(), "ataque debía ser bloqueado");

        // 2 y 3. Deben caer en Fast-Path Nivel 0 (antes de peek y sin invocar WASM)
        let r2 = enviar_http_crudo(puerto, "GET /salud HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r2.is_empty(), "IP baneada debía caer en fast-path");
        let r3 = enviar_http_crudo(puerto, "GET /salud HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r3.is_empty(),
            "IP baneada debía caer en fast-path (2do intento)"
        );

        // Esperar expiración del TTL (250 ms)
        thread::sleep(Duration::from_millis(320));

        // 4. Tras expirar el ban, /salud pasa y reporta las 2 conexiones cortadas en fast-path
        let r4 = enviar_http_crudo(puerto, "GET /salud HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r4.contains("200 OK"),
            "tras expirar el ban debía pasar: {}",
            r4
        );
        assert!(
            r4.contains("\"bloqueadas\":\"3\""),
            "total bloqueadas: {}",
            r4
        );
        assert!(
            r4.contains("\"bloqueadas_ban\":\"2\""),
            "bloqueadas en fast-path: {}",
            r4
        );
        assert!(
            r4.contains("\"ips_baneadas\":\"0\""),
            "ban expirado: {}",
            r4
        );

        hilo.join().expect("hilo servidor").expect("servidor ok");
    }

    #[test]
    fn test_v26_firewall_verificador_rechaza_firma_invalida() {
        let codigo = r#"
pide red "127.0.0.1:0"

funcion mal_filtro(x: entero) -> texto {
    retorna "no"
}

sea srv = http_escuchar("127.0.0.1:0")
red_filtrar_con(srv, mal_filtro)
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).expect("parsear");
        let err = verificador::verificar(&prog).expect_err("debía fallar verificación de firma");
        assert!(
            err.contains("(texto, texto) -> booleano"),
            "error inesperado: {}",
            err
        );
    }
}
