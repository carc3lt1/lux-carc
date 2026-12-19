    use super::*;
    #[cfg(unix)]
    use std::ffi::CString;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStrExt;
    #[allow(unused_imports)]
    use super::logs::*;
    #[allow(unused_imports)]
    use super::salud::*;
    #[allow(unused_imports)]
    use super::cli::*;
    #[allow(unused_imports)]
    use super::estado::*;
    #[allow(unused_imports)]
    use super::supervisor::*;
    #[allow(unused_imports)]
    use std::fs::{self, OpenOptions};
    #[allow(unused_imports)]
    use std::io::{BufRead, Read, Write};
    #[allow(unused_imports)]
    use std::sync::atomic::{AtomicBool, Ordering};
    #[allow(unused_imports)]
    use std::sync::mpsc::{self, Sender};
    #[allow(unused_imports)]
    use std::sync::Arc;
    #[allow(unused_imports)]
    use std::thread;
    #[allow(unused_imports)]
    use std::time::{Duration, Instant};
    use std::net::TcpListener;

    #[test]
    fn unit_backoff_exponencial_tope_y_reseteo() {
        let inicial = 500;
        let max = 30_000;

        let b1 = calcular_siguiente_backoff(0, inicial, max);
        let b2 = calcular_siguiente_backoff(b1, inicial, max);
        let b3 = calcular_siguiente_backoff(b2, inicial, max);
        let b4 = calcular_siguiente_backoff(b3, inicial, max);
        let b5 = calcular_siguiente_backoff(b4, inicial, max);
        let b6 = calcular_siguiente_backoff(b5, inicial, max);
        let b7 = calcular_siguiente_backoff(b6, inicial, max);
        let b8 = calcular_siguiente_backoff(b7, inicial, max);

        assert_eq!(b1, 500);
        assert_eq!(b2, 1_000);
        assert_eq!(b3, 2_000);
        assert_eq!(b4, 4_000);
        assert_eq!(b5, 8_000);
        assert_eq!(b6, 16_000);
        assert_eq!(b7, 30_000);
        assert_eq!(b8, 30_000);

        // Reseteo por estabilidad: volver a pasar 0 reinicia al inicial
        let tras_estable = calcular_siguiente_backoff(0, inicial, max);
        assert_eq!(tras_estable, inicial);
    }

    #[test]
    fn unit_validacion_nombres_servicio() {
        assert!(validar_nombre_servicio("api_v1-prod").is_ok());
        assert!(validar_nombre_servicio("worker01").is_ok());

        assert!(validar_nombre_servicio("").is_err());
        assert!(validar_nombre_servicio("../malo").is_err());
        assert!(validar_nombre_servicio("a/b").is_err());
        assert!(validar_nombre_servicio("a\\b").is_err());
        assert!(validar_nombre_servicio("mi servicio").is_err());
        assert!(validar_nombre_servicio("api.prod").is_err());

        let mk = |nombre: &str| ServicioManifiesto {
            nombre: nombre.to_string(),
            entrada: "main.lux".to_string(),
            salida: None,
            perfil: None,
            reiniciar: None,
            salud_url: None,
            salud_tcp: None,
            salud_latido: None,
            latido_ttl_ms: None,
            depende_de: Vec::new(),
            espera_dependencia_ms: None,
            intervalo_ms: None,
            gracia_inicio_ms: None,
            env_archivo: None,
            boveda: manifiesto::BovedaManifiesto::default(),
            permisos_permitidos: None,
            permisos_bloqueados: None,
        };
        assert!(validar_servicios(&[mk("api"), mk("worker")]).is_ok());
        let err_dup = validar_servicios(&[mk("api"), mk("api")]).unwrap_err();
        assert!(err_dup.contains("duplicado"), "err: {}", err_dup);
    }

    #[test]
    fn unit_rotacion_logs_y_leer_ultimas_lineas() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_rot_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ruta_log = tmp.join("api.log");
        let mut escritor = EscritorLogRotativo::nuevo(ruta_log.clone(), 256, 3).unwrap();

        for i in 1..=18 {
            escritor
                .escribir_linea(&format!("evento_servicio_numero_{:02}_abcdef0123456789", i))
                .unwrap();
        }

        assert!(ruta_log.is_file(), "debe existir api.log");
        assert!(
            tmp.join("api.log.1").is_file(),
            "debe existir respaldo api.log.1"
        );
        assert!(
            tmp.join("api.log.2").is_file(),
            "debe existir respaldo api.log.2"
        );

        let ultimas_2 = leer_ultimas_lineas(&ruta_log, 2).unwrap();
        assert_eq!(ultimas_2.len(), 2);
        assert!(ultimas_2[0].contains("numero_17"));
        assert!(ultimas_2[1].contains("numero_18"));

        // Verificar leer_ultimas_lineas con archivo grande (> 8KB)
        let ruta_grande = tmp.join("grande.log");
        let mut contenido = String::new();
        for i in 1..=400 {
            contenido.push_str(&format!(
                "linea_{:04}_contenido_de_relleno_para_superar_8kb\n",
                i
            ));
        }
        fs::write(&ruta_grande, contenido).unwrap();
        let ultimas_5 = leer_ultimas_lineas(&ruta_grande, 5).unwrap();
        assert_eq!(ultimas_5.len(), 5);
        assert!(ultimas_5[0].starts_with("linea_0396_"));
        assert!(ultimas_5[4].starts_with("linea_0400_"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_cliente_healthcheck_http() {
        // 1. 200 OK -> saludable
        let listener_ok = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let h_ok = thread::spawn(move || {
            if let Ok((mut s, _)) = listener_ok.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK");
            }
        });
        let res_ok = verificar_salud_http(
            &format!("http://{}/salud", addr_ok),
            Duration::from_millis(1000),
        );
        assert_eq!(res_ok, Ok(200));
        h_ok.join().unwrap();

        // 2. 500 Internal Server Error -> fallo
        let listener_500 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_500 = listener_500.local_addr().unwrap();
        let h_500 = thread::spawn(move || {
            if let Ok((mut s, _)) = listener_500.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                let _ =
                    s.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n");
            }
        });
        let res_500 = verificar_salud_http(
            &format!("http://{}/salud", addr_500),
            Duration::from_millis(1000),
        );
        assert!(res_500.is_err());
        h_500.join().unwrap();

        // 3. Cierre inmediato sin respuesta -> fallo
        let listener_cierre = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_cierre = listener_cierre.local_addr().unwrap();
        let h_cierre = thread::spawn(move || {
            if let Ok((s, _)) = listener_cierre.accept() {
                drop(s);
            }
        });
        let res_cierre = verificar_salud_http(
            &format!("http://{}/salud", addr_cierre),
            Duration::from_millis(1000),
        );
        assert!(res_cierre.is_err());
        h_cierre.join().unwrap();
    }

    #[test]
    fn unit_precedencia_entorno_y_rutas_seguras_servicio() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_env_srv_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(
            tmp.join(".env.base"),
            "V_BASE=base\nV_ENT=base\nV_PERF=base\nV_SRV=base\n",
        )
        .unwrap();
        fs::write(tmp.join(".env.srv"), "V_SRV=servicio\n").unwrap();
        fs::write(tmp.join("api.lux"), "pide consola\nmuestra \"ok\"\n").unwrap();

        let toml = r#"
[proyecto]
nombre = "srv_env"
entrada = "api.lux"
salida = "dist/app.wasm"
env_archivo = ".env.base"

[entorno]
V_ENT = "entorno"
V_PERF = "entorno"
V_SRV = "entorno"

[perfil.prod.entorno]
V_PERF = "perfil"
V_SRV = "perfil"

[[servicio]]
nombre = "api"
entrada = "api.lux"
perfil = "prod"
env_archivo = ".env.srv"
"#;
        let ruta_man = tmp.join("lux.toml");
        fs::write(&ruta_man, toml).unwrap();

        let (man, ruta_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man).unwrap();
        let lista = resolver_servicios_manifiesto(&man, &ruta_abs, &[]).unwrap();
        assert_eq!(lista.len(), 1);
        let s = &lista[0];
        assert_eq!(s.entorno.get("V_BASE").map(String::as_str), Some("base"));
        assert_eq!(s.entorno.get("V_ENT").map(String::as_str), Some("entorno"));
        assert_eq!(s.entorno.get("V_PERF").map(String::as_str), Some("perfil"));
        assert_eq!(s.entorno.get("V_SRV").map(String::as_str), Some("servicio"));
        assert!(s.salida.ends_with(".lux/servicios/bin/api.wasm"));
        assert_eq!(s.politica_reinicio, PoliticaReinicioServicio::EnFallo);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_estado_json_roundtrip() {
        let rep = ReporteEstadoSupervisor {
            supervisor_pid: 4242,
            supervisor_activo: true,
            manifiesto: "/tmp/proj/lux.toml".to_string(),
            actualizado_en: 1_700_000_000,
            servicios: vec![InfoEstadoServicio {
                nombre: "api".to_string(),
                pid: Some(9001),
                estado: "activo".to_string(),
                politica_reinicio: "en_fallo".to_string(),
                reinicios: 2,
                ultimo_codigo_salida: Some(1),
                ultimo_error: Some("fallo \"previo\"\nlinea2".to_string()),
                salud_tipo: "http".to_string(),
                salud_estado: "saludable".to_string(),
                ultima_salud_ok: Some(1_700_000_010),
                iniciado_en: Some(1_700_000_000),
                ruta_log: "/tmp/proj/.lux/servicios/logs/api.log".to_string(),
            }],
        };

        let json = serializar_estado_json(&rep);
        let parsed = deserializar_estado_json(&json).unwrap();
        assert_eq!(parsed, rep);
    }

    #[test]
    fn unit_cliente_healthcheck_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let addr_str = addr.to_string();

        assert!(verificar_salud_tcp(&addr_str, Duration::from_millis(500)).is_ok());

        drop(listener);
        assert!(verificar_salud_tcp(&addr_str, Duration::from_millis(300)).is_err());
        assert!(verificar_salud_tcp("sin_puerto", Duration::from_millis(100)).is_err());
    }

    #[test]
    fn unit_chequeo_salud_latido_ttl() {
        let tmp = std::env::temp_dir().join(format!("lux_v44_latido_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ruta_hb = tmp.join("worker.ts");
        assert!(verificar_salud_latido(&ruta_hb, 200).is_err());

        fs::write(&ruta_hb, "1").unwrap();
        assert!(verificar_salud_latido(&ruta_hb, 2000).is_ok());
        assert!(verificar_salud_latido(&ruta_hb, 0).is_err());
        assert!(verificar_salud_latido(&tmp, 2000).is_err());

        thread::sleep(Duration::from_millis(45));
        let err = verificar_salud_latido(&ruta_hb, 15).expect_err("latido antiguo debe fallar");
        assert!(err.contains("expirado"), "err: {}", err);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_resolver_servicios_orden_topologico_y_ruta_latido() {
        let tmp = std::env::temp_dir().join(format!("lux_v44_topo_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(tmp.join("a.lux"), "pide consola\nmuestra \"a\"\n").unwrap();
        fs::write(tmp.join("b.lux"), "pide consola\nmuestra \"b\"\n").unwrap();

        let abs_hb = tmp.join("abs.hb");
        let toml = format!(
            r#"
[proyecto]
nombre = "topo"
entrada = "a.lux"

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]
espera_dependencia_ms = 4500
salud_latido = "{}"

[[servicio]]
nombre = "a"
entrada = "a.lux"
salud_latido = ".lux/latidos/a.ts"
latido_ttl_ms = 9000
"#,
            abs_hb.display()
        );
        let ruta_man = tmp.join("lux.toml");
        fs::write(&ruta_man, toml).unwrap();

        let (man, ruta_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man).unwrap();
        let resueltos = resolver_servicios_manifiesto(&man, &ruta_abs, &[]).unwrap();
        assert_eq!(resueltos.len(), 2);
        assert_eq!(resueltos[0].nombre, "a");
        assert_eq!(resueltos[1].nombre, "b");
        assert!(resueltos[0]
            .salud_latido
            .as_ref()
            .unwrap()
            .ends_with(".lux/latidos/a.ts"));
        assert_eq!(resueltos[0].latido_ttl_ms, 9000);
        assert_eq!(resueltos[1].salud_latido.as_ref(), Some(&abs_hb));
        assert_eq!(resueltos[1].espera_dependencia_ms, 4500);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn unit_depende_de_timeout_y_apagado_orden_inverso() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("lux_v44_deps_sup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let script = tmp.join("fake_lux.sh");
        let eventos = tmp.join("eventos.log");
        fs::write(
            &script,
            format!(
                "#!/bin/sh\nwasm=\"$2\"\nbase=$(basename \"$wasm\" .wasm)\ntrap 'echo \"stop:$base\" >> \"{}\"; exit 0' TERM INT\necho \"start:$base\" >> \"{}\"\nwhile :; do sleep 0.02; done\n",
                eventos.display(),
                eventos.display()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).unwrap();

        fs::write(tmp.join("a.lux"), "pide consola\nmuestra \"a\"\n").unwrap();
        fs::write(tmp.join("b.lux"), "pide consola\nmuestra \"b\"\n").unwrap();
        fs::write(tmp.join("c.lux"), "pide consola\nmuestra \"c\"\n").unwrap();

        // 1) Dependencia que nunca queda saludable -> B falla por timeout sin bloquear
        let l_cerrado = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto_cerrado = l_cerrado.local_addr().unwrap().port();
        drop(l_cerrado);

        let dir_est_to = tmp.join("est_timeout");
        let ruta_man_to = tmp.join("lux_timeout.toml");
        fs::write(
            &ruta_man_to,
            format!(
                r#"
[proyecto]
nombre = "deps_to"
entrada = "a.lux"

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]
espera_dependencia_ms = 120

[[servicio]]
nombre = "a"
entrada = "a.lux"
salud_tcp = "127.0.0.1:{}"
intervalo_ms = 5000
"#,
                puerto_cerrado
            ),
        )
        .unwrap();

        let parar_to = Arc::new(AtomicBool::new(false));
        let parar_to_h = Arc::clone(&parar_to);
        let dir_est_to_h = dir_est_to.clone();
        let h_parar_to = thread::spawn(move || {
            let limite = Instant::now() + Duration::from_secs(4);
            while Instant::now() < limite {
                if let Ok(rep) = leer_estado(&dir_est_to_h) {
                    if rep
                        .servicios
                        .iter()
                        .any(|s| s.nombre == "b" && s.estado == "fallido")
                    {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            parar_to_h.store(true, Ordering::SeqCst);
        });

        let cfg_to = ConfigSupervisor {
            dir_estado: Some(dir_est_to.clone()),
            gracia_salud_ms: 40,
            gracia_apagado_ms: 400,
            intervalo_bucle_ms: 15,
            ejecutable: Some(script.clone()),
            bandera_parada: Some(parar_to),
            ..ConfigSupervisor::default()
        };
        ejecutar_supervisor(&ruta_man_to, &cfg_to).unwrap();
        h_parar_to.join().unwrap();

        let rep_to = leer_estado(&dir_est_to).unwrap();
        let b_to = rep_to.servicios.iter().find(|s| s.nombre == "b").unwrap();
        assert_eq!(b_to.estado, "fallido");
        assert!(
            b_to.ultimo_error
                .as_deref()
                .unwrap_or("")
                .contains("Tiempo agotado"),
            "error esperado de timeout en B: {:?}",
            b_to.ultimo_error
        );
        let ev_to = fs::read_to_string(&eventos).unwrap_or_default();
        assert!(!ev_to.contains("start:b"), "B no debió arrancar: {}", ev_to);

        // 2) Arranque en orden topológico (a -> b -> c) y apagado inverso (c -> b -> a)
        let _ = fs::remove_file(&eventos);
        let dir_est_ord = tmp.join("est_orden");
        let ruta_man_ord = tmp.join("lux_orden.toml");
        fs::write(
            &ruta_man_ord,
            r#"
[proyecto]
nombre = "deps_orden"
entrada = "a.lux"

[[servicio]]
nombre = "c"
entrada = "c.lux"
depende_de = ["b"]

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]

[[servicio]]
nombre = "a"
entrada = "a.lux"
"#,
        )
        .unwrap();

        let parar_ord = Arc::new(AtomicBool::new(false));
        let parar_ord_h = Arc::clone(&parar_ord);
        let dir_est_ord_h = dir_est_ord.clone();
        let eventos_h = eventos.clone();
        let h_parar_ord = thread::spawn(move || {
            let limite = Instant::now() + Duration::from_secs(5);
            while Instant::now() < limite {
                if let Ok(rep) = leer_estado(&dir_est_ord_h) {
                    let todos_activos = rep.servicios.len() == 3
                        && rep.servicios.iter().all(|s| s.estado == "activo");
                    let c_listo =
                        fs::read_to_string(&eventos_h).is_ok_and(|t| t.contains("start:c"));
                    if todos_activos && c_listo {
                        break;
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            parar_ord_h.store(true, Ordering::SeqCst);
        });

        let cfg_ord = ConfigSupervisor {
            dir_estado: Some(dir_est_ord.clone()),
            gracia_salud_ms: 50,
            gracia_apagado_ms: 800,
            intervalo_bucle_ms: 15,
            ejecutable: Some(script),
            bandera_parada: Some(parar_ord),
            ..ConfigSupervisor::default()
        };
        ejecutar_supervisor(&ruta_man_ord, &cfg_ord).unwrap();
        h_parar_ord.join().unwrap();

        let ev_txt = fs::read_to_string(&eventos).unwrap();
        let lineas: Vec<&str> = ev_txt.lines().collect();
        assert_eq!(
            lineas,
            vec!["start:a", "start:b", "start:c", "stop:c", "stop:b", "stop:a",],
            "orden inesperado:\n{}",
            ev_txt
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unit_seguir_logs_en_vivo_rotacion_y_truncado() {
        struct EmisorCanal {
            tx: Sender<String>,
            buf: Vec<u8>,
        }
        impl Write for EmisorCanal {
            fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
                self.buf.extend_from_slice(data);
                while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                    let linea: Vec<u8> = self.buf.drain(..=pos).collect();
                    let s = String::from_utf8_lossy(&linea[..linea.len() - 1]).to_string();
                    let _ = self.tx.send(s);
                }
                Ok(data.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let tmp = std::env::temp_dir().join(format!("lux_v44_seguir_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let ruta_log = tmp.join("srv.log");
        let mut escritor = EscritorLogRotativo::nuevo(ruta_log.clone(), 280, 3).unwrap();
        for i in 1..=3 {
            escritor
                .escribir_linea(&format!("inicial_{:02}", i))
                .unwrap();
        }

        let (tx, rx) = mpsc::channel::<String>();
        let parar = Arc::new(AtomicBool::new(false));
        let parar_h = Arc::clone(&parar);
        let ruta_h = ruta_log.clone();
        let handle = thread::spawn(move || {
            let mut emisor = EmisorCanal {
                tx,
                buf: Vec::new(),
            };
            seguir_logs(&ruta_h, 2, &mut emisor, Some(&parar_h)).unwrap();
        });

        let esperar_contiene = |patron: &str| {
            let limite = Instant::now() + Duration::from_secs(3);
            while Instant::now() < limite {
                if let Ok(l) = rx.recv_timeout(Duration::from_millis(100)) {
                    if l.contains(patron) {
                        return l;
                    }
                }
            }
            panic!("No se recibió línea con '{}'", patron);
        };

        let primero = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            primero.contains("inicial_02"),
            "debe iniciar en inicial_02 (sin inicial_01), recibido: {}",
            primero
        );
        let segundo = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(
            segundo.contains("inicial_03"),
            "debe continuar en inicial_03, recibido: {}",
            segundo
        );

        // Escritura en vivo antes de rotar
        escritor
            .escribir_linea("vivo_04_antes_de_rotar_relleno_1234567890")
            .unwrap();
        esperar_contiene("vivo_04_");

        // Escrituras que disparan rotación real por tamaño (crea .log.1 y nuevo .log)
        for i in 5..=8 {
            escritor
                .escribir_linea(&format!("vivo_{:02}_relleno_rotacion_1234567890", i))
                .unwrap();
        }
        for i in 5..=8 {
            let tag = format!("vivo_{:02}_", i);
            esperar_contiene(&tag);
        }
        assert!(
            tmp.join("srv.log.1").is_file(),
            "debe haber rotado a srv.log.1"
        );

        // Truncado in-place del archivo actual
        drop(escritor);
        {
            let mut f = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&ruta_log)
                .unwrap();
            writeln!(f, "despues_de_truncar_ok").unwrap();
            f.flush().unwrap();
        }
        esperar_contiene("despues_de_truncar_ok");

        parar.store(true, Ordering::SeqCst);
        handle.join().unwrap();
        let _ = fs::remove_dir_all(&tmp);
    }
    #[test]
    fn unit_gracia_inicio_ms_en_servicio_resuelto_y_huella() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_gracia_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::create_dir_all(&dir);
        let ruta_lux = dir.join("app.lux");
        fs::write(&ruta_lux, "funcion inicio() { imprimir(\"ok\") }\n").unwrap();

        let toml_a = r#"
[proyecto]
nombre = "demo"

[[servicio]]
nombre = "bot"
entrada = "app.lux"
salud_tcp = "127.0.0.1:9000"
gracia_inicio_ms = 1000
"#;
        let toml_b = r#"
[proyecto]
nombre = "demo"

[[servicio]]
nombre = "bot"
entrada = "app.lux"
salud_tcp = "127.0.0.1:9000"
gracia_inicio_ms = 3500
"#;
        let ruta_man = dir.join("lux.toml");
        fs::write(&ruta_man, toml_a).unwrap();
        let m_a = manifiesto::parsear_manifiesto(toml_a).unwrap();
        let res_a = resolver_servicios_manifiesto(&m_a, &ruta_man, &[]).unwrap();
        assert_eq!(res_a[0].gracia_inicio_ms, Some(1000));

        fs::write(&ruta_man, toml_b).unwrap();
        let m_b = manifiesto::parsear_manifiesto(toml_b).unwrap();
        let res_b = resolver_servicios_manifiesto(&m_b, &ruta_man, &[]).unwrap();
        assert_eq!(res_b[0].gracia_inicio_ms, Some(3500));
        assert_ne!(res_a[0].huella, res_b[0].huella);

        let _ = fs::remove_dir_all(&dir);
    }
    #[test]
    fn unit_servicio_firma_automatica_y_requerir_sello() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_firma_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::create_dir_all(&dir);

        let id = crate::luxnet::IdentidadLux::generar().unwrap();
        let ruta_key = dir.join("srv.key");
        id.guardar_en_archivo(&ruta_key).unwrap();

        let ruta_lux = dir.join("worker.lux");
        fs::write(&ruta_lux, "pide consola\nmuestra \"ok\"\n").unwrap();

        let toml_firmado = r#"
[proyecto]
nombre = "srv-firmado"

[seguridad]
firmar = true
clave_firma = "srv.key"
autor_firma = "CARC3LT-SRV"
requerir_sello = true

[[servicio]]
nombre = "worker"
entrada = "worker.lux"
"#;
        let ruta_man = dir.join("lux.toml");
        fs::write(&ruta_man, toml_firmado).unwrap();
        let m = manifiesto::parsear_manifiesto(toml_firmado).unwrap();
        let res = resolver_servicios_manifiesto(&m, &ruta_man, &[]).unwrap();
        let wasm_out = preparar_artefacto_servicio(&res[0], &ruta_man, true).unwrap();
        let bytes_firmados = fs::read(&wasm_out).unwrap();
        match crate::sello::verificar_wasm(&bytes_firmados, Some(id.clave_publica())).unwrap() {
            crate::sello::EstadoSello::Valido(info) => assert_eq!(info.autor, "CARC3LT-SRV"),
            crate::sello::EstadoSello::SinSello => {
                panic!("el artefacto del servicio debió quedar firmado")
            }
        }

        let wasm_sin = dir.join("crudo.wasm");
        let (crudo, _) = crate::compilar_desde_archivo(&ruta_lux.to_string_lossy()).unwrap();
        fs::write(&wasm_sin, &crudo).unwrap();
        let toml_crudo = r#"
[proyecto]
nombre = "srv-crudo"

[seguridad]
requerir_sello = true

[[servicio]]
nombre = "crudo"
entrada = "crudo.wasm"
"#;
        let m_crudo = manifiesto::parsear_manifiesto(toml_crudo).unwrap();
        let res_crudo = resolver_servicios_manifiesto(&m_crudo, &ruta_man, &[]).unwrap();
        let err = preparar_artefacto_servicio(&res_crudo[0], &ruta_man, false)
            .expect_err("debe rechazar wasm sin sello cuando requerir_sello = true");
        assert!(err.contains("lux.sello"), "error inesperado: {}", err);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_rotacion_logs_progresion_exacta_y_flock() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_rot_prog_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let ruta_log = dir.join("prog.log");
        // Cada línea con timestamp ocupa ~45 bytes; con max_bytes = 60 rota en cada nueva línea.
        let mut escritor = EscritorLogRotativo::nuevo(ruta_log.clone(), 60, 2).unwrap();
        escritor.escribir_linea("lote_uno_aaaaaaaaaaaaaaa").unwrap();
        escritor.escribir_linea("lote_dos_bbbbbbbbbbbbbbb").unwrap();
        escritor.escribir_linea("lote_tres_cccccccccccccc").unwrap();

        let contenido_actual = fs::read_to_string(&ruta_log).unwrap();
        let contenido_1 = fs::read_to_string(dir.join("prog.log.1")).unwrap();
        let contenido_2 = fs::read_to_string(dir.join("prog.log.2")).unwrap();
        assert!(
            contenido_2.contains("lote_uno_"),
            "esperado lote 1 en .log.2: {}",
            contenido_2
        );
        assert!(
            contenido_1.contains("lote_dos_"),
            "esperado lote 2 en .log.1: {}",
            contenido_1
        );
        assert!(
            contenido_actual.contains("lote_tres_"),
            "esperado lote 3 en .log: {}",
            contenido_actual
        );

        // Siguiente rotación debe descartar .log.2 antiguo y promover .1 -> .2, .log -> .1
        escritor.escribir_linea("lote_cuatro_dddddddddddd").unwrap();
        let contenido_actual_2 = fs::read_to_string(&ruta_log).unwrap();
        let contenido_1_2 = fs::read_to_string(dir.join("prog.log.1")).unwrap();
        let contenido_2_2 = fs::read_to_string(dir.join("prog.log.2")).unwrap();
        assert!(contenido_2_2.contains("lote_dos_"));
        assert!(contenido_1_2.contains("lote_tres_"));
        assert!(contenido_actual_2.contains("lote_cuatro_"));
        assert!(!dir.join("prog.log.3").exists());

        // Concurrencia de múltiples escritores independientes serializados por flock
        let mut hilos = Vec::new();
        for t in 0..4 {
            let r = ruta_log.clone();
            hilos.push(thread::spawn(move || {
                let mut e = EscritorLogRotativo::nuevo(r, 80, 2).unwrap();
                for j in 0..6 {
                    e.escribir_linea(&format!("hilo_{}_msg_{}_payload_0123456789", t, j))
                        .unwrap();
                }
            }));
        }
        for h in hilos {
            h.join().unwrap();
        }
        assert!(ruta_log.is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unit_rotacion_logs_rechaza_symlink_y_fifo() {
        let dir = std::env::temp_dir().join(format!(
            "lux_srv_toctou_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let objetivo = dir.join("objetivo_sensible.txt");
        fs::write(&objetivo, "INMUTABLE\n").unwrap();

        // 1. Pre-existente symlink en .log -> rechazado al abrir
        let log_sym = dir.join("pre_sym.log");
        std::os::unix::fs::symlink(&objetivo, &log_sym).unwrap();
        let err_pre = EscritorLogRotativo::nuevo(log_sym.clone(), 100, 2)
            .err()
            .expect("debe rechazar .log que es symlink");
        assert!(
            err_pre.contains("enlace simbólico") || err_pre.contains("O_NOFOLLOW"),
            "error inesperado: {}",
            err_pre
        );
        assert_eq!(fs::read_to_string(&objetivo).unwrap(), "INMUTABLE\n");

        // 2. Pre-existente FIFO en .log -> rechazado sin bloquearse
        let log_fifo = dir.join("pre_fifo.log");
        let c_fifo = CString::new(log_fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: c_fifo es un CString terminado en NUL y vivo durante mkfifo().
        let rc_fifo = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
        assert_eq!(
            rc_fifo,
            0,
            "mkfifo falló: {}",
            std::io::Error::last_os_error()
        );
        let err_fifo = EscritorLogRotativo::nuevo(log_fifo, 100, 2)
            .err()
            .expect("debe rechazar FIFO");
        assert!(
            err_fifo.contains("FIFO") || err_fifo.contains("regular"),
            "error inesperado para FIFO: {}",
            err_fifo
        );

        // 3. Atacante reemplaza .log por symlink antes de la rotación
        let log_atk1 = dir.join("atk1.log");
        let mut esc1 = EscritorLogRotativo::nuevo(log_atk1.clone(), 60, 2).unwrap();
        esc1.escribir_linea("primera_linea_valida_123456").unwrap();
        fs::remove_file(&log_atk1).unwrap();
        std::os::unix::fs::symlink(&objetivo, &log_atk1).unwrap();
        let err_rot1 = esc1
            .escribir_linea("segunda_linea_dispara_rotacion_123456")
            .expect_err("debe rechazar rotación si .log fue reemplazado por symlink");
        assert!(
            err_rot1.contains("enlace simbólico"),
            "error inesperado al rotar .log symlink: {}",
            err_rot1
        );
        assert_eq!(fs::read_to_string(&objetivo).unwrap(), "INMUTABLE\n");

        // 4. Atacante reemplaza .log.1 por symlink antes de la segunda rotación
        let log_atk2 = dir.join("atk2.log");
        let mut esc2 = EscritorLogRotativo::nuevo(log_atk2.clone(), 60, 2).unwrap();
        esc2.escribir_linea("linea_inicial_a_1234567890").unwrap();
        esc2.escribir_linea("linea_dispara_rotacion_1_12345")
            .unwrap();
        let resp1 = dir.join("atk2.log.1");
        assert!(resp1.is_file());
        fs::remove_file(&resp1).unwrap();
        std::os::unix::fs::symlink(&objetivo, &resp1).unwrap();
        let err_rot2 = esc2
            .escribir_linea("linea_dispara_rotacion_2_12345")
            .expect_err("debe rechazar rotación si .log.1 fue reemplazado por symlink");
        assert!(
            err_rot2.contains("enlace simbólico"),
            "error inesperado al rotar .log.1 symlink: {}",
            err_rot2
        );
        assert_eq!(fs::read_to_string(&objetivo).unwrap(), "INMUTABLE\n");

        let _ = fs::remove_dir_all(&dir);
    }
