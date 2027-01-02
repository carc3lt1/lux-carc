use std::collections::HashMap;
use std::time::{Duration, Instant};

const DEFAULT_KV_MAX_ENTRADAS: usize = 16_384;
const DEFAULT_KV_MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHE_HTTP_ENTRADAS: usize = 65_536;
const MAX_CACHE_HTTP_BYTES: usize = 256 * 1024 * 1024;

struct EntradaKv {
    valor: String,
    expira: Option<Instant>,
    ultimo_acceso: u64,
    bytes: usize,
}

pub struct MotorKv {
    entradas: HashMap<String, EntradaKv>,
    max_entradas: usize,
    max_bytes: usize,
    bytes_usados: usize,
    reloj: u64,
    hits: u64,
    misses: u64,
    expiradas: u64,
    evicciones: u64,
}

impl Default for MotorKv {
    fn default() -> Self {
        Self::con_limites(DEFAULT_KV_MAX_ENTRADAS, DEFAULT_KV_MAX_BYTES)
    }
}

impl MotorKv {
    pub fn con_limites(max_entradas: usize, max_bytes: usize) -> Self {
        Self {
            entradas: HashMap::new(),
            max_entradas: max_entradas.max(1),
            max_bytes: max_bytes.max(1024),
            bytes_usados: 0,
            reloj: 0,
            hits: 0,
            misses: 0,
            expiradas: 0,
            evicciones: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        self.reloj = self.reloj.wrapping_add(1);
        self.reloj
    }

    fn purgar_expiradas(&mut self, ahora: Instant) {
        let mut eliminadas = 0u64;
        let mut bytes_libres = 0usize;
        self.entradas.retain(|_, e| {
            if matches!(e.expira, Some(exp) if ahora >= exp) {
                eliminadas += 1;
                bytes_libres = bytes_libres.saturating_add(e.bytes);
                false
            } else {
                true
            }
        });
        if eliminadas > 0 {
            self.expiradas = self.expiradas.saturating_add(eliminadas);
            self.bytes_usados = self.bytes_usados.saturating_sub(bytes_libres);
        }
    }

    fn liberar_espacio(&mut self, bytes_necesarios: usize, ahora: Instant) {
        if self.entradas.len() >= self.max_entradas
            || self.bytes_usados.saturating_add(bytes_necesarios) > self.max_bytes
        {
            self.purgar_expiradas(ahora);
        }
        while !self.entradas.is_empty()
            && (self.entradas.len() >= self.max_entradas
                || self.bytes_usados.saturating_add(bytes_necesarios) > self.max_bytes)
        {
            let lru_key = self
                .entradas
                .iter()
                .min_by_key(|(_, e)| e.ultimo_acceso)
                .map(|(k, _)| k.clone());
            let Some(k) = lru_key else {
                break;
            };
            if let Some(prev) = self.entradas.remove(&k) {
                self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                self.evicciones = self.evicciones.saturating_add(1);
            }
        }
    }

    fn insertar_interno(
        &mut self,
        clave: &str,
        valor: String,
        expira: Option<Instant>,
        ahora: Instant,
    ) {
        let bytes = clave.len().saturating_add(valor.len());
        if let Some(prev) = self.entradas.remove(clave) {
            self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
        }
        if bytes > self.max_bytes {
            return;
        }
        self.liberar_espacio(bytes, ahora);
        let t = self.tick();
        self.bytes_usados = self.bytes_usados.saturating_add(bytes);
        self.entradas.insert(
            clave.to_string(),
            EntradaKv {
                valor,
                expira,
                ultimo_acceso: t,
                bytes,
            },
        );
    }

    pub fn poner(&mut self, clave: &str, valor: &str, ttl_ms: i64) {
        let ahora = Instant::now();
        let expira = if ttl_ms > 0 {
            Some(ahora + Duration::from_millis(ttl_ms as u64))
        } else {
            None
        };
        self.insertar_interno(clave, valor.to_string(), expira, ahora);
    }

    pub fn obtener(&mut self, clave: &str) -> Option<String> {
        let ahora = Instant::now();
        if let Some(e) = self.entradas.get(clave) {
            if matches!(e.expira, Some(exp) if ahora >= exp) {
                if let Some(prev) = self.entradas.remove(clave) {
                    self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                }
                self.expiradas = self.expiradas.saturating_add(1);
                self.misses = self.misses.saturating_add(1);
                return None;
            }
        } else {
            self.misses = self.misses.saturating_add(1);
            return None;
        }

        let t = self.tick();
        if let Some(e) = self.entradas.get_mut(clave) {
            e.ultimo_acceso = t;
            self.hits = self.hits.saturating_add(1);
            return Some(e.valor.clone());
        }
        None
    }

    pub fn incrementar(&mut self, clave: &str, delta: i64, ttl_ms: i64) -> i64 {
        let ahora = Instant::now();
        let mut base: i64 = 0;
        let mut expira_prev: Option<Instant> = None;

        if let Some(e) = self.entradas.get(clave) {
            if matches!(e.expira, Some(exp) if ahora >= exp) {
                if let Some(prev) = self.entradas.remove(clave) {
                    self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                }
                self.expiradas = self.expiradas.saturating_add(1);
            } else {
                base = e.valor.trim().parse::<i64>().unwrap_or(0);
                expira_prev = e.expira;
            }
        }

        let nuevo = base.saturating_add(delta);
        let expira = if ttl_ms > 0 {
            Some(ahora + Duration::from_millis(ttl_ms as u64))
        } else {
            expira_prev
        };
        self.insertar_interno(clave, nuevo.to_string(), expira, ahora);
        nuevo
    }

    pub fn cas(&mut self, clave: &str, esperado: &str, nuevo: &str, ttl_ms: i64) -> bool {
        let ahora = Instant::now();
        let actual = if let Some(e) = self.entradas.get(clave) {
            if matches!(e.expira, Some(exp) if ahora >= exp) {
                if let Some(prev) = self.entradas.remove(clave) {
                    self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                }
                self.expiradas = self.expiradas.saturating_add(1);
                String::new()
            } else {
                e.valor.clone()
            }
        } else {
            String::new()
        };

        if actual != esperado {
            return false;
        }
        let expira = if ttl_ms > 0 {
            Some(ahora + Duration::from_millis(ttl_ms as u64))
        } else {
            None
        };
        self.insertar_interno(clave, nuevo.to_string(), expira, ahora);
        true
    }

    pub fn borrar(&mut self, clave: &str) -> bool {
        let ahora = Instant::now();
        if let Some(prev) = self.entradas.remove(clave) {
            self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
            if matches!(prev.expira, Some(exp) if ahora >= exp) {
                self.expiradas = self.expiradas.saturating_add(1);
                return false;
            }
            return true;
        }
        false
    }

    pub fn estadisticas(&self) -> Vec<(String, String)> {
        vec![
            ("entradas".to_string(), self.entradas.len().to_string()),
            ("bytes_usados".to_string(), self.bytes_usados.to_string()),
            ("hits".to_string(), self.hits.to_string()),
            ("misses".to_string(), self.misses.to_string()),
            ("expiradas".to_string(), self.expiradas.to_string()),
            ("evicciones".to_string(), self.evicciones.to_string()),
        ]
    }
}

/// Construye la clave canónica de caché HTTP solo para métodos seguros (`GET` y `HEAD`).
pub fn clave_cache_http(metodo: &str, ruta: &str, consulta: &str) -> Option<String> {
    let m = metodo.to_ascii_uppercase();
    if m != "GET" && m != "HEAD" {
        return None;
    }
    if consulta.is_empty() {
        Some(format!("{} {}", m, ruta))
    } else {
        Some(format!("{} {}?{}", m, ruta, consulta))
    }
}

fn texto_estado_http(codigo: i64) -> &'static str {
    match codigo {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

fn sanitizar_cabecera(s: &str) -> String {
    s.chars().filter(|&c| c != '\r' && c != '\n').collect()
}

/// Serializa una respuesta HTTP/1.1 lista para escribirse directo al socket en un HIT Zero-WASM.
pub fn serializar_respuesta_http_cache(
    estado: i64,
    cabeceras: &[(String, String)],
    cuerpo: &str,
    es_head: bool,
) -> Vec<u8> {
    let cuerpo_bytes = cuerpo.as_bytes();
    let mut out = Vec::with_capacity(160 + cuerpo_bytes.len());
    let linea = format!("HTTP/1.1 {} {}\r\n", estado, texto_estado_http(estado));
    out.extend_from_slice(linea.as_bytes());

    let mut tiene_ct = false;
    for (k, v) in cabeceras {
        let k_low = k.to_ascii_lowercase();
        if k_low == "content-length" || k_low == "connection" || k_low == "x-lux-cache" {
            continue;
        }
        if k_low == "content-type" {
            tiene_ct = true;
        }
        let ks = sanitizar_cabecera(k);
        let vs = sanitizar_cabecera(v);
        out.extend_from_slice(ks.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(vs.as_bytes());
        out.extend_from_slice(b"\r\n");
    }

    if !tiene_ct {
        out.extend_from_slice(b"Content-Type: text/plain; charset=utf-8\r\n");
    }
    out.extend_from_slice(b"X-Lux-Cache: HIT\r\n");
    let cl = format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        cuerpo_bytes.len()
    );
    out.extend_from_slice(cl.as_bytes());
    if !es_head {
        out.extend_from_slice(cuerpo_bytes);
    }
    out
}

struct EntradaHttpCache {
    respuesta_hit: Vec<u8>,
    expira: Instant,
    ultimo_acceso: u64,
    bytes: usize,
}

pub struct CacheHttp {
    entradas: HashMap<String, EntradaHttpCache>,
    max_entradas: usize,
    max_bytes: usize,
    bytes_usados: usize,
    reloj: u64,
    hits: u64,
    misses: u64,
    evicciones: u64,
    invalidaciones: u64,
}

impl CacheHttp {
    pub fn nueva(max_entradas: i64, max_mb: i64) -> Self {
        let lim_ent = if max_entradas <= 0 {
            1024
        } else {
            (max_entradas as usize).clamp(1, MAX_CACHE_HTTP_ENTRADAS)
        };
        let lim_bytes = if max_mb <= 0 {
            16 * 1024 * 1024
        } else {
            ((max_mb as usize).saturating_mul(1024 * 1024)).clamp(64 * 1024, MAX_CACHE_HTTP_BYTES)
        };
        Self {
            entradas: HashMap::new(),
            max_entradas: lim_ent,
            max_bytes: lim_bytes,
            bytes_usados: 0,
            reloj: 0,
            hits: 0,
            misses: 0,
            evicciones: 0,
            invalidaciones: 0,
        }
    }

    fn tick(&mut self) -> u64 {
        self.reloj = self.reloj.wrapping_add(1);
        self.reloj
    }

    fn purgar_expiradas(&mut self, ahora: Instant) {
        let mut bytes_libres = 0usize;
        self.entradas.retain(|_, e| {
            if ahora >= e.expira {
                bytes_libres = bytes_libres.saturating_add(e.bytes);
                false
            } else {
                true
            }
        });
        self.bytes_usados = self.bytes_usados.saturating_sub(bytes_libres);
    }

    fn liberar_espacio(&mut self, bytes_necesarios: usize, ahora: Instant) {
        if self.entradas.len() >= self.max_entradas
            || self.bytes_usados.saturating_add(bytes_necesarios) > self.max_bytes
        {
            self.purgar_expiradas(ahora);
        }
        while !self.entradas.is_empty()
            && (self.entradas.len() >= self.max_entradas
                || self.bytes_usados.saturating_add(bytes_necesarios) > self.max_bytes)
        {
            let lru_key = self
                .entradas
                .iter()
                .min_by_key(|(_, e)| e.ultimo_acceso)
                .map(|(k, _)| k.clone());
            let Some(k) = lru_key else {
                break;
            };
            if let Some(prev) = self.entradas.remove(&k) {
                self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                self.evicciones = self.evicciones.saturating_add(1);
            }
        }
    }

    pub fn obtener(&mut self, clave: &str) -> Option<Vec<u8>> {
        let ahora = Instant::now();
        if let Some(e) = self.entradas.get(clave) {
            if ahora >= e.expira {
                if let Some(prev) = self.entradas.remove(clave) {
                    self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                }
                self.misses = self.misses.saturating_add(1);
                return None;
            }
        } else {
            self.misses = self.misses.saturating_add(1);
            return None;
        }

        let t = self.tick();
        if let Some(e) = self.entradas.get_mut(clave) {
            e.ultimo_acceso = t;
            self.hits = self.hits.saturating_add(1);
            return Some(e.respuesta_hit.clone());
        }
        None
    }

    pub fn guardar(&mut self, clave: String, respuesta_hit: Vec<u8>, ttl_ms: i64) {
        if ttl_ms <= 0 {
            return;
        }
        let ahora = Instant::now();
        let bytes = clave.len().saturating_add(respuesta_hit.len());
        if let Some(prev) = self.entradas.remove(&clave) {
            self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
        }
        if bytes > self.max_bytes {
            return;
        }
        self.liberar_espacio(bytes, ahora);
        let t = self.tick();
        self.bytes_usados = self.bytes_usados.saturating_add(bytes);
        self.entradas.insert(
            clave,
            EntradaHttpCache {
                respuesta_hit,
                expira: ahora + Duration::from_millis(ttl_ms as u64),
                ultimo_acceso: t,
                bytes,
            },
        );
    }

    pub fn invalidar_exacta(&mut self, ruta: &str) -> i64 {
        let mut eliminadas = 0i64;
        let candidatos = [
            ruta.to_string(),
            format!("GET {}", ruta),
            format!("HEAD {}", ruta),
        ];
        for c in candidatos {
            if let Some(prev) = self.entradas.remove(&c) {
                self.bytes_usados = self.bytes_usados.saturating_sub(prev.bytes);
                eliminadas += 1;
            }
        }
        self.invalidaciones = self.invalidaciones.saturating_add(eliminadas as u64);
        eliminadas
    }

    pub fn invalidar_prefijo(&mut self, prefijo: &str) -> i64 {
        let mut eliminadas = 0i64;
        let mut bytes_libres = 0usize;
        self.entradas.retain(|k, e| {
            let ruta_parte = k
                .strip_prefix("GET ")
                .or_else(|| k.strip_prefix("HEAD "))
                .unwrap_or(k.as_str());
            if prefijo.is_empty() || ruta_parte.starts_with(prefijo) || k.starts_with(prefijo) {
                eliminadas += 1;
                bytes_libres = bytes_libres.saturating_add(e.bytes);
                false
            } else {
                true
            }
        });
        self.bytes_usados = self.bytes_usados.saturating_sub(bytes_libres);
        self.invalidaciones = self.invalidaciones.saturating_add(eliminadas as u64);
        eliminadas
    }

    pub fn estadisticas(&self) -> Vec<(String, String)> {
        vec![
            ("activo".to_string(), "verdadero".to_string()),
            ("entradas".to_string(), self.entradas.len().to_string()),
            ("bytes_usados".to_string(), self.bytes_usados.to_string()),
            ("hits".to_string(), self.hits.to_string()),
            ("misses".to_string(), self.misses.to_string()),
            ("evicciones".to_string(), self.evicciones.to_string()),
            (
                "invalidaciones".to_string(),
                self.invalidaciones.to_string(),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::MotorKv;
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
                Err(_) if inicio.elapsed() < Duration::from_secs(10) => {
                    thread::sleep(Duration::from_millis(15));
                }
                Err(e) => panic!("no se pudo conectar al puerto {}: {}", puerto, e),
            }
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = stream.write_all(req.as_bytes());
        let _ = stream.flush();
        let mut buf = Vec::new();
        let _ = stream.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }

    #[test]
    fn test_v29_kv_ttl_expiracion_y_eviccion_lru() {
        let mut kv = MotorKv::con_limites(2, 4096);
        kv.poner("a", "1", 0);
        kv.poner("b", "2", 0);
        // Refrescar 'a' para que 'b' sea el menos usado recientemente
        assert_eq!(kv.obtener("a").as_deref(), Some("1"));
        kv.poner("c", "3", 0);
        assert_eq!(kv.obtener("b"), None, "'b' debía ser expulsado por LRU");
        assert_eq!(kv.obtener("a").as_deref(), Some("1"));
        assert_eq!(kv.obtener("c").as_deref(), Some("3"));

        // TTL corto
        kv.poner("efimera", "ok", 60);
        assert_eq!(kv.obtener("efimera").as_deref(), Some("ok"));
        thread::sleep(Duration::from_millis(85));
        assert_eq!(
            kv.obtener("efimera"),
            None,
            "clave expirada debía desaparecer"
        );
    }

    #[test]
    fn test_v29_kv_atomico_concurrente_entre_workers() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/contar" => {{
            sea n = kv_incrementar("hits_totales", 1, 60000)
            http_responder(id, 200, {{}}, a_texto(n))
        }}
        "/lock" => {{
            si kv_cas("job:unico", "", "adquirido", 60000) {{
                http_responder(id, 200, {{}}, "LOCK_OK")
            }} sino {{
                http_responder(id, 409, {{}}, "LOCK_OCUPADO")
            }}
        }}
        "/parar" => {{
            sea total = kv_obtener("hits_totales")
            http_responder(id, 200, {{}}, "total=" + total)
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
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

        let hilo = thread::spawn(move || {
            ejecutor::ejecutar_wasm_con_limites(
                &wasm,
                &caps,
                Vec::new(),
                ejecutor::LimitesEjecucion::default(),
            )
        });

        // 20 incrementos concurrentes en 4 workers -> exactamente 20 (cero race conditions)
        let mut hilos_inc = Vec::new();
        for _ in 0..20 {
            hilos_inc.push(thread::spawn(move || {
                enviar_http_crudo(puerto, "GET /contar HTTP/1.1\r\nHost: localhost\r\n\r\n")
            }));
        }
        for h in hilos_inc {
            let r = h.join().expect("inc");
            assert!(r.contains("200 OK"), "inc falló: {}", r);
        }

        // 10 intentos simultáneos de CAS lock -> exactamente 1 ganador (200) y 9 perdedores (409)
        let mut hilos_cas = Vec::new();
        for _ in 0..10 {
            hilos_cas.push(thread::spawn(move || {
                enviar_http_crudo(puerto, "GET /lock HTTP/1.1\r\nHost: localhost\r\n\r\n")
            }));
        }
        let mut ganadores = 0;
        let mut ocupados = 0;
        for h in hilos_cas {
            let r = h.join().expect("cas");
            if r.contains("LOCK_OK") {
                ganadores += 1;
            } else if r.contains("LOCK_OCUPADO") {
                ocupados += 1;
            }
        }
        assert_eq!(ganadores, 1, "solo 1 worker podía adquirir el lock CAS");
        assert_eq!(ocupados, 9, "los otros 9 debían recibir 409");

        let r_fin = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r_fin.contains("total=20"),
            "debía sumar exactamente 20: {}",
            r_fin
        );
        hilo.join().expect("hilo srv").expect("srv ok");
    }

    #[test]
    fn test_v29_http_cache_hit_miss_zero_wasm_e_invalidacion() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/catalogo" => {{
            sea ejec = kv_incrementar("wasm_ejecuciones", 1, 60000)
            http_responder_cache(
                srv,
                id,
                200,
                {{"Content-Type": "application/json"}},
                "{{\"calculo\":" + a_texto(ejec) + ",\"q\":\"" + req["consulta"] + "\"}}",
                10000
            )
        }}
        "/invalidar" => {{
            sea purgadas = cache_invalidar_prefijo(srv, "/catalogo")
            http_responder(id, 200, {{}}, "purgadas=" + a_texto(purgadas))
        }}
        "/parar" => {{
            sea st = http_cache_estadisticas(srv)
            sea ejec = kv_obtener("wasm_ejecuciones")
            http_responder(id, 200, {{"Content-Type": "application/json"}}, mapa_a_json(st) + "|wasm=" + ejec)
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
http_cache_activar(srv, 128, 8)
http_servir_con(srv, manejar, 4)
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

        // 1ra vez -> MISS (ejecuta WASM #1)
        let r1 = enviar_http_crudo(puerto, "GET /catalogo HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r1.contains("X-Lux-Cache: MISS"),
            "1ra debía ser MISS: {}",
            r1
        );
        assert!(r1.contains("\"calculo\":1"), "1ra cálculo=1: {}", r1);

        // 2da y 3ra vez -> HIT Zero-WASM (no incrementa wasm_ejecuciones)
        for _ in 0..2 {
            let rh = enviar_http_crudo(puerto, "GET /catalogo HTTP/1.1\r\nHost: localhost\r\n\r\n");
            assert!(rh.contains("X-Lux-Cache: HIT"), "debía ser HIT: {}", rh);
            assert!(
                rh.contains("\"calculo\":1"),
                "debía servir respuesta cacheada: {}",
                rh
            );
        }

        // Otra consulta -> clave distinta -> MISS (ejecuta WASM #2)
        let rq = enviar_http_crudo(
            puerto,
            "GET /catalogo?p=2 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            rq.contains("X-Lux-Cache: MISS"),
            "consulta distinta MISS: {}",
            rq
        );
        assert!(
            rq.contains("\"calculo\":2"),
            "consulta distinta cálculo=2: {}",
            rq
        );

        // Invalidación por prefijo purga ambas entradas (/catalogo y /catalogo?p=2)
        let rinv = enviar_http_crudo(
            puerto,
            "POST /invalidar HTTP/1.1\r\nHost: localhost\r\n\r\n",
        );
        assert!(
            rinv.contains("purgadas=2"),
            "debía purgar 2 entradas: {}",
            rinv
        );

        // Tras invalidar -> vuelve a ser MISS (ejecuta WASM #3)
        let r3 = enviar_http_crudo(puerto, "GET /catalogo HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r3.contains("X-Lux-Cache: MISS"),
            "post-invalidación MISS: {}",
            r3
        );
        assert!(
            r3.contains("\"calculo\":3"),
            "post-invalidación cálculo=3: {}",
            r3
        );

        let rfin = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            rfin.contains("|wasm=3"),
            "solo debió ejecutar WASM 3 veces: {}",
            rfin
        );
        assert!(
            rfin.contains("\"hits\":\"2\""),
            "2 hits Zero-WASM: {}",
            rfin
        );
        assert!(
            rfin.contains("\"invalidaciones\":\"2\""),
            "2 invalidaciones: {}",
            rfin
        );

        hilo.join().expect("hilo srv").expect("srv ok");
    }

    #[test]
    fn test_v29_http_cache_expiracion_ttl() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/breve" => {{
            sea v = kv_incrementar("ver", 1, 60000)
            http_responder_cache(srv, id, 200, {{}}, "v=" + a_texto(v), 350)
        }}
        "/parar" => {{
            http_responder(id, 200, {{}}, "ok")
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
http_cache_activar(srv, 64, 4)
http_servir_con(srv, manejar, 2)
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

        let r1 = enviar_http_crudo(puerto, "GET /breve HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r1.contains("X-Lux-Cache: MISS") && r1.contains("v=1"),
            "r1: {}",
            r1
        );

        let r2 = enviar_http_crudo(puerto, "GET /breve HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r2.contains("X-Lux-Cache: HIT") && r2.contains("v=1"),
            "r2: {}",
            r2
        );

        thread::sleep(Duration::from_millis(420));
        let r3 = enviar_http_crudo(puerto, "GET /breve HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(
            r3.contains("X-Lux-Cache: MISS") && r3.contains("v=2"),
            "r3 expirada: {}",
            r3
        );

        let _ = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        hilo.join().expect("hilo srv").expect("srv ok");
    }

    #[test]
    fn test_v29_http_cache_respeta_firewall_v26_antes_de_hit() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion waf(ip: texto, payload: texto) -> booleano {{
    si contiene_texto(payload, "X-Malo: 1") {{
        retorna falso
    }}
    retorna verdadero
}}

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/dato" => http_responder_cache(srv, id, 200, {{}}, "secreto_ok", 10000)
        "/parar" => {{
            http_responder(id, 200, {{}}, "ok")
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
red_filtrar_con(srv, waf)
http_cache_activar(srv, 64, 4)
http_servir_con(srv, manejar, 2)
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

        // Llenar caché
        let r1 = enviar_http_crudo(puerto, "GET /dato HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r1.contains("X-Lux-Cache: MISS"), "r1: {}", r1);

        // Petición maliciosa a la MISMA ruta cacheada -> firewall v2.6 corta antes de tocar la caché
        let r_atk = enviar_http_crudo(
            puerto,
            "GET /dato HTTP/1.1\r\nHost: localhost\r\nX-Malo: 1\r\n\r\n",
        );
        assert!(
            r_atk.is_empty(),
            "firewall debía cortar antes de la caché: {:?}",
            r_atk
        );

        // Petición legítima -> HIT Zero-WASM
        let r2 = enviar_http_crudo(puerto, "GET /dato HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r2.contains("X-Lux-Cache: HIT"), "r2: {}", r2);

        let _ = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        hilo.join().expect("hilo srv").expect("srv ok");
    }

    #[test]
    fn test_v29_verificador_exige_permisos_estado_y_red() {
        let sin_estado = r#"
sea x = kv_incrementar("k", 1, 1000)
"#;
        let prog1 = cargador::cargar_desde_codigo(sin_estado, None).expect("parsear");
        let err1 = verificador::verificar(&prog1).expect_err("debía exigir pide estado");
        assert!(err1.contains("pide estado"), "err1: {}", err1);

        let sin_red = r#"
http_cache_activar(1, 100, 8)
"#;
        let prog2 = cargador::cargar_desde_codigo(sin_red, None).expect("parsear");
        let err2 = verificador::verificar(&prog2).expect_err("debía exigir pide red");
        assert!(err2.contains("pide red"), "err2: {}", err2);
    }
}
