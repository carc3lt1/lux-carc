use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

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
        .args(["boveda", "generar-llave", "-o", &ruta_llave.to_string_lossy()])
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
    assert!(txt_aud.contains("\"permisos_aad\": \"consola\""), "{}", txt_aud);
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
    assert_eq!(String::from_utf8_lossy(&out_run.stdout), "boveda_e2e_ok:42\n");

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
    assert!(err_bad_key.contains("descifrando bóveda"), "{}", err_bad_key);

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
