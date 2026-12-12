use crate::ejecutor::{CachesHttp, ColasMapa, EnrutadoresRed, KvCompartido, TareasCronMapa};
use std::collections::HashMap;
use std::sync::atomic::Ordering;

fn escapar_etiqueta_prom(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '\\' => vec!['\\', '\\'],
            '"' => vec!['\\', '"'],
            '\n' => vec!['\\', 'n'],
            c => vec![c],
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn generar_prometheus(
    srv_id: i64,
    kv: &KvCompartido,
    caches_http: &CachesHttp,
    workers_pares: Option<Vec<(String, String)>>,
    firewall_pares: Option<Vec<(String, String)>>,
    enrutadores: &EnrutadoresRed,
    colas: &ColasMapa,
    tareas_cron: &TareasCronMapa,
) -> String {
    let mut out = String::with_capacity(2048);

    // 1. Edge KV
    if let Ok(k) = kv.lock() {
        let pares: HashMap<String, String> = k.estadisticas().into_iter().collect();
        for (campo, tipo_prom, desc) in [
            ("entradas", "gauge", "Entradas activas en el Edge KV"),
            ("bytes_usados", "gauge", "Bytes usados en el Edge KV"),
            ("hits", "counter", "Aciertos en el Edge KV"),
            ("misses", "counter", "Fallos de lectura en el Edge KV"),
            (
                "expiradas",
                "counter",
                "Claves expiradas por TTL en el Edge KV",
            ),
            (
                "evicciones",
                "counter",
                "Claves expulsadas por LRU en el Edge KV",
            ),
        ] {
            let val = pares
                .get(campo)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            out.push_str(&format!(
                "# HELP lux_kv_{} {}\n# TYPE lux_kv_{} {}\nlux_kv_{} {}\n",
                campo, desc, campo, tipo_prom, campo, val
            ));
        }
    }

    // 2. Caché HTTP Zero-WASM
    if let Ok(mapa) = caches_http.lock() {
        if let Some(c_arc) = mapa.get(&srv_id) {
            if let Ok(c) = c_arc.lock() {
                let pares: HashMap<String, String> = c.estadisticas().into_iter().collect();
                for (campo, tipo_prom, desc) in [
                    ("entradas", "gauge", "Entradas en la caché HTTP Zero-WASM"),
                    (
                        "bytes_usados",
                        "gauge",
                        "Bytes usados en la caché HTTP Zero-WASM",
                    ),
                    (
                        "hits",
                        "counter",
                        "Respuestas HTTP servidas en Zero-WASM HIT",
                    ),
                    ("misses", "counter", "Respuestas HTTP en MISS"),
                    (
                        "evicciones",
                        "counter",
                        "Respuestas expulsadas por LRU en caché HTTP",
                    ),
                    (
                        "invalidaciones",
                        "counter",
                        "Entradas invalidadas en caché HTTP",
                    ),
                ] {
                    let val = pares
                        .get(campo)
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(0);
                    out.push_str(&format!(
                        "# HELP lux_cache_{} {}\n# TYPE lux_cache_{} {}\nlux_cache_{}{{srv=\"{}\"}} {}\n",
                        campo, desc, campo, tipo_prom, campo, srv_id, val
                    ));
                }
            }
        }
    }

    // 3. Workers multi-núcleo
    if let Some(wp) = workers_pares {
        let wmap: HashMap<String, String> = wp.into_iter().collect();
        for (clave_src, metrica, tipo_prom, desc) in [
            (
                "workers",
                "lux_workers_activos",
                "gauge",
                "Workers configurados en el pool",
            ),
            (
                "procesadas",
                "lux_workers_procesadas",
                "counter",
                "Peticiones HTTP completadas por el pool",
            ),
            (
                "en_vuelo",
                "lux_workers_en_vuelo",
                "gauge",
                "Peticiones HTTP en curso",
            ),
            (
                "errores",
                "lux_workers_errores",
                "counter",
                "Errores aislados en workers WASM",
            ),
        ] {
            let val = wmap
                .get(clave_src)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
            out.push_str(&format!(
                "# HELP {} {}\n# TYPE {} {}\n{}{{srv=\"{}\"}} {}\n",
                metrica, desc, metrica, tipo_prom, metrica, srv_id, val
            ));
        }
    }

    // 4. Firewall v2.6
    if let Some(fp) = firewall_pares {
        let fmap: HashMap<String, String> = fp.into_iter().collect();
        if fmap
            .get("activo")
            .map(|v| v == "verdadero")
            .unwrap_or(false)
        {
            for (campo, desc) in [
                ("permitidas", "Conexiones permitidas por el firewall WASM"),
                ("bloqueadas", "Conexiones bloqueadas por el firewall WASM"),
                ("bloqueadas_ban", "Conexiones cortadas por baneo temporal"),
            ] {
                let val = fmap
                    .get(campo)
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                out.push_str(&format!(
                    "# HELP lux_firewall_{} {}\n# TYPE lux_firewall_{} counter\nlux_firewall_{}{{srv=\"{}\"}} {}\n",
                    campo, desc, campo, campo, srv_id, val
                ));
            }
        }
    }

    // 5. Edge Router v2.8
    if let Ok(mapa) = enrutadores.lock() {
        if let Some(enr) = mapa.get(&srv_id) {
            out.push_str("# HELP lux_enrutador_enrutadas Conexiones enrutadas por el Edge Router\n# TYPE lux_enrutador_enrutadas counter\n");
            out.push_str(&format!(
                "lux_enrutador_enrutadas{{srv=\"{}\"}} {}\n",
                srv_id,
                enr.enrutadas.load(Ordering::Relaxed)
            ));
            out.push_str("# HELP lux_enrutador_bloqueadas Conexiones bloqueadas por el Edge Router\n# TYPE lux_enrutador_bloqueadas counter\n");
            out.push_str(&format!(
                "lux_enrutador_bloqueadas{{srv=\"{}\"}} {}\n",
                srv_id,
                enr.bloqueadas.load(Ordering::Relaxed)
            ));
        }
    }

    // 6. Colas asíncronas v3.0
    if let Ok(mapa) = colas.lock() {
        let mut nombres: Vec<String> = mapa.keys().cloned().collect();
        nombres.sort();
        if !nombres.is_empty() {
            out.push_str("# HELP lux_cola_pendientes Mensajes listos en cola\n# TYPE lux_cola_pendientes gauge\n# HELP lux_cola_procesados Mensajes procesados exitosamente\n# TYPE lux_cola_procesados counter\n# HELP lux_cola_dlq Mensajes enviados a la Dead Letter Queue\n# TYPE lux_cola_dlq gauge\n");
            for nombre in nombres {
                if let Some(c) = mapa.get(&nombre) {
                    if let Some((pend, proc, _ret, dlq, _rech, _wk)) = c.metricas_crudas() {
                        let esc = escapar_etiqueta_prom(&nombre);
                        out.push_str(&format!(
                            "lux_cola_pendientes{{cola=\"{}\"}} {}\n",
                            esc, pend
                        ));
                        out.push_str(&format!(
                            "lux_cola_procesados{{cola=\"{}\"}} {}\n",
                            esc, proc
                        ));
                        out.push_str(&format!("lux_cola_dlq{{cola=\"{}\"}} {}\n", esc, dlq));
                    }
                }
            }
        }
    }

    // 7. Tareas Cron v3.0
    if let Ok(mapa) = tareas_cron.lock() {
        if !mapa.is_empty() {
            let mut total_ej = 0u64;
            let mut total_err = 0u64;
            for ctrl_arc in mapa.values() {
                if let Ok(ctrl) = ctrl_arc.lock() {
                    total_ej = total_ej.saturating_add(ctrl.ejecuciones.load(Ordering::Relaxed));
                    total_err = total_err.saturating_add(ctrl.errores.load(Ordering::Relaxed));
                }
            }
            out.push_str(&format!(
                "# HELP lux_cron_activas Tareas Cron activas\n# TYPE lux_cron_activas gauge\nlux_cron_activas {}\n# HELP lux_cron_ejecuciones Ejecuciones exitosas de tareas Cron\n# TYPE lux_cron_ejecuciones counter\nlux_cron_ejecuciones {}\n# HELP lux_cron_errores Errores en tareas Cron\n# TYPE lux_cron_errores counter\nlux_cron_errores {}\n",
                mapa.len(),
                total_ej,
                total_err
            ));
        }
    }

    out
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

pub fn construir_payload_otlp_json(
    servicio: &str,
    operacion: &str,
    duracion_ms: i64,
    atributos: &[(String, String)],
) -> String {
    let ahora_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let dur_ns = duracion_ms.max(0).saturating_mul(1_000_000) as u64;
    let inicio_ns = ahora_ns.saturating_sub(dur_ns);

    let attrs_json: Vec<String> = atributos
        .iter()
        .map(|(k, v)| {
            format!(
                "{{\"key\":{},\"value\":{{\"stringValue\":{}}}}}",
                escapar_json(k),
                escapar_json(v)
            )
        })
        .collect();

    format!(
        "{{\"resourceSpans\":[{{\"resource\":{{\"attributes\":[{{\"key\":\"service.name\",\"value\":{{\"stringValue\":{}}}}}]}},\"scopeSpans\":[{{\"scope\":{{\"name\":\"lux.observabilidad\",\"version\":\"3.0.0\"}},\"spans\":[{{\"name\":{},\"kind\":2,\"startTimeUnixNano\":\"{}\",\"endTimeUnixNano\":\"{}\",\"attributes\":[{}]}}]}}]}}]}}",
        escapar_json(servicio),
        escapar_json(operacion),
        inicio_ns,
        ahora_ns,
        attrs_json.join(",")
    )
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
                    thread::sleep(Duration::from_millis(15));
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
    fn test_v30_cola_asincrona_y_consumidores_wasm() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion consumir_evento(msg: mapa<texto>) -> vacio {{
    kv_incrementar("eventos_ok", 1, 60000)
    kv_poner("ultimo_evento", msg["carga"], 60000)
}}

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/encolar" => {{
            si cola_enviar("eventos", req["cuerpo"]) {{
                http_responder(id, 202, {{}}, "encolado")
            }} sino {{
                http_responder(id, 503, {{}}, "llena")
            }}
        }}
        "/estado" => {{
            sea st = cola_estadisticas("eventos")
            sea n = kv_obtener("eventos_ok")
            sea ult = kv_obtener("ultimo_evento")
            http_responder(id, 200, {{}}, "ok=" + n + "|ult=" + ult + "|proc=" + st["procesados"])
        }}
        "/parar" => {{
            http_responder(id, 200, {{}}, "adios")
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

cola_crear("eventos", 64, 2)
cola_consumir_con("eventos", consumir_evento, 2)
sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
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

        for i in 1..=3 {
            let r = enviar_http_crudo(
                puerto,
                &format!(
                    "POST /encolar HTTP/1.1\r\nHost: localhost\r\nContent-Length: 8\r\n\r\npayload{}",
                    i
                ),
            );
            assert!(r.contains("202 Accepted"), "encolar {}: {}", i, r);
        }

        let mut procesados_ok = false;
        for _ in 0..40 {
            let re = enviar_http_crudo(puerto, "GET /estado HTTP/1.1\r\nHost: localhost\r\n\r\n");
            if re.contains("ok=3") && re.contains("proc=3") {
                procesados_ok = true;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(procesados_ok, "los consumers debían procesar los 3 eventos");

        let _ = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        hilo.join().expect("hilo srv").expect("srv ok");
    }

    #[test]
    fn test_v30_cola_reintentos_y_dead_letter_queue() {
        let puerto = puerto_libre();
        let codigo = format!(
            r#"
pide red "127.0.0.1:{puerto}"
pide estado

funcion consumir_falla(msg: mapa<texto>) -> vacio {{
    lanzar "fallo_simulado_en_cola"
}}

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/enviar" => {{
            cola_enviar("pagos", "pago_roto")
            http_responder(id, 202, {{}}, "enviado")
        }}
        "/dlq" => {{
            sea st = cola_estadisticas("pagos")
            sea raw = cola_dlq_leer("pagos", 10)
            http_responder(id, 200, {{}}, "dlq_cnt=" + st["dlq"] + "|ret=" + st["reintentos"] + "|json=" + raw)
        }}
        "/parar" => {{
            http_responder(id, 200, {{}}, "ok")
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

cola_crear("pagos", 32, 2)
cola_consumir_con("pagos", consumir_falla, 1)
sea srv = http_escuchar("127.0.0.1:{puerto}")
estado_guardar("srv_id", a_texto(srv))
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

        let r1 = enviar_http_crudo(puerto, "POST /enviar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r1.contains("202 Accepted"), "r1: {}", r1);

        let mut llego_dlq = false;
        for _ in 0..40 {
            let rdlq = enviar_http_crudo(puerto, "GET /dlq HTTP/1.1\r\nHost: localhost\r\n\r\n");
            if rdlq.contains("dlq_cnt=1") && rdlq.contains("pago_roto") {
                llego_dlq = true;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            llego_dlq,
            "mensaje fallido debía agotar reintentos e ingresar a DLQ"
        );

        let _ = enviar_http_crudo(puerto, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        hilo.join().expect("hilo srv").expect("srv ok");
    }

    #[test]
    fn test_v30_cola_backpressure_capacidad_maxima() {
        let codigo = r#"
pide estado

cola_crear("acotada", 2, 1)
afirmar(cola_enviar("acotada", "m1"))
afirmar(cola_enviar("acotada", "m2"))
afirmar(no cola_enviar("acotada", "m3"))

sea st = cola_estadisticas("acotada")
afirmar_igual(st["pendientes"], "2")
afirmar_igual(st["rechazados"], "1")
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");
        ejecutor::ejecutar_wasm_con_limites(
            &wasm,
            &caps,
            Vec::new(),
            ejecutor::LimitesEjecucion::default(),
        )
        .expect("ejecutar backpressure");
    }

    #[test]
    fn test_v30_cron_tarea_cada_y_detener() {
        let codigo = r#"
pide estado
pide tiempo

funcion latido() -> vacio {
    kv_incrementar("latidos", 1, 60000)
}

sea tid = tarea_cada("pulso", 30, latido)
dormir(120)
tarea_detener(tid)
sea n = a_entero(kv_obtener("latidos"))
afirmar(n >= 2)
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).expect("parsear");
        let caps = verificador::verificar(&prog).expect("verificar");
        let wasm = codegen::compilar(&prog, &caps).expect("compilar");
        ejecutor::ejecutar_wasm_con_limites(
            &wasm,
            &caps,
            Vec::new(),
            ejecutor::LimitesEjecucion::default(),
        )
        .expect("ejecutar cron");
    }

    #[test]
    fn test_v30_prometheus_y_otlp_payload() {
        let p_otlp = puerto_libre();
        let p_srv = puerto_libre();

        let listener_otlp = TcpListener::bind(("127.0.0.1", p_otlp)).expect("bind otlp");
        listener_otlp
            .set_nonblocking(true)
            .expect("nonblocking otlp");
        let otlp_ok = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let otlp_ok_h = std::sync::Arc::clone(&otlp_ok);
        let h_otlp = thread::spawn(move || {
            let inicio = Instant::now();
            while inicio.elapsed() < Duration::from_secs(3) {
                if let Ok((mut s, _)) = listener_otlp.accept() {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut acumulado = Vec::new();
                    let mut buf = [0u8; 4096];
                    let t_lectura = Instant::now();
                    while t_lectura.elapsed() < Duration::from_secs(2) && acumulado.len() < 16_384 {
                        match s.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                acumulado.extend_from_slice(&buf[..n]);
                                let req_txt = String::from_utf8_lossy(&acumulado);
                                if req_txt.contains("POST /v1/traces")
                                    && req_txt.contains("lux-edge-v3")
                                {
                                    otlp_ok_h.store(true, std::sync::atomic::Ordering::SeqCst);
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    );
                    let _ = s.flush();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });

        let codigo = format!(
            r#"
pide red "127.0.0.1:{p_srv}"
pide red "127.0.0.1:{p_otlp}"
pide estado

funcion manejar(req: mapa<texto>) -> vacio {{
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))
    coincidir req["ruta"] {{
        "/metrics" => {{
            sea prom = metricas_prometheus(srv)
            http_responder(id, 200, {{"Content-Type": "text/plain; version=0.0.4"}}, prom)
        }}
        "/parar" => {{
            http_responder(id, 200, {{}}, "ok")
            http_servir_detener(srv)
        }}
        _ => http_responder(id, 404, {{}}, "404")
    }}
}}

kv_poner("sesion:1", "activa", 60000)
cola_crear("auditoria", 16, 1)
cola_enviar("auditoria", "login")
traza_otlp_enviar("http://127.0.0.1:{p_otlp}/v1/traces", "lux-edge-v3", "arranque", 12, {{"entorno": "prueba"}})

sea srv = http_escuchar("127.0.0.1:{p_srv}")
estado_guardar("srv_id", a_texto(srv))
http_cache_activar(srv, 32, 2)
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

        let r_prom = enviar_http_crudo(p_srv, "GET /metrics HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert!(r_prom.contains("200 OK"), "metrics 200: {}", r_prom);
        assert!(
            r_prom.contains("lux_kv_entradas"),
            "falta métrica KV: {}",
            r_prom
        );
        assert!(
            r_prom.contains("lux_cola_pendientes{cola=\"auditoria\"}"),
            "falta métrica cola: {}",
            r_prom
        );
        assert!(
            r_prom.contains("lux_workers_activos"),
            "falta métrica workers: {}",
            r_prom
        );

        let _ = enviar_http_crudo(p_srv, "GET /parar HTTP/1.1\r\nHost: localhost\r\n\r\n");
        hilo.join().expect("hilo srv").expect("srv ok");
        let _ = h_otlp.join();
        assert!(
            otlp_ok.load(std::sync::atomic::Ordering::SeqCst),
            "el colector OTLP debía recibir el span JSON"
        );
    }

    #[test]
    fn test_v30_verificador_exige_permisos_y_firmas() {
        let sin_tiempo = r#"
pide estado
funcion f() -> vacio {}
sea t = tarea_cada("x", 100, f)
"#;
        let p1 = cargador::cargar_desde_codigo(sin_tiempo, None).expect("parsear");
        let e1 = verificador::verificar(&p1).expect_err("debía exigir pide tiempo");
        assert!(e1.contains("pide tiempo"), "e1: {}", e1);

        let firma_mala = r#"
pide estado
pide tiempo
funcion mal_cron(x: entero) -> vacio {}
sea t = tarea_cada("x", 100, mal_cron)
"#;
        let p2 = cargador::cargar_desde_codigo(firma_mala, None).expect("parsear");
        let e2 = verificador::verificar(&p2).expect_err("debía exigir firma () -> vacio");
        assert!(e2.contains("() -> vacio"), "e2: {}", e2);
    }
}
