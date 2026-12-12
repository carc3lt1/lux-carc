use crate::red::{validar_destino_tcp, ServidorEnrutadorExtraido};
use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG, ADDR_HEAP_BASE, ADDR_HEAP_PTR};
use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use wasmi::{
    AsContextMut, Caller, Config, Engine, ExternType, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedFunc, Val,
};

const MAX_COMBUSTIBLE_ENRUTADOR: u64 = 250_000;
const MAX_MEMORIA_ENRUTADOR_BYTES: usize = 8 * 1024 * 1024;
const MAX_LOG_PAQUETE_BYTES: usize = 4096;
const MAX_ENTRADAS_TASA: usize = 8_192;
const MAX_BANEOS_IP: usize = 4_096;
const MAX_CONEXIONES_TOPE: usize = 4_096;
const UMBRAL_FALLOS_CIRCUITO: u32 = 2;
const ENFRIAMIENTO_CIRCUITO: Duration = Duration::from_secs(10);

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

#[derive(Default)]
struct EstadoBackend {
    fallos_consecutivos: u32,
    abierto_hasta: Option<Instant>,
}

#[derive(Default)]
struct SaludBackends {
    mapa: Mutex<HashMap<String, EstadoBackend>>,
}

impl SaludBackends {
    fn esta_sano(&self, destino: &str) -> bool {
        let Ok(mut mapa) = self.mapa.lock() else {
            return true;
        };
        let Some(est) = mapa.get_mut(destino) else {
            return true;
        };
        match est.abierto_hasta {
            Some(hasta) if Instant::now() < hasta => false,
            Some(_) => {
                // Half-open: permite reintentar tras vencer el enfriamiento
                est.abierto_hasta = None;
                est.fallos_consecutivos = 0;
                true
            }
            None => true,
        }
    }

    fn registrar_exito(&self, destino: &str) {
        if let Ok(mut mapa) = self.mapa.lock() {
            if let Some(est) = mapa.get_mut(destino) {
                est.fallos_consecutivos = 0;
                est.abierto_hasta = None;
            }
        }
    }

    fn registrar_fallo(&self, destino: &str) {
        if let Ok(mut mapa) = self.mapa.lock() {
            let est = mapa.entry(destino.to_string()).or_default();
            est.fallos_consecutivos = est.fallos_consecutivos.saturating_add(1);
            if est.fallos_consecutivos >= UMBRAL_FALLOS_CIRCUITO {
                est.abierto_hasta = Some(Instant::now() + ENFRIAMIENTO_CIRCUITO);
            }
        }
    }
}

/// Extrae el hostname SNI (RFC 6066) de un registro TLS ClientHello sin consumir ni descifrar el flujo.
pub fn extraer_sni_client_hello(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 43 {
        return None;
    }
    // Registro TLS Handshake (0x16), versión mayor 0x03, mensaje ClientHello (0x01)
    if bytes[0] != 0x16 || bytes[1] != 0x03 || bytes[2] > 0x04 || bytes[5] != 0x01 {
        return None;
    }

    let mut pos = 9usize; // 5 header registro + 4 header handshake
    pos = pos.checked_add(2)?; // client_version
    pos = pos.checked_add(32)?; // random
    if pos >= bytes.len() {
        return None;
    }

    // Session ID
    let sid_len = bytes[pos] as usize;
    pos = pos.checked_add(1)?.checked_add(sid_len)?;
    if pos + 2 > bytes.len() {
        return None;
    }

    // Cipher Suites
    let cs_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
    pos = pos.checked_add(2)?.checked_add(cs_len)?;
    if pos >= bytes.len() {
        return None;
    }

    // Compression Methods
    let cm_len = bytes[pos] as usize;
    pos = pos.checked_add(1)?.checked_add(cm_len)?;
    if pos + 2 > bytes.len() {
        return None;
    }

    // Extensions
    let ext_total = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
    pos += 2;
    let ext_end = pos.saturating_add(ext_total).min(bytes.len());

    while pos + 4 <= ext_end {
        let ext_type = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
        let ext_len = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
        pos += 4;
        if pos + ext_len > ext_end {
            break;
        }
        if ext_type == 0x0000 && ext_len >= 2 {
            let list_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
            let list_end = (pos + 2 + list_len).min(pos + ext_len);
            let mut p = pos + 2;
            while p + 3 <= list_end {
                let name_type = bytes[p];
                let name_len = u16::from_be_bytes([bytes[p + 1], bytes[p + 2]]) as usize;
                p += 3;
                if p + name_len > list_end {
                    break;
                }
                if name_type == 0x00 {
                    return std::str::from_utf8(&bytes[p..p + name_len])
                        .ok()
                        .map(|s| s.to_string());
                }
                p += name_len;
            }
        }
        pos += ext_len;
    }
    None
}

pub struct ControlEnrutador {
    pub detener: AtomicBool,
    pub activo: AtomicBool,
    pub funcion: String,
    pub enrutadas: AtomicU64,
    pub bloqueadas: AtomicU64,
    pub errores_backend: AtomicU64,
    pub rechazadas_limite: AtomicU64,
    pub activas: AtomicUsize,
    pub bytes_enviados: AtomicU64,
    pub bytes_recibidos: AtomicU64,
    pub ultimo_us: AtomicU64,
    pub total_us: AtomicU64,
    pub evaluaciones: AtomicU64,
}

impl ControlEnrutador {
    pub fn nuevo(funcion: String) -> Self {
        Self {
            detener: AtomicBool::new(false),
            activo: AtomicBool::new(true),
            funcion,
            enrutadas: AtomicU64::new(0),
            bloqueadas: AtomicU64::new(0),
            errores_backend: AtomicU64::new(0),
            rechazadas_limite: AtomicU64::new(0),
            activas: AtomicUsize::new(0),
            bytes_enviados: AtomicU64::new(0),
            bytes_recibidos: AtomicU64::new(0),
            ultimo_us: AtomicU64::new(0),
            total_us: AtomicU64::new(0),
            evaluaciones: AtomicU64::new(0),
        }
    }

    pub fn estadisticas(&self) -> Vec<(String, String)> {
        let evals = self.evaluaciones.load(Ordering::Relaxed);
        let promedio_us = self
            .total_us
            .load(Ordering::Relaxed)
            .checked_div(evals)
            .unwrap_or(0);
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
            ("funcion".to_string(), self.funcion.clone()),
            (
                "enrutadas".to_string(),
                self.enrutadas.load(Ordering::Relaxed).to_string(),
            ),
            (
                "bloqueadas".to_string(),
                self.bloqueadas.load(Ordering::Relaxed).to_string(),
            ),
            (
                "errores_backend".to_string(),
                self.errores_backend.load(Ordering::Relaxed).to_string(),
            ),
            (
                "rechazadas_limite".to_string(),
                self.rechazadas_limite.load(Ordering::Relaxed).to_string(),
            ),
            (
                "activas".to_string(),
                self.activas.load(Ordering::Relaxed).to_string(),
            ),
            (
                "bytes_enviados".to_string(),
                self.bytes_enviados.load(Ordering::Relaxed).to_string(),
            ),
            (
                "bytes_recibidos".to_string(),
                self.bytes_recibidos.load(Ordering::Relaxed).to_string(),
            ),
            (
                "ultimo_us".to_string(),
                self.ultimo_us.load(Ordering::Relaxed).to_string(),
            ),
            ("promedio_us".to_string(), promedio_us.to_string()),
        ]
    }
}

struct GuardiaActiva(Arc<ControlEnrutador>);
impl Drop for GuardiaActiva {
    fn drop(&mut self) {
        self.0.activas.fetch_sub(1, Ordering::Relaxed);
    }
}

struct EstadoEnrutador {
    limites: StoreLimits,
    error_sandbox: Option<String>,
    bytes_log_paquete: usize,
    sni_actual: String,
    rr_contadores: HashMap<String, usize>,
    salud: Arc<SaludBackends>,
    control: Arc<ControlEnrutador>,
    tasas: HashMap<String, VentanaTasa>,
    baneos: HashMap<String, Instant>,
}

impl EstadoEnrutador {
    fn contar_tasa(&mut self, clave: String, ventana_ms: i64) -> i64 {
        let ventana = ventana_ms.max(1) as u64;
        let ahora = Instant::now();
        if let Some(v) = self.tasas.get_mut(&clave) {
            return v.incrementar(ventana, ahora) as i64;
        }
        if self.tasas.len() >= MAX_ENTRADAS_TASA {
            self.tasas.retain(|_, v| !v.expirada(ahora));
            if self.tasas.len() >= MAX_ENTRADAS_TASA {
                if let Some(k) = self
                    .tasas
                    .iter()
                    .min_by_key(|(_, v)| v.ultimo_uso)
                    .map(|(k, _)| k.clone())
                {
                    self.tasas.remove(&k);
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
                if let Some(k) = self
                    .baneos
                    .iter()
                    .min_by_key(|(_, exp)| **exp)
                    .map(|(k, _)| k.clone())
                {
                    self.baneos.remove(&k);
                }
            }
        }
        self.baneos.insert(ip, expira);
    }

    fn seleccionar_backend(&mut self, grupo: &str, csv: &str) -> String {
        let todos: Vec<&str> = csv
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if todos.is_empty() {
            return String::new();
        }
        let sanos: Vec<&str> = todos
            .iter()
            .copied()
            .filter(|b| self.salud.esta_sano(b))
            .collect();
        let candidatos = if sanos.is_empty() { &todos } else { &sanos };
        let contador = self.rr_contadores.entry(grupo.to_string()).or_insert(0);
        let elegido = candidatos[*contador % candidatos.len()];
        *contador = contador.wrapping_add(1);
        elegido.to_string()
    }
}

fn leer_texto_enrutador(caller: &Caller<'_, EstadoEnrutador>, ptr: i32) -> String {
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

fn escribir_texto_enrutador(caller: &mut Caller<'_, EstadoEnrutador>, s: &str) -> i32 {
    if s.is_empty() {
        return ADDR_EMPTY_STR;
    }
    let bytes = s.as_bytes();
    let total = (4 + bytes.len()) as i32;
    let Ok(alloc) = caller
        .get_export("__lux_alloc")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return ADDR_EMPTY_STR;
    };
    let Ok(ptr) = alloc.call(&mut *caller, total) else {
        return ADDR_EMPTY_STR;
    };
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return ADDR_EMPTY_STR;
    };
    let data = mem.data_mut(caller);
    let p = ptr as usize;
    if p + 4 + bytes.len() > data.len() {
        return ADDR_EMPTY_STR;
    }
    data[p..p + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
    data[p + 4..p + 4 + bytes.len()].copy_from_slice(bytes);
    ptr
}

struct EnrutadorWasm {
    store: Store<EstadoEnrutador>,
    memory: Memory,
    func_enrutar: TypedFunc<(i32, i32), i32>,
    func_alloc: TypedFunc<i32, i32>,
    heap_base: u32,
}

impl EnrutadorWasm {
    fn nuevo(
        wasm_bytes: &[u8],
        nombre_fn: &str,
        memoria_estatica: &[u8],
        salud: Arc<SaludBackends>,
        control: Arc<ControlEnrutador>,
    ) -> Result<Self, String> {
        if wasm_bytes.is_empty() {
            return Err("No hay bytecode WASM cargado para inicializar el enrutador".to_string());
        }

        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm_bytes)
            .map_err(|e| format!("Error cargando bytecode para enrutador: {}", e))?;

        let limites = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORIA_ENRUTADOR_BYTES)
            .instances(1)
            .tables(1)
            .memories(1)
            .build();

        let mut store = Store::new(
            &engine,
            EstadoEnrutador {
                limites,
                error_sandbox: None,
                bytes_log_paquete: 0,
                sni_actual: String::new(),
                rr_contadores: HashMap::new(),
                salud,
                control,
                tasas: HashMap::new(),
                baneos: HashMap::new(),
            },
        );
        store.limiter(|st| &mut st.limites);
        store
            .set_fuel(MAX_COMBUSTIBLE_ENRUTADOR)
            .map_err(|e| format!("Error configurando combustible del enrutador: {}", e))?;

        let mut linker = <Linker<EstadoEnrutador>>::new(&engine);

        for imp in module.imports() {
            let mod_name = imp.module();
            let field_name = imp.name();
            if let ExternType::Func(func_ty) = imp.ty() {
                if mod_name == "wasi_snapshot_preview1" && field_name == "fd_write" {
                    linker
                        .func_wrap(
                            "wasi_snapshot_preview1",
                            "fd_write",
                            |mut caller: Caller<'_, EstadoEnrutador>,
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
                        .map_err(|e| format!("Error enlazando consola del enrutador: {}", e))?;
                } else if mod_name == "lux" && field_name == "enrutador_sni" {
                    linker
                        .func_wrap(
                            "lux",
                            "enrutador_sni",
                            |mut caller: Caller<'_, EstadoEnrutador>| -> i32 {
                                let sni = caller.data().sni_actual.clone();
                                escribir_texto_enrutador(&mut caller, &sni)
                            },
                        )
                        .map_err(|e| format!("Error enlazando enrutador_sni: {}", e))?;
                } else if mod_name == "lux" && field_name == "enrutador_balancear" {
                    linker
                        .func_wrap(
                            "lux",
                            "enrutador_balancear",
                            |mut caller: Caller<'_, EstadoEnrutador>,
                             grupo_ptr: i32,
                             csv_ptr: i32|
                             -> i32 {
                                let grupo = leer_texto_enrutador(&caller, grupo_ptr);
                                let csv = leer_texto_enrutador(&caller, csv_ptr);
                                let elegido = caller.data_mut().seleccionar_backend(&grupo, &csv);
                                escribir_texto_enrutador(&mut caller, &elegido)
                            },
                        )
                        .map_err(|e| format!("Error enlazando enrutador_balancear: {}", e))?;
                } else if mod_name == "lux" && field_name == "enrutador_sano" {
                    linker
                        .func_wrap(
                            "lux",
                            "enrutador_sano",
                            |caller: Caller<'_, EstadoEnrutador>, dest_ptr: i32| -> i32 {
                                let dest = leer_texto_enrutador(&caller, dest_ptr);
                                if caller.data().salud.esta_sano(&dest) {
                                    1
                                } else {
                                    0
                                }
                            },
                        )
                        .map_err(|e| format!("Error enlazando enrutador_sano: {}", e))?;
                } else if mod_name == "lux" && field_name == "enrutador_detener" {
                    linker
                        .func_wrap(
                            "lux",
                            "enrutador_detener",
                            |caller: Caller<'_, EstadoEnrutador>| {
                                caller.data().control.detener.store(true, Ordering::SeqCst);
                            },
                        )
                        .map_err(|e| format!("Error enlazando enrutador_detener: {}", e))?;
                } else if mod_name == "lux" && field_name == "firewall_contar" {
                    linker
                        .func_wrap(
                            "lux",
                            "firewall_contar",
                            |mut caller: Caller<'_, EstadoEnrutador>,
                             clave_ptr: i32,
                             ventana_ms: i64|
                             -> i64 {
                                let clave = leer_texto_enrutador(&caller, clave_ptr);
                                caller.data_mut().contar_tasa(clave, ventana_ms)
                            },
                        )
                        .map_err(|e| {
                            format!("Error enlazando firewall_contar en enrutador: {}", e)
                        })?;
                } else if mod_name == "lux" && field_name == "firewall_banear" {
                    linker
                        .func_wrap(
                            "lux",
                            "firewall_banear",
                            |mut caller: Caller<'_, EstadoEnrutador>,
                             ip_ptr: i32,
                             duracion_ms: i64| {
                                let ip = leer_texto_enrutador(&caller, ip_ptr);
                                caller.data_mut().banear_ip(ip, duracion_ms);
                            },
                        )
                        .map_err(|e| {
                            format!("Error enlazando firewall_banear en enrutador: {}", e)
                        })?;
                } else {
                    let nombre_prohibido = format!("{}.{}", mod_name, field_name);
                    linker
                        .func_new(
                            mod_name,
                            field_name,
                            func_ty.clone(),
                            move |mut caller: Caller<'_, EstadoEnrutador>,
                                  _params: &[Val],
                                  _results: &mut [Val]| {
                                caller.data_mut().error_sandbox = Some(format!(
                                    "llamada prohibida a '{}' dentro del enrutador",
                                    nombre_prohibido
                                ));
                                let _ = caller.as_context_mut().set_fuel(0);
                                Ok(())
                            },
                        )
                        .map_err(|e| {
                            format!(
                                "Error aislando import '{}.{}' en enrutador: {}",
                                mod_name, field_name, e
                            )
                        })?;
                }
            }
        }

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| format!("Error instanciando enrutador WASM: {}", e))?;

        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| "El módulo WASM del enrutador no exporta 'memory'".to_string())?;

        let func_alloc = instance
            .get_typed_func::<i32, i32>(&store, "__lux_alloc")
            .map_err(|e| format!("El módulo del enrutador no exporta '__lux_alloc': {}", e))?;

        let func_enrutar = instance
            .get_typed_func::<(i32, i32), i32>(&store, nombre_fn)
            .map_err(|e| {
                format!(
                    "La función enrutadora '{}' no existe o no tiene firma '(texto, texto) -> texto': {}",
                    nombre_fn, e
                )
            })?;

        if !memoria_estatica.is_empty() {
            let actual = memory.data(&store).len();
            if memoria_estatica.len() > actual {
                let faltan = memoria_estatica.len() - actual;
                let paginas = faltan.div_ceil(65536);
                memory.grow(&mut store, paginas as u64).map_err(|e| {
                    format!("Error reservando memoria estática del enrutador: {}", e)
                })?;
            }
            let dest = memory.data_mut(&mut store);
            dest[..memoria_estatica.len()].copy_from_slice(memoria_estatica);
        }

        let heap_base = if memoria_estatica.len() >= 256 {
            memoria_estatica.len() as u32
        } else {
            16384
        };

        Ok(Self {
            store,
            memory,
            func_enrutar,
            func_alloc,
            heap_base,
        })
    }

    fn esta_baneada(&mut self, ip: &str) -> bool {
        let ahora = Instant::now();
        let baneos = &mut self.store.data_mut().baneos;
        if let Some(&expira) = baneos.get(ip) {
            if ahora < expira {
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
            .map_err(|e| format!("error reservando memoria en enrutador: {}", e))?;
        let data = self.memory.data_mut(&mut self.store);
        let p = ptr as usize;
        if p + 4 + bytes.len() > data.len() {
            return Err("memoria insuficiente en enrutador".to_string());
        }
        data[p..p + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        data[p + 4..p + 4 + bytes.len()].copy_from_slice(bytes);
        Ok(ptr)
    }

    fn leer_texto_ptr(&self, ptr: i32) -> String {
        let data = self.memory.data(&self.store);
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

    fn hubo_error_lux(&self) -> bool {
        let data = self.memory.data(&self.store);
        let off = ADDR_ERR_FLAG as usize;
        if off + 4 > data.len() {
            return true;
        }
        i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) != 0
    }

    /// Evalúa la función enrutadora en microsegundos. Fail-closed: ante error devuelve None.
    fn evaluar(&mut self, ip: &str, payload: &str, sni: Option<String>) -> Option<String> {
        let t0 = Instant::now();
        self.reiniciar_arena();
        {
            let st = self.store.data_mut();
            st.error_sandbox = None;
            st.bytes_log_paquete = 0;
            st.sni_actual = sni.unwrap_or_default();
        }

        if self.store.set_fuel(MAX_COMBUSTIBLE_ENRUTADOR).is_err() {
            return None;
        }
        let ip_ptr = self.escribir_texto(ip).ok()?;
        let payload_ptr = self.escribir_texto(payload).ok()?;

        let res = self
            .func_enrutar
            .call(&mut self.store, (ip_ptr, payload_ptr));
        let dur_us = t0.elapsed().as_micros() as u64;
        {
            let ctrl = &self.store.data().control;
            ctrl.ultimo_us.store(dur_us, Ordering::Relaxed);
            ctrl.total_us.fetch_add(dur_us, Ordering::Relaxed);
            ctrl.evaluaciones.fetch_add(1, Ordering::Relaxed);
        }

        if self.store.data().error_sandbox.is_some() || self.hubo_error_lux() {
            return None;
        }

        match res {
            Ok(ret_ptr) => {
                let destino = self.leer_texto_ptr(ret_ptr).trim().to_string();
                if destino.is_empty() {
                    None
                } else {
                    Some(destino)
                }
            }
            Err(_) => None,
        }
    }
}

pub struct ConfigEnrutador {
    pub srv_id: i64,
    pub nombre_fn: String,
    pub max_conexiones: i64,
    pub wasm_bytes: Vec<u8>,
    pub memoria_estatica: Vec<u8>,
    pub destinos_red: Vec<String>,
    pub enrutadores: crate::ejecutor::EnrutadoresRed,
    pub senal_recarga: Option<Arc<AtomicBool>>,
}

fn conectar_backend(destino: &str) -> Result<TcpStream, String> {
    let addrs: Vec<std::net::SocketAddr> = destino
        .to_socket_addrs()
        .map_err(|e| format!("error resolviendo backend '{}': {}", destino, e))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("backend '{}' sin direcciones", destino));
    }
    let mut ultimo_err = String::new();
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            Ok(s) => return Ok(s),
            Err(e) => ultimo_err = e.to_string(),
        }
    }
    Err(format!("error conectando a '{}': {}", destino, ultimo_err))
}

fn puentear_tcp(
    cliente: TcpStream,
    destino: String,
    salud: Arc<SaludBackends>,
    control: Arc<ControlEnrutador>,
    _guardia: GuardiaActiva,
) {
    let backend = match conectar_backend(&destino) {
        Ok(b) => {
            salud.registrar_exito(&destino);
            b
        }
        Err(_) => {
            salud.registrar_fallo(&destino);
            control.errores_backend.fetch_add(1, Ordering::Relaxed);
            drop(cliente);
            return;
        }
    };

    let _ = cliente.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = cliente.set_write_timeout(Some(Duration::from_secs(60)));
    let _ = backend.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = backend.set_write_timeout(Some(Duration::from_secs(60)));
    let _ = cliente.set_nodelay(true);
    let _ = backend.set_nodelay(true);

    let (Ok(mut cli_r), Ok(mut back_w)) = (cliente.try_clone(), backend.try_clone()) else {
        control.errores_backend.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let mut back_r = backend;
    let mut cli_w = cliente;

    let ctrl_env = Arc::clone(&control);
    let t_c2b = thread::spawn(move || {
        let n = std::io::copy(&mut cli_r, &mut back_w).unwrap_or(0);
        let _ = back_w.shutdown(Shutdown::Write);
        ctrl_env.bytes_enviados.fetch_add(n, Ordering::Relaxed);
    });

    let n_rec = std::io::copy(&mut back_r, &mut cli_w).unwrap_or(0);
    let _ = cli_w.shutdown(Shutdown::Write);
    control.bytes_recibidos.fetch_add(n_rec, Ordering::Relaxed);
    let _ = t_c2b.join();
}

pub fn ejecutar_enrutador(
    cfg: ConfigEnrutador,
    mut extraido: ServidorEnrutadorExtraido,
) -> (ServidorEnrutadorExtraido, Result<bool, String>) {
    let max_conexiones = if cfg.max_conexiones <= 0 {
        256
    } else {
        (cfg.max_conexiones as usize).clamp(1, MAX_CONEXIONES_TOPE)
    };

    let salud = Arc::new(SaludBackends::default());
    let control = Arc::new(ControlEnrutador::nuevo(cfg.nombre_fn.clone()));

    let mut enrutador = match EnrutadorWasm::nuevo(
        &cfg.wasm_bytes,
        &cfg.nombre_fn,
        &cfg.memoria_estatica,
        Arc::clone(&salud),
        Arc::clone(&control),
    ) {
        Ok(e) => e,
        Err(err) => return (extraido, Err(err)),
    };

    if let Ok(mut mapa) = cfg.enrutadores.lock() {
        mapa.insert(cfg.srv_id, Arc::clone(&control));
    }

    let _ = extraido.listener.set_nonblocking(true);
    let mut detenido_por_recarga = false;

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

                // Nivel 0: Fast-Path de baneos (firewall v2.6 o propio enrutador) antes de peek
                let baneada_fw = extraido
                    .filtro
                    .as_mut()
                    .map(|f| f.esta_baneada(&peer_ip))
                    .unwrap_or(false);
                if baneada_fw || enrutador.esta_baneada(&peer_ip) {
                    control.bloqueadas.fetch_add(1, Ordering::Relaxed);
                    drop(stream);
                    continue;
                }

                // Tope de túneles simultáneos
                if control.activas.load(Ordering::Relaxed) >= max_conexiones {
                    control.rechazadas_limite.fetch_add(1, Ordering::Relaxed);
                    drop(stream);
                    continue;
                }

                // Peek único de 2 KB sin consumir del buffer del kernel
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let n = stream.peek(&mut buf).unwrap_or(0);
                let raw = &buf[..n];
                let payload = String::from_utf8_lossy(raw);
                let sni = extraer_sni_client_hello(raw);

                // Nivel 1: Firewall v2.6 adjunto
                if let Some(ref mut fw) = extraido.filtro {
                    if !fw.evaluar(&peer_ip, &payload) {
                        control.bloqueadas.fetch_add(1, Ordering::Relaxed);
                        drop(stream);
                        continue;
                    }
                }

                // Nivel 2: Decisión de enrutamiento en bytecode WASM
                let Some(destino) = enrutador.evaluar(&peer_ip, &payload, sni) else {
                    control.bloqueadas.fetch_add(1, Ordering::Relaxed);
                    drop(stream);
                    continue;
                };

                // Nivel 3: Protección SSRF por capacidades (`pide red`)
                if validar_destino_tcp(&destino, &cfg.destinos_red).is_err() {
                    control.bloqueadas.fetch_add(1, Ordering::Relaxed);
                    drop(stream);
                    continue;
                }

                control.enrutadas.fetch_add(1, Ordering::Relaxed);
                control.activas.fetch_add(1, Ordering::Relaxed);
                let guardia = GuardiaActiva(Arc::clone(&control));
                let salud_t = Arc::clone(&salud);
                let ctrl_t = Arc::clone(&control);
                thread::spawn(move || {
                    puentear_tcp(stream, destino, salud_t, ctrl_t, guardia);
                });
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

    // Esperar brevemente a que drenen los túneles activos
    let inicio_drenaje = Instant::now();
    while control.activas.load(Ordering::Relaxed) > 0
        && inicio_drenaje.elapsed() < Duration::from_secs(2)
    {
        thread::sleep(Duration::from_millis(10));
    }

    control.activo.store(false, Ordering::Relaxed);
    (extraido, Ok(detenido_por_recarga))
}

#[cfg(test)]
mod tests {
    use super::extraer_sni_client_hello;
    use crate::{cargador, codegen, ejecutor, verificador};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    fn puerto_libre() -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind puerto libre");
        l.local_addr().unwrap().port()
    }

    /// Inicia un mini backend HTTP/TCP en Rust que responde con `etiqueta` y se cierra con `parar`.
    fn iniciar_backend_eco(
        etiqueta: &'static str,
    ) -> (u16, Arc<AtomicBool>, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind backend");
        let puerto = listener.local_addr().unwrap().port();
        let _ = listener.set_nonblocking(true);
        let parar = Arc::new(AtomicBool::new(false));
        let parar_h = Arc::clone(&parar);

        let h = thread::spawn(move || {
            while !parar_h.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 1024];
                        let _ = s.read(&mut buf);
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            etiqueta.len(),
                            etiqueta
                        );
                        let _ = s.write_all(resp.as_bytes());
                        let _ = s.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (puerto, parar, h)
    }

    fn enviar_bytes_crudos(puerto: u16, datos: &[u8]) -> String {
        let inicio = Instant::now();
        let mut stream = loop {
            match TcpStream::connect(("127.0.0.1", puerto)) {
                Ok(s) => break s,
                Err(_) if inicio.elapsed() < Duration::from_secs(3) => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(e) => panic!("no se pudo conectar al puerto {}: {}", puerto, e),
            }
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.write_all(datos);
        let _ = stream.flush();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn construir_client_hello_sni(host: &str) -> Vec<u8> {
        let host_b = host.as_bytes();
        // Extensión SNI: type(2) + len(2) + list_len(2) + name_type(1) + name_len(2) + host
        let mut ext_sni = Vec::new();
        let sni_data_len = (2 + 1 + 2 + host_b.len()) as u16;
        ext_sni.extend_from_slice(&0x0000u16.to_be_bytes());
        ext_sni.extend_from_slice(&sni_data_len.to_be_bytes());
        ext_sni.extend_from_slice(&((1 + 2 + host_b.len()) as u16).to_be_bytes());
        ext_sni.push(0x00);
        ext_sni.extend_from_slice(&(host_b.len() as u16).to_be_bytes());
        ext_sni.extend_from_slice(host_b);

        let mut body = Vec::new();
        body.extend_from_slice(&[0x03, 0x03]); // TLS 1.2
        body.extend_from_slice(&[0u8; 32]); // random
        body.push(0); // session_id len
        body.extend_from_slice(&2u16.to_be_bytes()); // cipher_suites len
        body.extend_from_slice(&[0x13, 0x01]); // TLS_AES_128_GCM_SHA256
        body.push(1); // compression_methods len
        body.push(0); // null compression
        body.extend_from_slice(&(ext_sni.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext_sni);

        let mut hs = Vec::new();
        hs.push(0x01); // ClientHello
        let hs_len = body.len() as u32;
        hs.push(((hs_len >> 16) & 0xff) as u8);
        hs.push(((hs_len >> 8) & 0xff) as u8);
        hs.push((hs_len & 0xff) as u8);
        hs.extend_from_slice(&body);

        let mut rec = Vec::new();
        rec.extend_from_slice(&[0x16, 0x03, 0x01]); // Handshake, TLS 1.0 record
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        rec
    }

    #[test]
    fn test_v28_enrutamiento_l7_por_ruta_y_bloqueo() {
        let (p_a, parar_a, ha) = iniciar_backend_eco("BACKEND_A");
        let (p_b, parar_b, hb) = iniciar_backend_eco("BACKEND_B");
        let p_edge = puerto_libre();

        let codigo = format!(
            r#"
pide red "127.0.0.1:{p_edge}"
pide red "127.0.0.1:{p_a}"
pide red "127.0.0.1:{p_b}"
funcion router(ip: texto, payload: texto) -> texto {{
    si empieza_con(payload, "GET /parar") {{
        enrutador_detener()
        retorna ""
    }}
    si empieza_con(payload, "GET /a") {{
        retorna "127.0.0.1:{p_a}"
    }}
    si empieza_con(payload, "GET /b") {{
        retorna "127.0.0.1:{p_b}"
    }}
    retorna ""
}}

sea srv = tcp_escuchar("127.0.0.1:{p_edge}")
red_enrutar_con(srv, router, 32)
sea st = red_enrutador_estadisticas(srv)
afirmar_igual(st["enrutadas"], "2")
afirmar_igual(st["bloqueadas"], "2")
tcp_cerrar(srv)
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

        let ra = enviar_bytes_crudos(p_edge, b"GET /a HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(ra.contains("BACKEND_A"), "esperaba BACKEND_A: {}", ra);

        let rb = enviar_bytes_crudos(p_edge, b"GET /b HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(rb.contains("BACKEND_B"), "esperaba BACKEND_B: {}", rb);

        let r_blk = enviar_bytes_crudos(p_edge, b"GET /oculto HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(
            r_blk.is_empty(),
            "ruta no autorizada debía cortarse: {:?}",
            r_blk
        );

        let _ = enviar_bytes_crudos(p_edge, b"GET /parar HTTP/1.1\r\nHost: x\r\n\r\n");

        hilo.join().expect("hilo router").expect("router ok");
        parar_a.store(true, Ordering::Relaxed);
        parar_b.store(true, Ordering::Relaxed);
        let _ = ha.join();
        let _ = hb.join();
    }

    #[test]
    fn test_v28_balanceador_round_robin() {
        let (p1, parar1, h1) = iniciar_backend_eco("NODO_1");
        let (p2, parar2, h2) = iniciar_backend_eco("NODO_2");
        let p_edge = puerto_libre();

        let codigo = format!(
            r#"
pide red "127.0.0.1:{p_edge}"
pide red "127.0.0.1:{p1}"
pide red "127.0.0.1:{p2}"
funcion router_rr(ip: texto, payload: texto) -> texto {{
    si empieza_con(payload, "GET /parar") {{
        enrutador_detener()
        retorna ""
    }}
    retorna enrutador_balancear("api", "127.0.0.1:{p1},127.0.0.1:{p2}")
}}

sea srv = tcp_escuchar("127.0.0.1:{p_edge}")
red_enrutar_con(srv, router_rr, 32)
tcp_cerrar(srv)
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

        let r1 = enviar_bytes_crudos(p_edge, b"GET /api HTTP/1.1\r\nHost: x\r\n\r\n");
        let r2 = enviar_bytes_crudos(p_edge, b"GET /api HTTP/1.1\r\nHost: x\r\n\r\n");
        let r3 = enviar_bytes_crudos(p_edge, b"GET /api HTTP/1.1\r\nHost: x\r\n\r\n");
        let r4 = enviar_bytes_crudos(p_edge, b"GET /api HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(r1.contains("NODO_1"), "r1: {}", r1);
        assert!(r2.contains("NODO_2"), "r2: {}", r2);
        assert!(r3.contains("NODO_1"), "r3: {}", r3);
        assert!(r4.contains("NODO_2"), "r4: {}", r4);

        let _ = enviar_bytes_crudos(p_edge, b"GET /parar HTTP/1.1\r\nHost: x\r\n\r\n");
        hilo.join().expect("hilo router").expect("router ok");
        parar1.store(true, Ordering::Relaxed);
        parar2.store(true, Ordering::Relaxed);
        let _ = h1.join();
        let _ = h2.join();
    }

    #[test]
    fn test_v28_circuit_breaker_pasivo_evita_backend_caido() {
        let p_muerto = puerto_libre(); // puerto cerrado sin listener
        let (p_vivo, parar_v, hv) = iniciar_backend_eco("NODO_SANO");
        let p_edge = puerto_libre();

        let codigo = format!(
            r#"
pide red "127.0.0.1:{p_edge}"
pide red "127.0.0.1:{p_muerto}"
pide red "127.0.0.1:{p_vivo}"
funcion router_cb(ip: texto, payload: texto) -> texto {{
    si empieza_con(payload, "GET /parar") {{
        enrutador_detener()
        retorna ""
    }}
    retorna enrutador_balancear("pool", "127.0.0.1:{p_muerto},127.0.0.1:{p_vivo}")
}}

sea srv = tcp_escuchar("127.0.0.1:{p_edge}")
red_enrutar_con(srv, router_cb, 32)
sea st = red_enrutador_estadisticas(srv)
afirmar_igual(st["errores_backend"], "2")
tcp_cerrar(srv)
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

        // 1 -> muerto (fallo 1), 2 -> vivo, 3 -> muerto (fallo 2 -> abre circuito)
        let f1 = enviar_bytes_crudos(p_edge, b"GET /1 HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(f1.is_empty(), "1er intento al muerto debía fallar");
        let ok1 = enviar_bytes_crudos(p_edge, b"GET /2 HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(ok1.contains("NODO_SANO"), "2do intento al sano: {}", ok1);
        let f2 = enviar_bytes_crudos(p_edge, b"GET /3 HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(f2.is_empty(), "3er intento al muerto debía abrir circuito");

        // Pequeño respiro y luego 3 peticiones consecutivas: TODAS deben ir al NODO_SANO
        thread::sleep(Duration::from_millis(30));
        for _ in 0..3 {
            let r = enviar_bytes_crudos(p_edge, b"GET /ok HTTP/1.1\r\nHost: x\r\n\r\n");
            assert!(
                r.contains("NODO_SANO"),
                "con circuito abierto todo debía ir a NODO_SANO: {:?}",
                r
            );
        }

        let _ = enviar_bytes_crudos(p_edge, b"GET /parar HTTP/1.1\r\nHost: x\r\n\r\n");
        hilo.join().expect("hilo router").expect("router ok");
        parar_v.store(true, Ordering::Relaxed);
        let _ = hv.join();
    }

    #[test]
    fn test_v28_proteccion_ssrf_bloquea_destino_no_declarado() {
        let (p_prohibido, parar_p, hp) = iniciar_backend_eco("SECRETO_INTERNO");
        let p_edge = puerto_libre();

        // Atención: pide red SOLO autoriza p_edge, NO p_prohibido
        let codigo = format!(
            r#"
pide red "127.0.0.1:{p_edge}"

funcion router_ssrf(ip: texto, payload: texto) -> texto {{
    si empieza_con(payload, "GET /parar") {{
        enrutador_detener()
        retorna ""
    }}
    retorna "127.0.0.1:{p_prohibido}"
}}

sea srv = tcp_escuchar("127.0.0.1:{p_edge}")
red_enrutar_con(srv, router_ssrf, 16)
sea st = red_enrutador_estadisticas(srv)
afirmar_igual(st["enrutadas"], "0")
afirmar_igual(st["bloqueadas"], "2")
tcp_cerrar(srv)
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

        let r = enviar_bytes_crudos(p_edge, b"GET /robar HTTP/1.1\r\nHost: x\r\n\r\n");
        assert!(
            r.is_empty(),
            "SSRF debía ser bloqueado por capacidades: {:?}",
            r
        );

        let _ = enviar_bytes_crudos(p_edge, b"GET /parar HTTP/1.1\r\nHost: x\r\n\r\n");
        hilo.join().expect("hilo router").expect("router ok");
        parar_p.store(true, Ordering::Relaxed);
        let _ = hp.join();
    }

    #[test]
    fn test_v28_enrutamiento_sni_tls_passthrough_y_firewall_v26() {
        let ch = construir_client_hello_sni("ws.lux.local");
        assert_eq!(
            extraer_sni_client_hello(&ch).as_deref(),
            Some("ws.lux.local")
        );

        let (p_tls_back, parar_b, hb) = iniciar_backend_eco("TLS_BACKEND_OK");
        let p_edge = puerto_libre();

        let codigo = format!(
            r#"
pide red "127.0.0.1:{p_edge}"
pide red "127.0.0.1:{p_tls_back}"
funcion fw(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "../") {{
        retorna falso
    }}
    retorna verdadero
}}

funcion router_sni(ip: texto, payload: texto) -> texto {{
    si empieza_con(payload, "GET /parar") {{
        enrutador_detener()
        retorna ""
    }}
    si enrutador_sni() == "ws.lux.local" {{
        retorna "127.0.0.1:{p_tls_back}"
    }}
    retorna ""
}}

sea srv = tcp_escuchar("127.0.0.1:{p_edge}")
red_filtrar_con(srv, fw)
red_enrutar_con(srv, router_sni, 16)
sea st = red_enrutador_estadisticas(srv)
sea fw_st = red_filtro_estadisticas(srv)
afirmar_igual(st["enrutadas"], "1")
afirmar_igual(fw_st["bloqueadas"], "1")
tcp_cerrar(srv)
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

        // 1. Ataque bloqueado por el firewall v2.6 antes del enrutador
        let r_atk = enviar_bytes_crudos(p_edge, b"GET /../../etc/passwd HTTP/1.1\r\n\r\n");
        assert!(
            r_atk.is_empty(),
            "firewall v2.6 debía bloquear antes de enrutar"
        );

        // 2. TLS ClientHello con SNI "ws.lux.local" -> enrutado al backend en passthrough
        let r_sni = enviar_bytes_crudos(p_edge, &ch);
        assert!(
            r_sni.contains("TLS_BACKEND_OK"),
            "SNI debía enrutar: {:?}",
            r_sni
        );

        // 3. Parada limpia
        let _ = enviar_bytes_crudos(p_edge, b"GET /parar HTTP/1.1\r\nHost: x\r\n\r\n");
        hilo.join().expect("hilo router").expect("router ok");
        parar_b.store(true, Ordering::Relaxed);
        let _ = hb.join();
    }

    #[test]
    fn test_v28_verificador_rechaza_firma_enrutador_invalida() {
        let codigo = r#"
pide red "127.0.0.1:0"

funcion mal_router(ip: texto) -> entero {
    retorna 1
}

sea srv = tcp_escuchar("127.0.0.1:0")
red_enrutar_con(srv, mal_router, 32)
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).expect("parsear");
        let err = verificador::verificar(&prog).expect_err("debía rechazar firma inválida");
        assert!(
            err.contains("(texto, texto) -> texto"),
            "error inesperado: {}",
            err
        );
    }
}
