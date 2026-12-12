use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

fn lux_bin() -> &'static str {
    env!("CARGO_BIN_EXE_lux")
}

fn dir_temp_repl(nombre: &str) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let p = std::env::temp_dir().join(format!(
        "lux_repl_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn e2e_repl_evaluacion_rapida_flag_e() {
    let out = Command::new(lux_bin())
        .args(["repl", "-e", "21 * 2"])
        .output()
        .expect("ejecutar lux repl -e");

    assert!(
        out.status.success(),
        "lux repl -e falló: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(stdout.trim(), "42");
}

#[test]
fn e2e_repl_evaluacion_rapida_error_sale_distinto_cero() {
    let out = Command::new(lux_bin())
        .args(["repl", "-e", "1 / 0"])
        .output()
        .expect("ejecutar lux repl -e con error");

    assert!(!out.status.success(), "se esperaba código de salida != 0");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.trim().is_empty(), "stderr debe describir el error");
}

#[test]
fn e2e_repl_entrada_entubada_por_stdin() {
    let mut child = Command::new(lux_bin())
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("iniciar lux repl");

    {
        let mut stdin = child.stdin.take().expect("stdin");
        let guion = "\
sea x = 10
x + 32
funcion doble(n: entero) -> entero {
    retorna n * 2
}
doble(x)
muestra \"hola\"
1 + 1
:tipo [1, 2, 3]
1 / 0
x + 5
:salir
";
        stdin.write_all(guion.as_bytes()).unwrap();
    }

    let out = child.wait_with_output().expect("esperar lux repl");
    assert!(
        out.status.success(),
        "lux repl piped falló: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let lineas: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lineas,
        vec!["42", "20", "hola", "2", "lista<entero>", "15"],
        "salida inesperada en stdin entubada:\nstdout:\n{}\nstderr:\n{}",
        stdout,
        stderr
    );
    assert!(
        !stdout.contains("lux>"),
        "el modo pipe no debe imprimir el prompt interactivo"
    );
    assert!(
        !stderr.trim().is_empty(),
        "el error 1 / 0 debe reportarse en stderr mientras la sesión continúa"
    );
}

#[test]
fn e2e_repl_manifiesto_perfil_y_pide_cli() {
    let dir = dir_temp_repl("manifiesto");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.lux"), "pide consola\nmuestra \"ok\"\n").unwrap();
    fs::write(
        dir.join("lux.toml"),
        r#"[proyecto]
nombre = "repl_demo"
version = "0.1.0"
entrada = "src/main.lux"
salida = "dist/app.wasm"

[entorno]
MODO = "base"

[perfil.prod.entorno]
MODO = "produccion"
"#,
    )
    .unwrap();

    let ruta_man = dir.join("lux.toml").to_string_lossy().to_string();
    let out = Command::new(lux_bin())
        .args([
            "repl",
            "--manifiesto",
            &ruta_man,
            "--perfil",
            "prod",
            "--pide",
            "entorno(\"MODO\")",
            "-e",
            "var_entorno(\"MODO\")",
        ])
        .output()
        .expect("ejecutar lux repl con manifiesto y perfil");

    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "falló lux repl con --manifiesto/--perfil/--pide: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "produccion");
}
