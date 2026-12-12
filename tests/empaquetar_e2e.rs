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
        "lux_v500_pack_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn test_v500_empaquetar_e2e_autonomo_argumentos_y_integridad() {
    let dir = dir_temp("autonomo");
    let src = dir.join("mi_cli.lux");
    fs::write(
        &src,
        "pide consola\npide sistema\n\nsea args = argumentos()\nmuestra \"ARGS:\" + a_texto(longitud(args)) + \"|\" + args[0] + \"|\" + args[1]\n",
    )
    .unwrap();

    // 1. Empaquetar .lux sin -o (nombre base automático) y ejecutar directamente con argumentos
    let pack_out = Command::new(lux_bin())
        .current_dir(&dir)
        .args(["empaquetar", "mi_cli.lux"])
        .output()
        .expect("ejecutar lux empaquetar .lux");
    assert!(
        pack_out.status.success(),
        "lux empaquetar falló:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&pack_out.stdout),
        String::from_utf8_lossy(&pack_out.stderr)
    );
    let pack_stdout = String::from_utf8_lossy(&pack_out.stdout);
    assert!(
        pack_stdout.contains("Binario autónomo generado"),
        "stdout: {}",
        pack_stdout
    );

    let bin_defecto = dir.join(if cfg!(windows) {
        "mi_cli.exe"
    } else {
        "mi_cli"
    });
    assert!(
        bin_defecto.is_file(),
        "debe crear binario autónomo '{}'",
        bin_defecto.display()
    );

    let run_out = Command::new(&bin_defecto)
        .args(["hola", "v5"])
        .output()
        .expect("ejecutar binario autónomo directamente");
    assert!(
        run_out.status.success(),
        "el binario autónomo falló:\nstderr:\n{}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_out.stdout), "ARGS:2|hola|v5\n");

    // 2. Empaquetar desde .wasm compilado con -o y verificar ejecución con argumentos
    let wasm_path = dir.join("compilado.wasm");
    let comp_out = Command::new(lux_bin())
        .args([
            "compilar",
            &src.to_string_lossy(),
            "-o",
            &wasm_path.to_string_lossy(),
        ])
        .output()
        .expect("compilar a wasm");
    assert!(
        comp_out.status.success(),
        "falló compilar:\n{}",
        String::from_utf8_lossy(&comp_out.stderr)
    );

    let bin_wasm = dir.join(if cfg!(windows) {
        "app_wasm.exe"
    } else {
        "app_wasm"
    });
    let pack_wasm_out = Command::new(lux_bin())
        .args([
            "empaquetar",
            &wasm_path.to_string_lossy(),
            "-o",
            &bin_wasm.to_string_lossy(),
        ])
        .output()
        .expect("empaquetar .wasm");
    assert!(
        pack_wasm_out.status.success(),
        "lux empaquetar .wasm falló:\n{}",
        String::from_utf8_lossy(&pack_wasm_out.stderr)
    );

    let run_wasm_out = Command::new(&bin_wasm)
        .args(["uno", "dos"])
        .output()
        .expect("ejecutar binario autónomo creado desde .wasm");
    assert!(run_wasm_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&run_wasm_out.stdout),
        "ARGS:2|uno|dos\n"
    );

    // 3. Corromper 1 byte del payload embebido y verificar rechazo SHA-256 al arrancar
    let bin_corrupto = dir.join(if cfg!(windows) {
        "app_corrupto.exe"
    } else {
        "app_corrupto"
    });
    let mut bytes = fs::read(&bin_wasm).unwrap();
    let idx_corromper = bytes.len() - 52 - 5;
    bytes[idx_corromper] ^= 0xFF;
    fs::write(&bin_corrupto, &bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&bin_corrupto, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let corr_out = Command::new(&bin_corrupto)
        .args(["hola", "v5"])
        .output()
        .expect("ejecutar binario corrupto");
    assert!(
        !corr_out.status.success(),
        "el binario corrupto no debe arrancar"
    );
    let corr_stderr = String::from_utf8_lossy(&corr_out.stderr);
    assert!(
        corr_stderr.contains("Integridad comprometida"),
        "debe reportar error de integridad SHA-256:\n{}",
        corr_stderr
    );

    // 4. Symlink hacia el binario autónomo debe arrancar correctamente
    #[cfg(unix)]
    {
        let link_bin = dir.join("mi_cli_symlink");
        std::os::unix::fs::symlink(&bin_defecto, &link_bin).unwrap();
        let sym_out = Command::new(&link_bin)
            .args(["sym", "ok"])
            .output()
            .expect("ejecutar vía symlink");
        assert!(
            sym_out.status.success(),
            "falló symlink:\n{}",
            String::from_utf8_lossy(&sym_out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&sym_out.stdout), "ARGS:2|sym|ok\n");
    }

    // 5. .wasm con imports WASI sin sección lux.permisos debe ser rechazado; .wasm puro sin lux.permisos es seguro
    let mut wasm_sin_permisos = fs::read(&wasm_path).unwrap();
    if let Some(pos) = wasm_sin_permisos
        .windows(b"lux.permisos".len())
        .position(|w| w == b"lux.permisos")
    {
        wasm_sin_permisos[pos..pos + 3].copy_from_slice(b"foo");
    }
    let wasm_sin_p_path = dir.join("sin_permisos.wasm");
    fs::write(&wasm_sin_p_path, &wasm_sin_permisos).unwrap();
    let pack_sin_p = Command::new(lux_bin())
        .args([
            "empaquetar",
            &wasm_sin_p_path.to_string_lossy(),
            "-o",
            &dir.join("no_debe_crearse").to_string_lossy(),
        ])
        .output()
        .expect("intentar empaquetar wasm sin lux.permisos");
    assert!(
        !pack_sin_p.status.success(),
        ".wasm con imports WASI sin lux.permisos debe rechazarse"
    );

    let pure_src = dir.join("puro.lux");
    fs::write(&pure_src, "sea res = 21 + 21\n").unwrap();
    let pure_wasm_path = dir.join("puro.wasm");
    assert!(Command::new(lux_bin())
        .args([
            "compilar",
            &pure_src.to_string_lossy(),
            "-o",
            &pure_wasm_path.to_string_lossy(),
        ])
        .output()
        .unwrap()
        .status
        .success());
    let mut pure_wasm_bytes = fs::read(&pure_wasm_path).unwrap();
    if let Some(pos) = pure_wasm_bytes
        .windows(b"lux.permisos".len())
        .position(|w| w == b"lux.permisos")
    {
        pure_wasm_bytes[pos..pos + 3].copy_from_slice(b"foo");
    }
    let pure_sin_p = dir.join("puro_sin_permisos.wasm");
    fs::write(&pure_sin_p, &pure_wasm_bytes).unwrap();
    let bin_puro = dir.join(if cfg!(windows) {
        "bin_puro.exe"
    } else {
        "bin_puro"
    });
    assert!(Command::new(lux_bin())
        .args([
            "empaquetar",
            &pure_sin_p.to_string_lossy(),
            "-o",
            &bin_puro.to_string_lossy(),
        ])
        .output()
        .unwrap()
        .status
        .success());
    assert!(Command::new(&bin_puro).output().unwrap().status.success());

    let _ = fs::remove_dir_all(&dir);
}
