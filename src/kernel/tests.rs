    use super::*;
    #[allow(unused_imports)]
    use super::direccion::*;
    #[allow(unused_imports)]
    use super::memoria::*;
    #[allow(unused_imports)]
    use super::ipc::*;
    #[allow(unused_imports)]
    use super::procesos::*;
    #[allow(unused_imports)]
    use std::time::Duration;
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
