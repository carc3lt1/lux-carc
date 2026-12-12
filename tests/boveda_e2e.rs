use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn lux_bin() -> &'static str {
    env!("CARGO_BIN_EXE_lux")
}

fn dir_temp(nombre: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "lux_boveda_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn e2e_boveda_flujo_completo_cli() {
    let dir = dir_temp("flujo_cli");
    let home_aislado = dir.join("home_lux");
    fs::create_dir_all(&home_aislado).unwrap();

    let ruta_llave = dir.join("app.key");
    let ruta_otra_llave = dir.join("otra.key");
    let ruta_lux = dir.join("app.lux");
    let ruta_luxb = dir.join("app.luxb");

    // 1. Generar llave en stdout (64 chars hex) y en archivo con 0600
    let out_stdout = Command::new(lux_bin())
        .args(["boveda", "generar-llave"])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux boveda generar-llave stdout");
    assert!(
        out_stdout.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_stdout.stderr)
    );
    let hex_stdout = String::from_utf8_lossy(&out_stdout.stdout);
    assert_eq!(hex_stdout.trim().len(), 64);

    let out_key = Command::new(lux_bin())
        .args([
            "boveda",
            "generar-llave",
            "-o",
            &ruta_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux boveda generar-llave -o");
    assert!(
        out_key.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_key.stderr)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modo = fs::metadata(&ruta_llave).unwrap().permissions().mode() & 0o777;
        assert_eq!(modo, 0o600, "la llave generada debe quedar con modo 0600");
    }

    // 2. Compilar --blindar directamente a .luxb
    fs::write(
        &ruta_lux,
        "pide consola\nmuestra \"boveda_e2e_ok:\" + a_texto(21 * 2)\n",
    )
    .unwrap();

    let out_comp = Command::new(lux_bin())
        .args([
            "compilar",
            &ruta_lux.to_string_lossy(),
            "--blindar",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "--autor",
            "CARC3LT-E2E",
            "-o",
            &ruta_luxb.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux compilar --blindar");
    assert!(
        out_comp.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_comp.stderr)
    );
    let bytes_luxb = fs::read(&ruta_luxb).unwrap();
    assert!(bytes_luxb.starts_with(b"LUX\xCF\x80\x01"));

    // 3. lux verificar app.luxb sin clave secreta ni descifrado
    let out_verif = Command::new(lux_bin())
        .args(["verificar", &ruta_luxb.to_string_lossy()])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux verificar app.luxb");
    assert!(
        out_verif.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_verif.stderr)
    );
    let txt_verif = String::from_utf8_lossy(&out_verif.stdout);
    assert!(txt_verif.contains("VÁLIDA"), "{}", txt_verif);
    assert!(txt_verif.contains("CARC3LT-E2E"), "{}", txt_verif);
    assert!(txt_verif.contains("Llave256"), "{}", txt_verif);
    assert!(txt_verif.contains("consola"), "{}", txt_verif);

    // 4. lux inspeccionar app.luxb
    let out_insp = Command::new(lux_bin())
        .args(["inspeccionar", &ruta_luxb.to_string_lossy()])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux inspeccionar app.luxb");
    assert!(
        out_insp.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_insp.stderr)
    );
    let txt_insp = String::from_utf8_lossy(&out_insp.stdout);
    assert!(txt_insp.contains("CARC3LT-E2E"), "{}", txt_insp);
    assert!(txt_insp.contains("Llave256"), "{}", txt_insp);

    // 5. lux auditar app.luxb --json sin clave secreta
    let out_aud = Command::new(lux_bin())
        .args(["auditar", &ruta_luxb.to_string_lossy(), "--json"])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux auditar app.luxb --json");
    assert!(
        out_aud.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_aud.stderr)
    );
    let txt_aud = String::from_utf8_lossy(&out_aud.stdout);
    assert!(txt_aud.contains("\"formato\": \"luxb\""), "{}", txt_aud);
    assert!(txt_aud.contains("\"firma_valida\": true"), "{}", txt_aud);
    assert!(txt_aud.contains("\"modo\": \"Llave256\""), "{}", txt_aud);
    assert!(
        txt_aud.contains("\"permisos_aad\": \"consola\""),
        "{}",
        txt_aud
    );
    assert!(txt_aud.contains("\"consola\": true"), "{}", txt_aud);

    // 6. lux correr app.luxb --llave-archivo ... (éxito)
    let out_run = Command::new(lux_bin())
        .args([
            "correr",
            &ruta_luxb.to_string_lossy(),
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux correr app.luxb");
    assert!(
        out_run.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_run.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out_run.stdout),
        "boveda_e2e_ok:42\n"
    );

    // 7. lux correr app.luxb con llave incorrecta -> fallo controlado
    let out_k2 = Command::new(lux_bin())
        .args([
            "boveda",
            "generar-llave",
            "-o",
            &ruta_otra_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("generar otra llave");
    assert!(out_k2.status.success());

    let out_bad_key = Command::new(lux_bin())
        .args([
            "correr",
            &ruta_luxb.to_string_lossy(),
            "--llave-archivo",
            &ruta_otra_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux correr con llave incorrecta");
    assert!(!out_bad_key.status.success());
    let err_bad_key = String::from_utf8_lossy(&out_bad_key.stderr);
    assert!(
        err_bad_key.contains("descifrando bóveda"),
        "{}",
        err_bad_key
    );

    // 8. Alterar 1 byte en app.luxb -> rechazo inmediato antes de descifrar
    let ruta_tampered = dir.join("app_alterada.luxb");
    let mut alterado = bytes_luxb;
    let idx = alterado.len() - 80;
    alterado[idx] ^= 0x01;
    fs::write(&ruta_tampered, &alterado).unwrap();

    let out_tamper_ver = Command::new(lux_bin())
        .args(["verificar", &ruta_tampered.to_string_lossy()])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux verificar alterada");
    assert!(!out_tamper_ver.status.success());

    let out_tamper_run = Command::new(lux_bin())
        .args([
            "correr",
            &ruta_tampered.to_string_lossy(),
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .expect("lux correr alterada");
    assert!(!out_tamper_run.status.success());
    let err_tamper = String::from_utf8_lossy(&out_tamper_run.stderr);
    assert!(err_tamper.contains("Firma Ed25519"), "{}", err_tamper);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn e2e_boveda_sellar_wasm_construir_toml_y_envs() {
    let dir = dir_temp("toml_y_envs");
    let home_aislado = dir.join("home_lux");
    fs::create_dir_all(&home_aislado).unwrap();

    // 1. Generar llave en stdout para probar --llave-env
    let out_hex = Command::new(lux_bin())
        .args(["boveda", "generar-llave"])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(out_hex.status.success());
    let hex_llave = String::from_utf8_lossy(&out_hex.stdout).trim().to_string();

    let ruta_lux = dir.join("main.lux");
    let ruta_wasm = dir.join("crudo.wasm");
    let ruta_sellar_luxb = dir.join("sellado.luxb");
    fs::write(&ruta_lux, "pide consola\nmuestra \"ok_env_y_toml\"\n").unwrap();

    let out_comp = Command::new(lux_bin())
        .args([
            "compilar",
            &ruta_lux.to_string_lossy(),
            &ruta_wasm.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(out_comp.status.success());

    // 2. lux boveda sellar <wasm> -o <luxb> --llave-env
    let out_sellar = Command::new(lux_bin())
        .args([
            "boveda",
            "sellar",
            &ruta_wasm.to_string_lossy(),
            "-o",
            &ruta_sellar_luxb.to_string_lossy(),
            "--llave-env",
            "LUX_TEST_BOVEDA_HEX",
        ])
        .env("HOME", &home_aislado)
        .env("LUX_TEST_BOVEDA_HEX", &hex_llave)
        .output()
        .unwrap();
    assert!(
        out_sellar.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_sellar.stderr)
    );

    let out_run_env = Command::new(lux_bin())
        .args([
            "ejecutar",
            &ruta_sellar_luxb.to_string_lossy(),
            "--llave-env",
            "LUX_TEST_BOVEDA_HEX",
        ])
        .env("HOME", &home_aislado)
        .env("LUX_TEST_BOVEDA_HEX", &hex_llave)
        .output()
        .unwrap();
    assert!(
        out_run_env.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_run_env.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out_run_env.stdout),
        "ok_env_y_toml\n"
    );

    // 3. lux.toml con [construccion] blindar = true y frase_env -> emite .luxb sin pasar -o
    let ruta_man = dir.join("lux.toml");
    fs::write(
        &ruta_man,
        r#"
[proyecto]
nombre = "demo_boveda"
entrada = "main.lux"

[construccion]
blindar = true
frase_env = "LUX_TEST_FRASE"

[seguridad]
autor_firma = "CARC3LT-TOML"
permisos_permitidos = ["consola"]
"#,
    )
    .unwrap();

    let out_build = Command::new(lux_bin())
        .args(["construir", "--manifiesto", &ruta_man.to_string_lossy()])
        .env("HOME", &home_aislado)
        .env("LUX_TEST_FRASE", "frase-ultrasecreta-v47")
        .output()
        .unwrap();
    assert!(
        out_build.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_build.stderr)
    );
    let salida_boveda = dir.join("demo_boveda.luxb");
    assert!(
        salida_boveda.is_file(),
        "lux construir --blindar debe usar extensión .luxb por defecto"
    );

    let out_ver_f = Command::new(lux_bin())
        .args(["verificar", &salida_boveda.to_string_lossy()])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(out_ver_f.status.success());
    let txt_ver_f = String::from_utf8_lossy(&out_ver_f.stdout);
    assert!(txt_ver_f.contains("FrasePbkdf2"), "{}", txt_ver_f);
    assert!(txt_ver_f.contains("600000"), "{}", txt_ver_f);
    assert!(txt_ver_f.contains("CARC3LT-TOML"), "{}", txt_ver_f);

    let out_correr_man = Command::new(lux_bin())
        .args(["correr", "--manifiesto", &ruta_man.to_string_lossy()])
        .env("HOME", &home_aislado)
        .env("LUX_TEST_FRASE", "frase-ultrasecreta-v47")
        .output()
        .unwrap();
    assert!(
        out_correr_man.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_correr_man.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out_correr_man.stdout),
        "ok_env_y_toml\n"
    );

    // 4. Bóveda con permiso no autorizado bloqueada por [seguridad] ANTES de descifrar (incluso sin clave)
    let lux_red = dir.join("con_red.lux");
    let luxb_red = dir.join("con_red.luxb");
    fs::write(
        &lux_red,
        "pide consola\npide red \"ejemplo.com\"\nmuestra \"prohibido\"\n",
    )
    .unwrap();
    let out_red_comp = Command::new(lux_bin())
        .args([
            "compilar",
            &lux_red.to_string_lossy(),
            "--blindar",
            "--llave-env",
            "LUX_TEST_BOVEDA_HEX",
            "-o",
            &luxb_red.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .env("LUX_TEST_BOVEDA_HEX", &hex_llave)
        .output()
        .unwrap();
    assert!(out_red_comp.status.success());

    let out_bloqueado = Command::new(lux_bin())
        .args([
            "correr",
            "--manifiesto",
            &ruta_man.to_string_lossy(),
            &luxb_red.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(!out_bloqueado.status.success());
    let err_bloq = String::from_utf8_lossy(&out_bloqueado.stderr);
    assert!(
        err_bloq.contains("permisos_permitidos") && err_bloq.contains("red"),
        "debió rechazar por política de permisos antes de descifrar: {}",
        err_bloq
    );

    let _ = fs::remove_dir_all(&dir);
}

struct GuardiaServidorRemoto(Option<Child>);

impl Drop for GuardiaServidorRemoto {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn crear_identidad_cli(ruta: &Path, home: &Path) -> String {
    let out = Command::new(lux_bin())
        .args(["identidad", "crear", "--archivo", &ruta.to_string_lossy()])
        .env("HOME", home)
        .output()
        .expect("lux identidad crear");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let txt = String::from_utf8_lossy(&out.stdout);
    for linea in txt.lines() {
        if let Some(id) = linea.strip_prefix("ID completo :") {
            return id.trim().to_string();
        }
    }
    panic!("No se encontró 'ID completo :' en salida: {}", txt);
}

#[test]
fn e2e_boveda_desbloqueo_remoto_lxp2_cli() {
    let dir = dir_temp("remoto_lxp2");
    let home_aislado = dir.join("home_lux");
    fs::create_dir_all(&home_aislado).unwrap();

    let ruta_llave = dir.join("vault.key");
    let out_key = Command::new(lux_bin())
        .args([
            "boveda",
            "generar-llave",
            "-o",
            &ruta_llave.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(out_key.status.success());

    let id_srv = dir.join("srv.key");
    let id_nodo_ok = dir.join("nodo_ok.key");
    let id_nodo_mal = dir.join("nodo_mal.key");
    let id_mitm = dir.join("mitm.key");
    let pub_srv = crear_identidad_cli(&id_srv, &home_aislado);
    let pub_nodo_ok = crear_identidad_cli(&id_nodo_ok, &home_aislado);
    let _pub_nodo_mal = crear_identidad_cli(&id_nodo_mal, &home_aislado);
    let pub_mitm = crear_identidad_cli(&id_mitm, &home_aislado);

    let lux_a = dir.join("app_a.lux");
    let luxb_a = dir.join("app_a.luxb");
    fs::write(
        &lux_a,
        "pide consola\nmuestra \"remoto_ram_ok:\" + a_texto(6 * 7)\n",
    )
    .unwrap();
    let out_a = Command::new(lux_bin())
        .args([
            "compilar",
            &lux_a.to_string_lossy(),
            "--blindar",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "-o",
            &luxb_a.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(
        out_a.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );

    let lux_b = dir.join("app_b.lux");
    let luxb_b = dir.join("app_b.luxb");
    fs::write(&lux_b, "pide consola\nmuestra \"app_b_distinta\"\n").unwrap();
    let out_b = Command::new(lux_bin())
        .args([
            "compilar",
            &lux_b.to_string_lossy(),
            "--blindar",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "-o",
            &luxb_b.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(out_b.status.success());

    // Servidor de bóveda atado a la huella de app_a.luxb y lista blanca pub_nodo_ok
    let mut srv_child = Command::new(lux_bin())
        .args([
            "boveda",
            "servir",
            "--escuchar",
            "127.0.0.1:0",
            "--llave-archivo",
            &ruta_llave.to_string_lossy(),
            "--permitir",
            &pub_nodo_ok,
            "--boveda",
            &luxb_a.to_string_lossy(),
            "--clave",
            &id_srv.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("lux boveda servir");

    let stdout_srv = srv_child.stdout.take().unwrap();
    let _guardia_srv = GuardiaServidorRemoto(Some(srv_child));
    let mut reader = BufReader::new(stdout_srv);
    let mut addr_srv: Option<String> = None;
    let mut pub_srv_impreso: Option<String> = None;
    let mut linea = String::new();
    while reader.read_line(&mut linea).unwrap() > 0 {
        if let Some(ep) = linea.trim().strip_prefix("Escuchando en    :") {
            addr_srv = Some(ep.trim().to_string());
        } else if let Some(pk) = linea.trim().strip_prefix("Identidad pub    :") {
            pub_srv_impreso = Some(pk.trim().to_string());
        } else if linea.trim().starts_with("Nodos permitidos :") {
            break;
        }
        linea.clear();
    }
    let addr_srv = addr_srv.expect("no se obtuvo dirección de escucha");
    assert_eq!(pub_srv_impreso.as_deref(), Some(pub_srv.as_str()));

    // Eliminar vault.key del disco para demostrar que lux correr desbloquea solo en RAM
    fs::remove_file(&ruta_llave).unwrap();

    // 1. Éxito en RAM sin archivo llave local
    let out_ok = Command::new(lux_bin())
        .args([
            "correr",
            &luxb_a.to_string_lossy(),
            "--llave-remota",
            &addr_srv,
            "--servidor-pub",
            &pub_srv,
            "--identidad-nodo",
            &id_nodo_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(
        out_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out_ok.stdout),
        "remoto_ram_ok:42\n"
    );

    // 2. Nodo no autorizado recibe rechazo 403
    let out_no_auth = Command::new(lux_bin())
        .args([
            "correr",
            &luxb_a.to_string_lossy(),
            "--llave-remota",
            &addr_srv,
            "--servidor-pub",
            &pub_srv,
            "--identidad-nodo",
            &id_nodo_mal.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(!out_no_auth.status.success());
    let err_no_auth = String::from_utf8_lossy(&out_no_auth.stderr);
    assert!(
        err_no_auth.contains("403") || err_no_auth.to_lowercase().contains("autorizado"),
        "se esperaba rechazo 403, stderr: {}",
        err_no_auth
    );

    // 3. Anti-MITM: clave pública esperada del servidor incorrecta
    let out_mitm = Command::new(lux_bin())
        .args([
            "correr",
            &luxb_a.to_string_lossy(),
            "--llave-remota",
            &addr_srv,
            "--servidor-pub",
            &pub_mitm,
            "--identidad-nodo",
            &id_nodo_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(!out_mitm.status.success());

    // 4. Huella distinta: app_b.luxb no corresponde a app_a.luxb
    let out_huella = Command::new(lux_bin())
        .args([
            "correr",
            &luxb_b.to_string_lossy(),
            "--llave-remota",
            &addr_srv,
            "--servidor-pub",
            &pub_srv,
            "--identidad-nodo",
            &id_nodo_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    assert!(!out_huella.status.success());

    // 5. Validación local previa a red: 1 bit alterado debe fallar sin intentar conectar
    let mut corrupta = fs::read(&luxb_a).unwrap();
    let idx = corrupta.len() - 10;
    corrupta[idx] ^= 0x01;
    let ruta_corrupta = dir.join("corrupta.luxb");
    fs::write(&ruta_corrupta, &corrupta).unwrap();

    let dummy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    dummy_listener.set_nonblocking(true).unwrap();
    let dummy_addr = dummy_listener.local_addr().unwrap();
    let aceptados = Arc::new(AtomicUsize::new(0));
    let aceptados_c = Arc::clone(&aceptados);
    let stop_dummy = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop_dummy);
    let h_dummy = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            if let Ok((_s, _)) = dummy_listener.accept() {
                aceptados_c.fetch_add(1, Ordering::SeqCst);
            }
            thread::sleep(Duration::from_millis(5));
        }
    });

    let out_corrupta = Command::new(lux_bin())
        .args([
            "correr",
            &ruta_corrupta.to_string_lossy(),
            "--llave-remota",
            &dummy_addr.to_string(),
            "--servidor-pub",
            &pub_srv,
            "--identidad-nodo",
            &id_nodo_ok.to_string_lossy(),
        ])
        .env("HOME", &home_aislado)
        .output()
        .unwrap();
    stop_dummy.store(true, Ordering::Relaxed);
    let _ = h_dummy.join();
    assert!(!out_corrupta.status.success());
    assert_eq!(
        aceptados.load(Ordering::SeqCst),
        0,
        "bóveda alterada no debe abrir conexión TCP hacia el servidor remoto"
    );

    drop(_guardia_srv);
    let _ = fs::remove_dir_all(&dir);
}
