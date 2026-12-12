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
        "lux_diag_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn e2e_cli_compilar_diagnostico_funcion_y_sin_ansi() {
    let dir = dir_temp("compilar_fn");
    let archivo = dir.join("app.lux");
    fs::write(
        &archivo,
        "pide red\nsea c = mqtt_conectra(\"mqtt://127.0.0.1:1883\", \"a\", \"\", \"\")\n",
    )
    .unwrap();

    let out = Command::new(lux_bin())
        .args(["compilar", &archivo.to_string_lossy()])
        .env("NO_COLOR", "1")
        .output()
        .expect("ejecutar lux compilar");

    let _ = fs::remove_dir_all(&dir);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains('\x1b'), "no debe emitir ANSI:\n{}", stderr);
    assert!(stderr.contains("2 |"), "debe mostrar línea 2:\n{}", stderr);
    assert!(stderr.contains("^^^"), "debe mostrar ^^^:\n{}", stderr);
    assert!(
        stderr.contains("mqtt_conectar"),
        "debe sugerir mqtt_conectar:\n{}",
        stderr
    );
}

#[test]
fn e2e_cli_ejecutar_variable_con_tildes_y_trap() {
    let dir = dir_temp("tildes");
    let archivo_var = dir.join("var_tildes.lux");
    fs::write(
        &archivo_var,
        "pide consola\nsea numero_anio = 10\n\tmuestra \"año y número: \" + numreo_anio\n",
    )
    .unwrap();

    let out_var = Command::new(lux_bin())
        .args(["ejecutar", &archivo_var.to_string_lossy()])
        .env("TERM", "dumb")
        .output()
        .expect("ejecutar lux ejecutar con variable mal escrita");

    assert!(!out_var.status.success());
    let stderr_var = String::from_utf8_lossy(&out_var.stderr);
    assert!(
        !stderr_var.contains('\x1b'),
        "TERM=dumb sin ANSI:\n{}",
        stderr_var
    );
    assert!(
        stderr_var.contains("numero_anio"),
        "debe sugerir 'numero_anio':\n{}",
        stderr_var
    );
    assert!(
        stderr_var.contains("^^^^^^^^^^^"),
        "debe subrayar 'numreo_anio':\n{}",
        stderr_var
    );

    let archivo_trap = dir.join("div0.lux");
    fs::write(&archivo_trap, "pide consola\nsea x = 5 / 0\n").unwrap();
    let out_trap = Command::new(lux_bin())
        .args(["correr", &archivo_trap.to_string_lossy()])
        .output()
        .expect("ejecutar lux correr con div0");

    let _ = fs::remove_dir_all(&dir);
    assert!(!out_trap.status.success());
    let stderr_trap = String::from_utf8_lossy(&out_trap.stderr);
    assert!(
        stderr_trap.contains("división") && stderr_trap.contains("cero"),
        "trap legible esperado:\n{}",
        stderr_trap
    );
}
