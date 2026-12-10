use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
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
        extraer_campo_str_servicio(txt, "srv_restringido", "estado").as_deref()
            == Some("rechazado")
    });
    assert_eq!(
        extraer_campo_num_servicio(&estado, "srv_restringido", "pid"),
        None
    );
    let err = extraer_campo_str_servicio(&estado, "srv_restringido", "ultimo_error")
        .unwrap_or_default();
    assert!(err.contains("red"), "error esperado sobre 'red': {}", err);
    assert!(
        !tmp
            .join(".lux/servicios/bin/srv_restringido.wasm")
            .exists(),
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
        assert!(Instant::now() < limite_log, "svc1 no escribió su entorno en el log");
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
