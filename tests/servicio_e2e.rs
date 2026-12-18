use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

struct GuardiaHijo {
    child: Option<Child>,
    dir_estado: PathBuf,
}

impl GuardiaHijo {
    fn nuevo(child: Child, dir_estado: PathBuf) -> Self {
        Self {
            child: Some(child),
            dir_estado,
        }
    }

    fn esperar_fin(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        let c = self.child.as_mut()?;
        let limite = Instant::now() + timeout;
        loop {
            match c.try_wait() {
                Ok(Some(st)) => {
                    self.child = None;
                    return Some(st);
                }
                Ok(None) => {
                    if Instant::now() >= limite {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return None,
            }
        }
    }
}

impl Drop for GuardiaHijo {
    fn drop(&mut self) {
        if let Some(ref mut c) = self.child {
            let _ = fs::write(self.dir_estado.join("control.cmd"), "detener\n");
            let limite = Instant::now() + Duration::from_millis(1200);
            while Instant::now() < limite {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn lux_bin() -> &'static str {
    env!("CARGO_BIN_EXE_lux")
}

fn dir_temp_test(nombre: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("lux_v43_e2e_{}_{}", nombre, std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn esperar_estado<F>(dir_estado: &Path, timeout: Duration, mut pred: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let ruta = dir_estado.join("estado.json");
    let limite = Instant::now() + timeout;
    let mut ultimo = String::new();
    while Instant::now() < limite {
        if let Ok(txt) = fs::read_to_string(&ruta) {
            if pred(&txt) {
                return txt;
            }
            ultimo = txt;
        }
        thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "Tiempo agotado esperando condición en '{}'. Último estado:\n{}",
        ruta.display(),
        ultimo
    );
}

fn extraer_campo_str_servicio(estado_json: &str, servicio: &str, clave: &str) -> Option<String> {
    let pos_srv = estado_json.find(&format!("\"nombre\": \"{}\"", servicio))?;
    let bloque = &estado_json[pos_srv..];
    let fin_bloque = bloque.find("\n    }").unwrap_or(bloque.len());
    let sub = &bloque[..fin_bloque];
    let patron = format!("\"{}\": \"", clave);
    let ini = sub.find(&patron)? + patron.len();
    let resto = &sub[ini..];
    let fin = resto.find('"')?;
    Some(resto[..fin].to_string())
}

fn extraer_campo_num_servicio(estado_json: &str, servicio: &str, clave: &str) -> Option<u64> {
    let pos_srv = estado_json.find(&format!("\"nombre\": \"{}\"", servicio))?;
    let bloque = &estado_json[pos_srv..];
    let fin_bloque = bloque.find("\n    }").unwrap_or(bloque.len());
    let sub = &bloque[..fin_bloque];
    let patron = format!("\"{}\": ", clave);
    let ini = sub.find(&patron)? + patron.len();
    let resto = sub[ini..].trim_start();
    if resto.starts_with("null") {
        return None;
    }
    let fin = resto
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(resto.len());
    resto[..fin].parse::<u64>().ok()
}

#[test]
fn e2e_servicio_politica_en_fallo_reinicia_y_detiene_limpio() {
    let tmp = dir_temp_test("en_fallo");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    fs::write(
        tmp.join("falla.lux"),
        "pide consola\nmuestra \"intento_servicio_falla\"\nlanzar \"fallo simulado\"\n",
    )
    .unwrap();

    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "proj_fallo"
entrada = "falla.lux"
salida = "dist/app.wasm"

[[servicio]]
nombre = "worker_falla"
entrada = "falla.lux"
reiniciar = "en_fallo"
"#,
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado = esperar_estado(&dir_estado, Duration::from_secs(6), |txt| {
        extraer_campo_num_servicio(txt, "worker_falla", "reinicios").unwrap_or(0) >= 1
            && extraer_campo_str_servicio(txt, "worker_falla", "estado").as_deref()
                == Some("esperando_reinicio")
    });
    assert!(
        extraer_campo_num_servicio(&estado, "worker_falla", "reinicios").unwrap_or(0) >= 1,
        "estado:\n{}",
        estado
    );

    // Detener mediante control.cmd
    fs::write(dir_estado.join("control.cmd"), "detener\n").unwrap();
    let st = guardia
        .esperar_fin(Duration::from_secs(5))
        .expect("el supervisor debe terminar tras comando detener");
    assert!(st.success(), "código salida supervisor: {:?}", st);
    assert!(!dir_estado.join("supervisor.pid").exists());

    let log_txt = fs::read_to_string(dir_estado.join("logs/worker_falla.log")).unwrap();
    assert!(
        log_txt.matches("intento_servicio_falla").count() >= 2,
        "log:\n{}",
        log_txt
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_politica_nunca_no_reinicia() {
    let tmp = dir_temp_test("nunca");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    fs::write(
        tmp.join("unico.lux"),
        "pide consola\nmuestra \"ejecucion_unica_ok\"\n",
    )
    .unwrap();

    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "proj_nunca"
entrada = "unico.lux"
salida = "dist/app.wasm"

[[servicio]]
nombre = "tarea_unica"
entrada = "unico.lux"
reiniciar = "nunca"
"#,
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado = esperar_estado(&dir_estado, Duration::from_secs(5), |txt| {
        extraer_campo_str_servicio(txt, "tarea_unica", "estado").as_deref() == Some("detenido")
    });
    assert_eq!(
        extraer_campo_num_servicio(&estado, "tarea_unica", "reinicios"),
        Some(0)
    );
    assert_eq!(
        extraer_campo_num_servicio(&estado, "tarea_unica", "ultimo_codigo_salida"),
        Some(0)
    );

    // Esperar brevemente y confirmar que sigue en 0 reinicios
    thread::sleep(Duration::from_millis(150));
    let estado2 = fs::read_to_string(dir_estado.join("estado.json")).unwrap();
    assert_eq!(
        extraer_campo_num_servicio(&estado2, "tarea_unica", "reinicios"),
        Some(0)
    );

    let logs_out = Command::new(lux_bin())
        .args([
            "servicio",
            "logs",
            "tarea_unica",
            "--lineas",
            "10",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio logs");
    assert!(logs_out.status.success());
    let logs_str = String::from_utf8_lossy(&logs_out.stdout);
    assert!(
        logs_str.contains("ejecucion_unica_ok"),
        "logs:\n{}",
        logs_str
    );

    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(detener_out.status.success());
    let st = guardia
        .esperar_fin(Duration::from_secs(4))
        .expect("supervisor debe finalizar");
    assert!(st.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_seguridad_rechaza_permisos_bloqueados_antes_de_lanzar() {
    let tmp = dir_temp_test("seguridad");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    fs::write(
        tmp.join("prohibido.lux"),
        "pide consola\npide red \"ejemplo.com\"\nmuestra \"no_debe_correr\"\n",
    )
    .unwrap();

    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "proj_seg"
entrada = "prohibido.lux"
salida = "dist/app.wasm"

[seguridad]
permisos_permitidos = ["consola"]

[[servicio]]
nombre = "srv_restringido"
entrada = "prohibido.lux"
"#,
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado = esperar_estado(&dir_estado, Duration::from_secs(5), |txt| {
        extraer_campo_str_servicio(txt, "srv_restringido", "estado").as_deref() == Some("rechazado")
    });
    assert_eq!(
        extraer_campo_num_servicio(&estado, "srv_restringido", "pid"),
        None
    );
    let err =
        extraer_campo_str_servicio(&estado, "srv_restringido", "ultimo_error").unwrap_or_default();
    assert!(err.contains("red"), "error esperado sobre 'red': {}", err);
    assert!(
        !tmp.join(".lux/servicios/bin/srv_restringido.wasm").exists(),
        "no debe escribir .wasm si falla la política de seguridad"
    );

    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(detener_out.status.success());
    let _ = guardia.esperar_fin(Duration::from_secs(4));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_healthcheck_500_reinicia_tras_3_fallos() {
    let tmp = dir_temp_test("healthcheck");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let parar_srv = Arc::new(AtomicBool::new(false));
    let parar_srv_h = Arc::clone(&parar_srv);
    let peticiones = Arc::new(AtomicUsize::new(0));
    let peticiones_h = Arc::clone(&peticiones);

    let h_http = thread::spawn(move || {
        while !parar_srv_h.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    peticiones_h.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 512];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n",
                    );
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    fs::write(
        tmp.join("largo.lux"),
        "pide consola\npide tiempo\nmuestra \"iniciado_hc\"\nmientras verdadero {\n    dormir(50)\n}\n",
    )
    .unwrap();

    fs::write(
        &ruta_man,
        format!(
            r#"
[proyecto]
nombre = "proj_hc"
entrada = "largo.lux"
salida = "dist/app.wasm"

[[servicio]]
nombre = "api_hc"
entrada = "largo.lux"
reiniciar = "en_fallo"
salud_url = "http://{}/salud"
intervalo_ms = 50
"#,
            addr
        ),
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado = esperar_estado(&dir_estado, Duration::from_secs(6), |txt| {
        extraer_campo_num_servicio(txt, "api_hc", "reinicios").unwrap_or(0) >= 1
    });
    assert!(
        extraer_campo_num_servicio(&estado, "api_hc", "reinicios").unwrap_or(0) >= 1,
        "estado:\n{}",
        estado
    );
    assert!(peticiones.load(Ordering::SeqCst) >= 3);

    let log_txt = fs::read_to_string(dir_estado.join("logs/api_hc.log")).unwrap();
    assert!(
        log_txt.contains("Healthcheck") && log_txt.contains("3/3"),
        "log:\n{}",
        log_txt
    );

    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(detener_out.status.success());
    let _ = guardia.esperar_fin(Duration::from_secs(4));

    parar_srv.store(true, Ordering::SeqCst);
    h_http.join().unwrap();
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_recarga_en_caliente_y_segundo_plano() {
    let tmp = dir_temp_test("recarga");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    fs::write(
        tmp.join(".env.srv1"),
        "LUX_SRV_ENTORNO=desde_env_servicio\n",
    )
    .unwrap();

    fs::write(
        tmp.join("svc1.lux"),
        r#"
pide consola
pide tiempo
pide entorno
muestra "svc1_ok|" + var_entorno("LUX_SRV_ENTORNO")
mientras verdadero {
    dormir(50)
}
"#,
    )
    .unwrap();

    fs::write(
        tmp.join("svc2.lux"),
        r#"
pide consola
pide tiempo
muestra "svc2_ok"
mientras verdadero {
    dormir(50)
}
"#,
    )
    .unwrap();

    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "proj_recarga"
entrada = "svc1.lux"
salida = "dist/app.wasm"

[entorno]
LUX_SRV_ENTORNO = "desde_entorno_global"

[[servicio]]
nombre = "svc1"
entrada = "svc1.lux"
env_archivo = ".env.srv1"
"#,
    )
    .unwrap();

    // Arrancar en modo --segundo-plano
    let bg_out = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--segundo-plano",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("debe ejecutar --segundo-plano");
    assert!(
        bg_out.status.success(),
        "falló --segundo-plano: {}",
        String::from_utf8_lossy(&bg_out.stderr)
    );

    let estado_ini = esperar_estado(&dir_estado, Duration::from_secs(5), |txt| {
        extraer_campo_str_servicio(txt, "svc1", "estado").as_deref() == Some("activo")
            && extraer_campo_num_servicio(txt, "svc1", "pid").is_some()
    });
    let pid_svc1_inicial = extraer_campo_num_servicio(&estado_ini, "svc1", "pid").unwrap();

    // Verificar que svc1 recibió env_archivo del servicio (precedencia sobre [entorno])
    let limite_log = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(l) = fs::read_to_string(dir_estado.join("logs/svc1.log")) {
            if l.contains("svc1_ok|desde_env_servicio") {
                break;
            }
        }
        assert!(
            Instant::now() < limite_log,
            "svc1 no escribió su entorno en el log"
        );
        thread::sleep(Duration::from_millis(25));
    }

    // Agregar svc2 al manifiesto y enviar recargar
    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "proj_recarga"
entrada = "svc1.lux"
salida = "dist/app.wasm"

[entorno]
LUX_SRV_ENTORNO = "desde_entorno_global"

[[servicio]]
nombre = "svc1"
entrada = "svc1.lux"
env_archivo = ".env.srv1"

[[servicio]]
nombre = "svc2"
entrada = "svc2.lux"
"#,
    )
    .unwrap();

    let recargar_out = Command::new(lux_bin())
        .args([
            "servicio",
            "recargar",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio recargar");
    assert!(recargar_out.status.success());

    let estado_post = esperar_estado(&dir_estado, Duration::from_secs(5), |txt| {
        extraer_campo_str_servicio(txt, "svc2", "estado").as_deref() == Some("activo")
            && extraer_campo_num_servicio(txt, "svc2", "pid").is_some()
    });

    // svc1 sin cambios debe conservar exactamente el mismo PID y 0 reinicios
    assert_eq!(
        extraer_campo_num_servicio(&estado_post, "svc1", "pid"),
        Some(pid_svc1_inicial)
    );
    assert_eq!(
        extraer_campo_num_servicio(&estado_post, "svc1", "reinicios"),
        Some(0)
    );
    assert_eq!(
        extraer_campo_str_servicio(&estado_post, "svc1", "estado").as_deref(),
        Some("activo")
    );

    // Verificar lux servicio estado --json
    let estado_cli = Command::new(lux_bin())
        .args([
            "servicio",
            "estado",
            "--json",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio estado --json");
    assert!(estado_cli.status.success());
    let json_cli = String::from_utf8_lossy(&estado_cli.stdout);
    assert!(json_cli.contains("\"supervisor_activo\": true"));
    assert!(json_cli.contains("\"nombre\": \"svc1\""));
    assert!(json_cli.contains("\"nombre\": \"svc2\""));

    // Detener limpiamente al supervisor en segundo plano
    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(
        detener_out.status.success(),
        "detener falló: {}",
        String::from_utf8_lossy(&detener_out.stderr)
    );
    assert!(!dir_estado.join("supervisor.pid").exists());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_salud_tcp_ephemeral_y_deteccion_cierre() {
    let tmp = dir_temp_test("salud_tcp");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let cerrar_tcp = Arc::new(AtomicBool::new(false));
    let cerrar_tcp_h = Arc::clone(&cerrar_tcp);

    let h_tcp = thread::spawn(move || {
        while !cerrar_tcp_h.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => drop(stream),
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        drop(listener);
    });

    fs::write(
        tmp.join("daemon_tcp.lux"),
        "pide consola\npide tiempo\nmuestra \"daemon_tcp_activo\"\nmientras verdadero {\n    dormir(50)\n}\n",
    )
    .unwrap();

    fs::write(
        &ruta_man,
        format!(
            r#"
[proyecto]
nombre = "proj_tcp"
entrada = "daemon_tcp.lux"

[[servicio]]
nombre = "broker_tcp"
entrada = "daemon_tcp.lux"
reiniciar = "en_fallo"
salud_tcp = "{}"
intervalo_ms = 50
"#,
            addr
        ),
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado_ok = esperar_estado(&dir_estado, Duration::from_secs(6), |txt| {
        extraer_campo_str_servicio(txt, "broker_tcp", "estado").as_deref() == Some("activo")
            && extraer_campo_str_servicio(txt, "broker_tcp", "salud_tipo").as_deref() == Some("tcp")
            && extraer_campo_str_servicio(txt, "broker_tcp", "salud_estado").as_deref()
                == Some("saludable")
    });
    assert_eq!(
        extraer_campo_num_servicio(&estado_ok, "broker_tcp", "reinicios"),
        Some(0)
    );

    // Verificar tabla de `lux servicio estado`
    let estado_cli = Command::new(lux_bin())
        .args([
            "servicio",
            "estado",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio estado");
    assert!(estado_cli.status.success());
    let tabla = String::from_utf8_lossy(&estado_cli.stdout);
    assert!(
        tabla.contains("tcp") && tabla.contains("saludable"),
        "tabla:\n{}",
        tabla
    );

    // Cerrar TcpListener efímero -> supervisor debe detectar fallo TCP y reiniciar
    cerrar_tcp.store(true, Ordering::SeqCst);
    h_tcp.join().unwrap();

    let estado_fallo = esperar_estado(&dir_estado, Duration::from_secs(6), |txt| {
        extraer_campo_num_servicio(txt, "broker_tcp", "reinicios").unwrap_or(0) >= 1
    });
    assert!(
        extraer_campo_num_servicio(&estado_fallo, "broker_tcp", "reinicios").unwrap_or(0) >= 1,
        "estado:\n{}",
        estado_fallo
    );

    let log_txt = fs::read_to_string(dir_estado.join("logs/broker_tcp.log")).unwrap();
    assert!(
        log_txt.contains("Healthcheck (tcp)") && log_txt.contains("3/3"),
        "log:\n{}",
        log_txt
    );

    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(detener_out.status.success());
    let _ = guardia.esperar_fin(Duration::from_secs(4));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_salud_latido_reinicia_si_se_congela() {
    let tmp = dir_temp_test("salud_latido");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");
    fs::create_dir_all(tmp.join(".lux/latidos")).unwrap();

    // Emite 4 latidos frescos y luego queda congelado sin volver a actualizar el archivo
    fs::write(
        tmp.join("worker_latido.lux"),
        r#"
pide consola
pide tiempo
pide archivos
muestra "latido_iniciado"
sea i = 0
mientras i < 4 {
    escribir_archivo(".lux/latidos/worker.ts", "ok")
    dormir(45)
    i = i + 1
}
muestra "latido_congelado"
mientras verdadero {
    dormir(50)
}
"#,
    )
    .unwrap();

    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "proj_latido"
entrada = "worker_latido.lux"

[[servicio]]
nombre = "worker_hb"
entrada = "worker_latido.lux"
reiniciar = "en_fallo"
salud_latido = ".lux/latidos/worker.ts"
latido_ttl_ms = 220
intervalo_ms = 50
"#,
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado_sano = esperar_estado(&dir_estado, Duration::from_secs(6), |txt| {
        extraer_campo_str_servicio(txt, "worker_hb", "salud_tipo").as_deref() == Some("latido")
            && extraer_campo_str_servicio(txt, "worker_hb", "salud_estado").as_deref()
                == Some("saludable")
    });
    assert_eq!(
        extraer_campo_str_servicio(&estado_sano, "worker_hb", "salud_tipo").as_deref(),
        Some("latido")
    );

    // Tras congelarse, el supervisor detecta latido vencido y reinicia el servicio
    let estado_reiniciado = esperar_estado(&dir_estado, Duration::from_secs(8), |txt| {
        extraer_campo_num_servicio(txt, "worker_hb", "reinicios").unwrap_or(0) >= 1
    });
    assert!(
        extraer_campo_num_servicio(&estado_reiniciado, "worker_hb", "reinicios").unwrap_or(0) >= 1
    );

    let log_limite = Instant::now() + Duration::from_secs(4);
    let log_txt = loop {
        if let Ok(txt) = fs::read_to_string(dir_estado.join("logs/worker_hb.log")) {
            if txt.contains("Healthcheck (latido)")
                && txt.contains("3/3")
                && txt.matches("latido_iniciado").count() >= 2
            {
                break txt;
            }
            if Instant::now() >= log_limite {
                panic!("log incompleto tras reinicio:\n{}", txt);
            }
        }
        assert!(Instant::now() < log_limite, "tiempo agotado esperando log");
        thread::sleep(Duration::from_millis(25));
    };
    assert!(
        log_txt.contains("Healthcheck (latido)") && log_txt.contains("3/3"),
        "log:\n{}",
        log_txt
    );
    assert!(
        log_txt.matches("latido_iniciado").count() >= 2,
        "log:\n{}",
        log_txt
    );

    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(detener_out.status.success());
    let _ = guardia.esperar_fin(Duration::from_secs(4));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_depende_de_espera_salud_antes_de_arrancar() {
    let tmp = dir_temp_test("depende_de");
    let dir_estado = tmp.join("estado_srv");
    let ruta_man = tmp.join("lux.toml");

    let l_tmp = TcpListener::bind("127.0.0.1:0").unwrap();
    let puerto = l_tmp.local_addr().unwrap().port();
    drop(l_tmp);

    // Servicio A tarda 250ms antes de marcar orden y abrir puerto TCP
    fs::write(
        tmp.join("srv_a.lux"),
        format!(
            r#"
pide consola
pide tiempo
pide archivos
pide red "127.0.0.1:{puerto}"
dormir(250)
agregar_archivo("orden.txt", "A_listo\n")
sea srv = tcp_escuchar("127.0.0.1:{puerto}")
muestra "A_escuchando"
mientras verdadero {{
    dormir(50)
}}
"#
        ),
    )
    .unwrap();

    // Servicio B depende de A: al iniciar conecta al puerto de A y registra su inicio
    fs::write(
        tmp.join("srv_b.lux"),
        format!(
            r#"
pide consola
pide tiempo
pide archivos
pide red "127.0.0.1:{puerto}"
sea conn = tcp_conectar("127.0.0.1:{puerto}")
tcp_cerrar(conn)
agregar_archivo("orden.txt", "B_inicio\n")
muestra "B_conectado_ok"
mientras verdadero {{
    dormir(50)
}}
"#
        ),
    )
    .unwrap();

    // Declarar B antes que A en lux.toml para verificar también el orden topológico
    fs::write(
        &ruta_man,
        format!(
            r#"
[proyecto]
nombre = "proj_deps"
entrada = "srv_a.lux"

[[servicio]]
nombre = "servicio_b"
entrada = "srv_b.lux"
depende_de = ["servicio_a"]
espera_dependencia_ms = 8000

[[servicio]]
nombre = "servicio_a"
entrada = "srv_a.lux"
salud_tcp = "127.0.0.1:{puerto}"
intervalo_ms = 50
"#
        ),
    )
    .unwrap();

    let child = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("debe arrancar lux servicio iniciar");
    let mut guardia = GuardiaHijo::nuevo(child, dir_estado.clone());

    let estado = esperar_estado(&dir_estado, Duration::from_secs(8), |txt| {
        extraer_campo_str_servicio(txt, "servicio_a", "estado").as_deref() == Some("activo")
            && extraer_campo_str_servicio(txt, "servicio_a", "salud_estado").as_deref()
                == Some("saludable")
            && extraer_campo_str_servicio(txt, "servicio_b", "estado").as_deref() == Some("activo")
    });
    assert_eq!(
        extraer_campo_num_servicio(&estado, "servicio_b", "reinicios"),
        Some(0)
    );

    let limite_orden = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(orden) = fs::read_to_string(tmp.join("orden.txt")) {
            if orden.contains("B_inicio") {
                assert_eq!(
                    orden, "A_listo\nB_inicio\n",
                    "B debió iniciar estrictamente después de A"
                );
                break;
            }
        }
        assert!(
            Instant::now() < limite_orden,
            "No se escribió orden.txt a tiempo"
        );
        thread::sleep(Duration::from_millis(25));
    }

    let limite_log = Instant::now() + Duration::from_secs(3);
    loop {
        if let Ok(log_b) = fs::read_to_string(dir_estado.join("logs/servicio_b.log")) {
            if log_b.contains("B_conectado_ok") {
                break;
            }
        }
        assert!(Instant::now() < limite_log, "B no registró B_conectado_ok");
        thread::sleep(Duration::from_millis(25));
    }

    let detener_out = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("lux servicio detener");
    assert!(detener_out.status.success());
    let st = guardia
        .esperar_fin(Duration::from_secs(5))
        .expect("supervisor debe finalizar limpio");
    assert!(st.success());

    let _ = fs::remove_dir_all(&tmp);
}

#[cfg(unix)]
#[test]
fn e2e_servicio_logs_seguir_rotacion_y_sigterm() {
    let tmp = dir_temp_test("logs_seguir");
    let dir_estado = tmp.join("estado_srv");
    let logs_dir = dir_estado.join("logs");
    fs::create_dir_all(&logs_dir).unwrap();

    let ruta_log = logs_dir.join("streamer.log");
    fs::write(
        &ruta_log,
        "linea_01_antigua\nlinea_02_antigua\nlinea_03_cola\nlinea_04_cola\n",
    )
    .unwrap();

    let mut child = Command::new(lux_bin())
        .args([
            "servicio",
            "logs",
            "streamer",
            "--lineas",
            "2",
            "-f",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("debe iniciar lux servicio logs -f");

    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    let h_lector = thread::spawn(move || {
        let br = BufReader::new(stdout);
        for l in br.lines().map_while(Result::ok) {
            let _ = tx.send(l);
        }
    });

    let recibir = |esperada: &str| {
        let limite = Instant::now() + Duration::from_secs(4);
        while Instant::now() < limite {
            if let Ok(l) = rx.recv_timeout(Duration::from_millis(100)) {
                if l == esperada {
                    return;
                }
            }
        }
        panic!("Tiempo agotado esperando línea '{}'", esperada);
    };

    // Primeras 2 líneas de cola (no debe emitir linea_01/02)
    let p1 = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(p1, "linea_03_cola");
    let p2 = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(p2, "linea_04_cola");

    // Escritura en vivo
    {
        let mut f = OpenOptions::new().append(true).open(&ruta_log).unwrap();
        writeln!(f, "linea_05_vivo").unwrap();
        f.flush().unwrap();
    }
    recibir("linea_05_vivo");

    // Rotación real (rename + archivo nuevo con distinto inodo)
    fs::rename(&ruta_log, logs_dir.join("streamer.log.1")).unwrap();
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&ruta_log)
            .unwrap();
        writeln!(
            f,
            "linea_06_rotada_con_longitud_suficiente_para_probar_truncado"
        )
        .unwrap();
        f.flush().unwrap();
    }
    recibir("linea_06_rotada_con_longitud_suficiente_para_probar_truncado");

    // Truncado in-place (tamaño nuevo < offset anterior)
    {
        let mut f = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&ruta_log)
            .unwrap();
        writeln!(f, "linea_07_truncada").unwrap();
        f.flush().unwrap();
    }
    recibir("linea_07_truncada");

    // Terminar limpio con SIGTERM
    let pid = child.id() as libc::pid_t;
    // SAFETY: pid proviene de un Child vivo propiedad del test; SIGTERM solicita apagado ordenado.
    let rc = unsafe { libc::kill(pid, libc::SIGTERM) };
    assert_eq!(rc, 0);

    let limite = Instant::now() + Duration::from_secs(4);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                assert!(
                    Instant::now() < limite,
                    "lux servicio logs -f no salió con SIGTERM"
                );
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("error esperando fin de logs -f: {}", e),
        }
    };
    assert!(status.success(), "código salida tras SIGTERM: {:?}", status);
    h_lector.join().unwrap();

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_luxb_arranca_y_permisos_bloqueados_rechaza_antes_de_descifrar() {
    let tmp = dir_temp_test("boveda_luxb");
    let home_aislado = tmp.join("home_lux");
    let dir_estado_ok = tmp.join("estado_ok");
    let dir_estado_bad = tmp.join("estado_bad");
    fs::create_dir_all(&home_aislado).unwrap();

    // 1. Generar llave 0600 y compilar servicio .luxb válido
    let ruta_llave = tmp.join("srv.key");
    let out_key = Command::new(lux_bin())
        .args([
            "boveda",
            "generar-llave",
            "-o",
            &ruta_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("generar llave srv");
    assert!(out_key.status.success());

    let src_ok = tmp.join("srv_ok.lux");
    let luxb_ok = tmp.join("srv_ok.luxb");
    fs::write(
        &src_ok,
        r#"
pide consola
pide tiempo
muestra "srv_luxb_arrancado_ok"
mientras verdadero {
    dormir(40)
}
"#,
    )
    .unwrap();
    let out_comp_ok = Command::new(lux_bin())
        .args([
            "compilar",
            &src_ok.to_string_lossy(),
            "--blindar",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "-o",
            &luxb_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("compilar srv_ok.luxb");
    assert!(
        out_comp_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_comp_ok.stderr)
    );
    // Eliminar fuente .lux para garantizar que el servicio ejecuta exclusivamente el .luxb
    fs::remove_file(&src_ok).unwrap();

    let man_ok = tmp.join("lux.toml");
    fs::write(
        &man_ok,
        r#"
[proyecto]
nombre = "srv_luxb_ok"

[seguridad]
permisos_permitidos = ["consola", "tiempo"]

[[servicio]]
nombre = "api_boveda"
entrada = "srv_ok.luxb"
llave_archivo = "srv.key"
reiniciar = "en_fallo"
"#,
    )
    .unwrap();

    let child_ok = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &man_ok.to_string_lossy(),
            "--dir-estado",
            &dir_estado_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("arrancar servicio desde .luxb");
    let mut guardia_ok = GuardiaHijo::nuevo(child_ok, dir_estado_ok.clone());

    let estado_ok = esperar_estado(&dir_estado_ok, Duration::from_secs(6), |txt| {
        extraer_campo_str_servicio(txt, "api_boveda", "estado").as_deref() == Some("activo")
    });
    assert!(extraer_campo_num_servicio(&estado_ok, "api_boveda", "pid").is_some());

    let limite_log = Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(log) = fs::read_to_string(dir_estado_ok.join("logs/api_boveda.log")) {
            if log.contains("srv_luxb_arrancado_ok") {
                break;
            }
        }
        assert!(
            Instant::now() < limite_log,
            "el servicio .luxb no escribió su salida esperada"
        );
        thread::sleep(Duration::from_millis(25));
    }

    let det = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado_ok.to_string_lossy(),
        ])
        .output()
        .expect("detener servicio .luxb");
    assert!(det.status.success());
    let _ = guardia_ok.esperar_fin(Duration::from_secs(4));

    // 2. Servicio .luxb con capacidad prohibida por permisos_bloqueados: rechazado ANTES de descifrar (sin llave)
    let src_bad = tmp.join("srv_bad.lux");
    let luxb_bad = tmp.join("srv_bad.luxb");
    fs::write(
        &src_bad,
        "pide consola\npide red \"ejemplo.com\"\nmuestra \"NO_DEBE_EJECUTARSE\"\n",
    )
    .unwrap();
    let out_comp_bad = Command::new(lux_bin())
        .args([
            "compilar",
            &src_bad.to_string_lossy(),
            "--blindar",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "-o",
            &luxb_bad.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("compilar srv_bad.luxb");
    assert!(out_comp_bad.status.success());
    // Eliminar la llave secreta para demostrar que rechaza ANTES de descifrar
    fs::remove_file(&ruta_llave).unwrap();

    let man_bad = tmp.join("lux_bloqueado.toml");
    fs::write(
        &man_bad,
        r#"
[proyecto]
nombre = "srv_luxb_bad"

[seguridad]
permisos_bloqueados = ["red"]

[[servicio]]
nombre = "srv_prohibido"
entrada = "srv_bad.luxb"
"#,
    )
    .unwrap();

    let child_bad = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &man_bad.to_string_lossy(),
            "--dir-estado",
            &dir_estado_bad.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("arrancar servicio con .luxb bloqueado");
    let mut guardia_bad = GuardiaHijo::nuevo(child_bad, dir_estado_bad.clone());

    let estado_bad = esperar_estado(&dir_estado_bad, Duration::from_secs(6), |txt| {
        extraer_campo_str_servicio(txt, "srv_prohibido", "estado").as_deref() == Some("rechazado")
    });
    assert_eq!(
        extraer_campo_num_servicio(&estado_bad, "srv_prohibido", "pid"),
        None
    );
    let err = extraer_campo_str_servicio(&estado_bad, "srv_prohibido", "ultimo_error")
        .unwrap_or_default();
    assert!(
        err.contains("permisos_bloqueados") && err.contains("red"),
        "debió rechazar por permisos_bloqueados antes de intentar descifrar: {}",
        err
    );

    let det_bad = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado_bad.to_string_lossy(),
        ])
        .output()
        .expect("detener servicio bloqueado");
    assert!(det_bad.status.success());
    let _ = guardia_bad.esperar_fin(Duration::from_secs(4));

    // 3. Servicio con blindar = true y llave_env en [[servicio]] (compila .lux -> .luxb y pasa credencial por env)
    let dir_estado_env = tmp.join("estado_env");
    let out_hex = Command::new(lux_bin())
        .args(["boveda", "generar-llave"])
        .env("HOME", &home_aislado)
        .output()
        .expect("generar llave stdout para servicio");
    assert!(out_hex.status.success());
    let hex_llave = String::from_utf8_lossy(&out_hex.stdout).trim().to_string();

    let src_env = tmp.join("srv_env.lux");
    fs::write(
        &src_env,
        "pide consola\npide tiempo\nmuestra \"srv_blindado_env_ok\"\nmientras verdadero {\n    dormir(40)\n}\n",
    )
    .unwrap();
    let man_env = tmp.join("lux_env.toml");
    fs::write(
        &man_env,
        r#"
[proyecto]
nombre = "srv_luxb_env"

[[servicio]]
nombre = "srv_env"
entrada = "srv_env.lux"
blindar = true
llave_env = "LUX_E2E_SRV_LLAVE"
"#,
    )
    .unwrap();

    let child_env = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &man_env.to_string_lossy(),
            "--dir-estado",
            &dir_estado_env.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .env("LUX_E2E_SRV_LLAVE", &hex_llave)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("arrancar servicio con blindar=true y llave_env");
    let mut guardia_env = GuardiaHijo::nuevo(child_env, dir_estado_env.clone());

    let _ = esperar_estado(&dir_estado_env, Duration::from_secs(6), |txt| {
        extraer_campo_str_servicio(txt, "srv_env", "estado").as_deref() == Some("activo")
    });
    assert!(tmp.join(".lux/servicios/bin/srv_env.luxb").is_file());
    let limite_env_log = Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(log) = fs::read_to_string(dir_estado_env.join("logs/srv_env.log")) {
            if log.contains("srv_blindado_env_ok") {
                break;
            }
        }
        assert!(
            Instant::now() < limite_env_log,
            "srv_env no escribió salida esperada"
        );
        thread::sleep(Duration::from_millis(25));
    }

    let det_env = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado_env.to_string_lossy(),
        ])
        .output()
        .expect("detener servicio env");
    assert!(det_env.status.success());
    let _ = guardia_env.esperar_fin(Duration::from_secs(4));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn e2e_servicio_luxb_llave_remota_y_validacion_previa_a_red() {
    let tmp = dir_temp_test("luxb_remota");
    let home_aislado = tmp.join("home_lux");
    let dir_estado_ok = tmp.join("estado_ok");
    let dir_estado_bad = tmp.join("estado_bad");
    fs::create_dir_all(&home_aislado).unwrap();

    let crear_id = |ruta: &Path| -> String {
        let out = Command::new(lux_bin())
            .args(["identidad", "crear", "--archivo", &ruta.to_string_lossy()])
            .env("HOME", &home_aislado)
            .output()
            .expect("identidad crear");
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| {
                l.strip_prefix("ID completo :")
                    .map(|s| s.trim().to_string())
            })
            .expect("ID completo en stdout")
    };

    let ruta_llave = tmp.join("srv_remoto.key");
    let out_k = Command::new(lux_bin())
        .args([
            "boveda",
            "generar-llave",
            "-o",
            &ruta_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(out_k.status.success());

    let id_srv = tmp.join("vault_srv.key");
    let id_nodo = tmp.join("nodo.key");
    let pub_srv = crear_id(&id_srv);
    let pub_nodo = crear_id(&id_nodo);

    let src_rem = tmp.join("api_remota.lux");
    let luxb_rem = tmp.join("api_remota.luxb");
    fs::write(
        &src_rem,
        "pide consola\npide tiempo\nmuestra \"srv_luxb_remoto_ok\"\nmientras verdadero {\n    dormir(40)\n}\n",
    )
    .unwrap();
    let out_comp = Command::new(lux_bin())
        .args([
            "compilar",
            &src_rem.to_string_lossy(),
            "--blindar",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "-o",
            &luxb_rem.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(
        out_comp.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_comp.stderr)
    );
    fs::remove_file(&src_rem).unwrap();

    // Arrancar servidor LXP/2 de bóveda
    struct GuardiaSimple(Option<Child>);
    impl Drop for GuardiaSimple {
        fn drop(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    let mut srv_proc = Command::new(lux_bin())
        .args([
            "boveda",
            "servir",
            "--escuchar",
            "127.0.0.1:0",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "--permitir",
            &pub_nodo,
            "--boveda",
            &luxb_rem.to_string_lossy(),
            "--clave",
            &id_srv.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("lux boveda servir");
    let stdout_srv = srv_proc.stdout.take().unwrap();
    let _guardia_srv = GuardiaSimple(Some(srv_proc));

    let mut reader = BufReader::new(stdout_srv);
    let mut addr_srv: Option<String> = None;
    let mut linea = String::new();
    while reader.read_line(&mut linea).unwrap() > 0 {
        if let Some(ep) = linea.trim().strip_prefix("Escuchando en    :") {
            addr_srv = Some(ep.trim().to_string());
        } else if linea.trim().starts_with("Nodos permitidos :") {
            break;
        }
        linea.clear();
    }
    let addr_srv = addr_srv.expect("puerto del servidor de bóveda");

    // Borrar llave del disco: el servicio solo puede arrancar pidiéndola en RAM por LXP/2
    fs::remove_file(&ruta_llave).unwrap();

    let man_ok = tmp.join("lux.toml");
    fs::write(
        &man_ok,
        format!(
            r#"
[proyecto]
nombre = "srv_remoto_boveda"

[[servicio]]
nombre = "api_remota"
entrada = "api_remota.luxb"
llave_remota = "{}"
servidor_boveda_pub = "{}"
identidad_nodo = "nodo.key"
reiniciar = "en_fallo"
"#,
            addr_srv, pub_srv
        ),
    )
    .unwrap();

    let child_ok = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &man_ok.to_string_lossy(),
            "--dir-estado",
            &dir_estado_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("arrancar servicio con llave_remota");
    let mut guardia_ok = GuardiaHijo::nuevo(child_ok, dir_estado_ok.clone());

    let estado_ok = esperar_estado(&dir_estado_ok, Duration::from_secs(6), |txt| {
        extraer_campo_str_servicio(txt, "api_remota", "estado").as_deref() == Some("activo")
    });
    assert!(extraer_campo_num_servicio(&estado_ok, "api_remota", "pid").is_some());

    let limite_log = Instant::now() + Duration::from_secs(4);
    loop {
        if let Ok(log) = fs::read_to_string(dir_estado_ok.join("logs/api_remota.log")) {
            if log.contains("srv_luxb_remoto_ok") {
                break;
            }
        }
        assert!(
            Instant::now() < limite_log,
            "el servicio remoto no escribió salida esperada"
        );
        thread::sleep(Duration::from_millis(25));
    }

    let det = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado_ok.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(det.status.success());
    let _ = guardia_ok.esperar_fin(Duration::from_secs(4));

    // Validar que .luxb alterado se rechaza localmente ANTES de abrir conexión TCP remota
    let mut corrupta = fs::read(&luxb_rem).unwrap();
    let idx = corrupta.len() - 12;
    corrupta[idx] ^= 0xFF;
    fs::write(tmp.join("corrupta.luxb"), &corrupta).unwrap();

    let dummy = TcpListener::bind("127.0.0.1:0").unwrap();
    dummy.set_nonblocking(true).unwrap();
    let dummy_addr = dummy.local_addr().unwrap();
    let aceptados = Arc::new(AtomicUsize::new(0));
    let aceptados_c = Arc::clone(&aceptados);
    let stop_dummy = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop_dummy);
    let h_dummy = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            if let Ok((_s, _)) = dummy.accept() {
                aceptados_c.fetch_add(1, Ordering::SeqCst);
            }
            thread::sleep(Duration::from_millis(5));
        }
    });

    let man_bad = tmp.join("lux_bad.toml");
    fs::write(
        &man_bad,
        format!(
            r#"
[proyecto]
nombre = "srv_remoto_corrupto"

[[servicio]]
nombre = "api_corrupta"
entrada = "corrupta.luxb"
llave_remota = "{}"
servidor_boveda_pub = "{}"
identidad_nodo = "nodo.key"
reiniciar = "nunca"
"#,
            dummy_addr, pub_srv
        ),
    )
    .unwrap();

    let child_bad = Command::new(lux_bin())
        .args([
            "servicio",
            "iniciar",
            "--manifiesto",
            &man_bad.to_string_lossy(),
            "--dir-estado",
            &dir_estado_bad.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("arrancar servicio con corrupta.luxb");
    let mut guardia_bad = GuardiaHijo::nuevo(child_bad, dir_estado_bad.clone());

    let estado_bad = esperar_estado(&dir_estado_bad, Duration::from_secs(5), |txt| {
        extraer_campo_str_servicio(txt, "api_corrupta", "estado").as_deref() == Some("rechazado")
    });
    assert_eq!(
        extraer_campo_str_servicio(&estado_bad, "api_corrupta", "estado").as_deref(),
        Some("rechazado")
    );
    let _ = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado_bad.to_string_lossy(),
        ])
        .output();
    let _ = guardia_bad.esperar_fin(Duration::from_secs(3));

    stop_dummy.store(true, Ordering::Relaxed);
    let _ = h_dummy.join();
    assert_eq!(
        aceptados.load(Ordering::SeqCst),
        0,
        "servicio con .luxb adulterado no debe contactar la red"
    );

    drop(_guardia_srv);
    let _ = fs::remove_dir_all(&tmp);
}
