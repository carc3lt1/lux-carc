use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn lux_bin() -> &'static str {
    env!("CARGO_BIN_EXE_lux")
}

fn dir_temp(nombre: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "lux_vigilar_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

struct ProcesoVigilado {
    child: Option<Child>,
    stdout_buf: Arc<Mutex<String>>,
    stderr_buf: Arc<Mutex<String>>,
    hilo_out: Option<JoinHandle<()>>,
    hilo_err: Option<JoinHandle<()>>,
}

impl ProcesoVigilado {
    fn iniciar(args: &[&str]) -> Self {
        let mut child = Command::new(lux_bin())
            .args(args)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("no se pudo iniciar lux vigilar");

        let stdout_buf = Arc::new(Mutex::new(String::new()));
        let stderr_buf = Arc::new(Mutex::new(String::new()));

        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        let out_c = Arc::clone(&stdout_buf);
        let err_c = Arc::clone(&stderr_buf);

        let hilo_out = thread::spawn(move || {
            let mut r = out;
            let mut chunk = [0u8; 1024];
            while let Ok(n) = r.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let txt = String::from_utf8_lossy(&chunk[..n]);
                if let Ok(mut g) = out_c.lock() {
                    g.push_str(&txt);
                }
            }
        });

        let hilo_err = thread::spawn(move || {
            let mut r = err;
            let mut chunk = [0u8; 1024];
            while let Ok(n) = r.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let txt = String::from_utf8_lossy(&chunk[..n]);
                if let Ok(mut g) = err_c.lock() {
                    g.push_str(&txt);
                }
            }
        });

        Self {
            child: Some(child),
            stdout_buf,
            stderr_buf,
            hilo_out: Some(hilo_out),
            hilo_err: Some(hilo_err),
        }
    }

    fn stdout(&self) -> String {
        self.stdout_buf
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn stderr(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn sigue_vivo(&mut self) -> bool {
        matches!(
            self.child.as_mut().and_then(|c| c.try_wait().ok()),
            Some(None)
        )
    }

    fn esperar_stdout(&self, patron: &str, timeout: Duration) {
        let limite = Instant::now() + timeout;
        while Instant::now() < limite {
            if self.stdout().contains(patron) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "Timeout esperando '{}' en stdout.\nstdout:\n{}\nstderr:\n{}",
            patron,
            self.stdout(),
            self.stderr()
        );
    }

    fn esperar_stderr(&self, patron: &str, timeout: Duration) {
        let limite = Instant::now() + timeout;
        while Instant::now() < limite {
            if self.stderr().contains(patron) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!(
            "Timeout esperando '{}' en stderr.\nstdout:\n{}\nstderr:\n{}",
            patron,
            self.stdout(),
            self.stderr()
        );
    }

    fn terminar_limpio(&mut self, timeout: Duration) -> ExitStatus {
        let mut child = self.child.take().expect("proceso ya terminado");
        #[cfg(unix)]
        // SAFETY: child.id() corresponde al subproceso vivo de lux vigilar antes de wait().
        unsafe {
            let pid = child.id() as libc::pid_t;
            libc::kill(pid, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        {
            let _ = child.kill();
        }

        let limite = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= limite {
                        let _ = child.kill();
                        let _ = child.wait();
                        panic!(
                            "Timeout esperando apagado limpio de lux vigilar.\nstdout:\n{}\nstderr:\n{}",
                            self.stdout(),
                            self.stderr()
                        );
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("Error esperando proceso: {}", e),
            }
        };

        if let Some(h) = self.hilo_out.take() {
            let _ = h.join();
        }
        if let Some(h) = self.hilo_err.take() {
            let _ = h.join();
        }
        status
    }
}

impl Drop for ProcesoVigilado {
    fn drop(&mut self) {
        if let Some(mut c) = self.child.take() {
            #[cfg(unix)]
            // SAFETY: c es un subproceso vivo propiedad del guard Drop del test.
            unsafe {
                libc::kill(c.id() as libc::pid_t, libc::SIGTERM);
            }
            let limite = Instant::now() + Duration::from_millis(800);
            while Instant::now() < limite {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            if matches!(c.try_wait(), Ok(None)) {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
        if let Some(h) = self.hilo_out.take() {
            let _ = h.join();
        }
        if let Some(h) = self.hilo_err.take() {
            let _ = h.join();
        }
    }
}

#[test]
fn e2e_vigilar_hotswap_preserva_estado_diagnostica_y_recupera() {
    let dir = dir_temp("hotswap");
    let archivo = dir.join("srv.lux");
    fs::write(
        &archivo,
        r#"pide consola
pide estado
pide tiempo

si no estado_existe("sesion") {
    estado_guardar("sesion", "token_vivo_123")
}
muestra "HOTSWAP_V1:" + estado_leer("sesion")
mientras no recarga_pendiente() {
    dormir(25)
}
"#,
    )
    .unwrap();

    let archivo_str = archivo.to_string_lossy().to_string();
    let mut proc = ProcesoVigilado::iniciar(&[
        "vigilar",
        &archivo_str,
        "--espera-ms",
        "50",
        "--intervalo-ms",
        "40",
    ]);

    proc.esperar_stdout("HOTSWAP_V1:token_vivo_123", Duration::from_secs(6));

    // Introducir error de compilación -> debe imprimir diagnóstico visual (^^^) sin matar el watcher ni el ciclo v1
    fs::write(&archivo, "pide consola\nsea x = simbolo_invalido\n").unwrap();
    proc.esperar_stderr("^^^", Duration::from_secs(6));
    assert!(
        proc.sigue_vivo(),
        "lux vigilar Hot-Swap no debe morir ante error de compilación"
    );

    // Corregir con v2 -> debe hacer Hot-Swap preservando EstadoHost ('token_vivo_123')
    fs::write(
        &archivo,
        r#"pide consola
pide estado
pide tiempo

muestra "HOTSWAP_V2:" + estado_leer("sesion")
mientras no recarga_pendiente() {
    dormir(25)
}
"#,
    )
    .unwrap();
    proc.esperar_stdout("HOTSWAP_V2:token_vivo_123", Duration::from_secs(6));
    proc.esperar_stderr("Actualizado en caliente a v2", Duration::from_secs(6));

    let st = proc.terminar_limpio(Duration::from_secs(4));
    #[cfg(unix)]
    assert!(
        st.success(),
        "cierre limpio esperado con código 0: {:?}",
        st
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_vigilar_reiniciar_subproceso_error_y_apagado_limpio() {
    let dir = dir_temp("reiniciar");
    let archivo = dir.join("app.lux");
    fs::write(&archivo, "pide consola\nmuestra \"REINICIAR_CICLO_1\"\n").unwrap();

    let archivo_str = archivo.to_string_lossy().to_string();
    let mut proc = ProcesoVigilado::iniciar(&[
        "vigilar",
        "--reiniciar",
        &archivo_str,
        "--espera-ms",
        "50",
        "--intervalo-ms",
        "40",
    ]);

    proc.esperar_stdout("REINICIAR_CICLO_1", Duration::from_secs(6));

    fs::write(&archivo, "pide consola\nmuestra \"REINICIAR_CICLO_2\"\n").unwrap();
    proc.esperar_stdout("REINICIAR_CICLO_2", Duration::from_secs(6));

    // Error de sintaxis -> diagnóstico sin morir
    fs::write(&archivo, "pide consola\nmuestra (\n").unwrap();
    proc.esperar_stderr("2 | muestra (", Duration::from_secs(6));
    assert!(proc.sigue_vivo(), "no debe morir tras error de sintaxis");

    // Error de símbolo -> diagnóstico visual (^^^) sin morir
    fs::write(&archivo, "pide consola\nsea x = simbolo_invalido\n").unwrap();
    proc.esperar_stderr("^^^", Duration::from_secs(6));
    assert!(proc.sigue_vivo(), "no debe morir tras error de símbolo");

    // Recuperar con un proceso hijo en bucle largo para validar apagado limpio con SIGTERM
    fs::write(
        &archivo,
        "pide consola\npide tiempo\nmuestra \"HIJO_LARGO_LISTO\"\nmientras verdadero {\n    dormir(50)\n}\n",
    )
    .unwrap();
    proc.esperar_stdout("HIJO_LARGO_LISTO", Duration::from_secs(6));

    // Al enviar SIGTERM, --reiniciar debe matar al grupo de procesos hijo, cerrar los pipes y salir con 0
    let st = proc.terminar_limpio(Duration::from_secs(4));
    #[cfg(unix)]
    assert!(
        st.success(),
        "cierre limpio esperado con código 0: {:?}",
        st
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_vigilar_probar_fallo_a_exito() {
    let dir = dir_temp("probar");
    let prueba = dir.join("calc_prueba.lux");
    fs::write(
        &prueba,
        "funcion prueba_suma() {\n    afirmar_igual(1 + 1, 3)\n}\n",
    )
    .unwrap();

    let dir_str = dir.to_string_lossy().to_string();
    let mut proc = ProcesoVigilado::iniciar(&[
        "vigilar",
        "--probar",
        &dir_str,
        "--espera-ms",
        "50",
        "--intervalo-ms",
        "40",
    ]);

    proc.esperar_stdout("[FALLO]", Duration::from_secs(6));
    proc.esperar_stderr("Pruebas con fallos", Duration::from_secs(6));
    assert!(
        proc.sigue_vivo(),
        "debe seguir vigilando tras fallo en pruebas"
    );

    fs::write(
        &prueba,
        "funcion prueba_suma() {\n    afirmar_igual(1 + 1, 2)\n}\n",
    )
    .unwrap();
    proc.esperar_stdout("[OK]", Duration::from_secs(6));
    proc.esperar_stderr("Pruebas en verde", Duration::from_secs(6));

    let st = proc.terminar_limpio(Duration::from_secs(4));
    #[cfg(unix)]
    assert!(
        st.success(),
        "cierre limpio esperado con código 0: {:?}",
        st
    );

    let _ = fs::remove_dir_all(&dir);
}

fn esperar_condicion_archivo<F>(ruta: &Path, timeout: Duration, mut pred: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let limite = Instant::now() + timeout;
    let mut ultimo = String::new();
    while Instant::now() < limite {
        if let Ok(txt) = fs::read_to_string(ruta) {
            if pred(&txt) {
                return txt;
            }
            ultimo = txt;
        }
        thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "Timeout esperando condición en '{}'. Último contenido:\n{}",
        ruta.display(),
        ultimo
    );
}

#[test]
fn e2e_vigilar_servicio_verifica_antes_de_recargar() {
    let dir = dir_temp("servicio");
    let dir_estado = dir.join(".lux").join("servicios");
    let ruta_man = dir.join("lux.toml");
    let ruta_srv = dir.join("srv.lux");

    fs::write(
        &ruta_srv,
        "pide consola\npide tiempo\nmuestra \"SRV_V1\"\nmientras verdadero {\n    dormir(50)\n}\n",
    )
    .unwrap();

    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "demo_vigilar_srv"
entrada = "srv.lux"
salida = "dist/srv.wasm"

[seguridad]
permisos_permitidos = ["consola", "tiempo"]

[[servicio]]
nombre = "api"
entrada = "srv.lux"
reiniciar = "en_fallo"
"#,
    )
    .unwrap();

    let mut sup = Command::new(lux_bin())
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
        .expect("iniciar supervisor");

    let estado_ruta = dir_estado.join("estado.json");
    let log_ruta = dir_estado.join("logs/api.log");
    let estado_inicial = esperar_condicion_archivo(&estado_ruta, Duration::from_secs(6), |txt| {
        txt.contains("\"estado\": \"activo\"")
    });
    esperar_condicion_archivo(&log_ruta, Duration::from_secs(6), |txt| {
        txt.contains("SRV_V1")
    });

    let mut vigilante = ProcesoVigilado::iniciar(&[
        "vigilar",
        "--servicio",
        "--manifiesto",
        &ruta_man.to_string_lossy(),
        "--espera-ms",
        "50",
        "--intervalo-ms",
        "40",
    ]);
    vigilante.esperar_stderr("Modo servicio seguro", Duration::from_secs(5));

    fs::write(
        &ruta_srv,
        "pide consola\npide tiempo\npide red \"ejemplo.com\"\nmuestra \"BLOQUEADO\"\n",
    )
    .unwrap();
    vigilante.esperar_stderr("servicios vivos no se modificaron", Duration::from_secs(6));
    let estado_tras_fallo = fs::read_to_string(&estado_ruta).unwrap();
    assert_eq!(
        estado_tras_fallo.lines().find(|l| l.contains("\"pid\"")),
        estado_inicial.lines().find(|l| l.contains("\"pid\"")),
        "el servicio vivo no debió reiniciarse ni recargarse tras verificación fallida"
    );

    fs::write(
        &ruta_srv,
        "pide consola\npide tiempo\nmuestra \"SRV_V2\"\nmientras verdadero {\n    dormir(50)\n}\n",
    )
    .unwrap();
    vigilante.esperar_stderr("servicios recargados", Duration::from_secs(6));
    esperar_condicion_archivo(&log_ruta, Duration::from_secs(6), |txt| {
        txt.contains("SRV_V2")
    });

    let st_vig = vigilante.terminar_limpio(Duration::from_secs(4));
    #[cfg(unix)]
    assert!(st_vig.success(), "cierre limpio esperado: {:?}", st_vig);

    let detener = Command::new(lux_bin())
        .args([
            "servicio",
            "detener",
            "--dir-estado",
            &dir_estado.to_string_lossy(),
        ])
        .output()
        .expect("detener supervisor");
    assert!(detener.status.success());
    let _ = sup.wait();
    let _ = fs::remove_dir_all(&dir);
}
