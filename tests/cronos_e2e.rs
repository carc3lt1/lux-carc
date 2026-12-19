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
        "lux_cronos_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn cronos_e2e_4_reinas_modo_todos_json() {
    let dir = dir_temp("4reinas");
    let fuente = dir.join("reinas.lux");
    fs::write(
        &fuente,
        r#"pide cronos
pide consola

sea r0 = cronos_elegir(0, 3)

sea r1 = cronos_elegir(0, 3)
cronos_exigir(r1 != r0)
cronos_exigir(r1 - r0 != 1)
cronos_exigir(r0 - r1 != 1)

sea r2 = cronos_elegir(0, 3)
cronos_exigir(r2 != r0)
cronos_exigir(r2 != r1)
cronos_exigir(r2 - r0 != 2)
cronos_exigir(r0 - r2 != 2)
cronos_exigir(r2 - r1 != 1)
cronos_exigir(r1 - r2 != 1)

sea r3 = cronos_elegir(0, 3)
cronos_exigir(r3 != r0)
cronos_exigir(r3 != r1)
cronos_exigir(r3 != r2)
cronos_exigir(r3 - r0 != 3)
cronos_exigir(r0 - r3 != 3)
cronos_exigir(r3 - r1 != 2)
cronos_exigir(r1 - r3 != 2)
cronos_exigir(r3 - r2 != 1)
cronos_exigir(r2 - r3 != 1)

muestra("reinas=${r0},${r1},${r2},${r3}")
"#,
    )
    .unwrap();

    let out = Command::new(lux_bin())
        .args([
            "cronos",
            &fuente.to_string_lossy(),
            "--modo",
            "todos",
            "--json",
        ])
        .output()
        .expect("lux cronos 4 reinas");
    assert!(
        out.status.success(),
        "fallo cronos 4 reinas: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"espacio_agotado\": true"), "{}", stdout);
    assert!(stdout.contains("[1, 3, 0, 2]"), "{}", stdout);
    assert!(stdout.contains("[2, 0, 3, 1]"), "{}", stdout);
    assert!(stdout.contains("reinas=1,3,0,2"), "{}", stdout);
    assert!(stdout.contains("reinas=2,0,3,1"), "{}", stdout);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cronos_e2e_optimizacion_modo_mejor_y_aislamiento_consola() {
    let dir = dir_temp("mochila");
    let fuente = dir.join("mochila.lux");
    fs::write(
        &fuente,
        r#"pide cronos
pide consola

sea a = cronos_elegir(0, 1)
sea b = cronos_elegir(0, 1)
sea c = cronos_elegir(0, 1)

muestra("borrador=${a}${b}${c}")

sea peso = a * 2 + b * 3 + c * 4
cronos_exigir(peso <= 5)

sea valor = a * 6 + b * 10 + c * 12
cronos_puntuar(valor)
muestra("optimo=${valor}")
"#,
    )
    .unwrap();

    let out = Command::new(lux_bin())
        .args([
            "cronos",
            &fuente.to_string_lossy(),
            "--modo",
            "mejor",
            "--json",
        ])
        .output()
        .expect("lux cronos mejor");
    assert!(
        out.status.success(),
        "fallo cronos mejor: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("\"decisiones\": [1, 1, 0]"), "{}", stdout);
    assert!(stdout.contains("\"puntuacion\": 16"), "{}", stdout);
    assert!(stdout.contains("optimo=16"), "{}", stdout);
    // La salida de ramas colapsadas (como 111) jamás debe filtrarse
    assert!(!stdout.contains("borrador=111"), "{}", stdout);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cronos_e2e_trap_inmediato_evita_division_por_cero() {
    let dir = dir_temp("divcero");
    let fuente = dir.join("divcero.lux");
    fs::write(
        &fuente,
        r#"pide cronos
pide consola

sea x = cronos_elegir(0, 3)
cronos_exigir(x != 0)
sea q = 10 / x
cronos_exigir(q == 5)
sea u = cronos_universo()
muestra("x=${x} q=${q} u=${u}")
"#,
    )
    .unwrap();

    let out = Command::new(lux_bin())
        .args(["cronos", &fuente.to_string_lossy(), "--solo-salida"])
        .output()
        .expect("lux cronos divcero");
    assert!(
        out.status.success(),
        "debió podar x=0 antes de dividir por cero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("x=2 q=5"), "{}", stdout);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cronos_e2e_rechaza_capacidades_con_efectos_secundarios() {
    let dir = dir_temp("impuro");
    let fuente = dir.join("impuro.lux");
    fs::write(
        &fuente,
        r#"pide cronos
pide archivos "./datos"

sea x = cronos_elegir(1, 2)
cronos_exigir(x == 2)
"#,
    )
    .unwrap();

    let out = Command::new(lux_bin())
        .args(["cronos", &fuente.to_string_lossy()])
        .output()
        .expect("lux cronos impuro");
    assert!(
        !out.status.success(),
        "debió rechazar pide archivos en Cronos"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("archivos"), "{}", stderr);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cronos_e2e_wasm_precompilado_auditoria_y_levenshtein() {
    let dir = dir_temp("wasm_lev");
    let fuente = dir.join("simple.lux");
    let wasm = dir.join("simple.wasm");
    fs::write(
        &fuente,
        r#"pide cronos
pide consola

sea n = cronos_elegir(5, 9)
cronos_exigir(n * n == 49)
muestra("n=${n}")
"#,
    )
    .unwrap();

    // 1. Compilar a .wasm
    let comp = Command::new(lux_bin())
        .args([
            "compilar",
            &fuente.to_string_lossy(),
            "-o",
            &wasm.to_string_lossy(),
        ])
        .output()
        .expect("lux compilar");
    assert!(
        comp.status.success(),
        "fallo compilar: {}",
        String::from_utf8_lossy(&comp.stderr)
    );

    // 2. Auditar lux.permisos
    let aud = Command::new(lux_bin())
        .args(["auditar", &wasm.to_string_lossy()])
        .output()
        .expect("lux auditar");
    assert!(aud.status.success());
    let aud_out = String::from_utf8_lossy(&aud.stdout);
    assert!(aud_out.contains("cronos"), "{}", aud_out);

    // 3. Ejecutar .wasm precompilado con lux cronos
    let run = Command::new(lux_bin())
        .args(["cronos", &wasm.to_string_lossy(), "--solo-salida"])
        .output()
        .expect("lux cronos wasm");
    assert!(
        run.status.success(),
        "fallo cronos wasm: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "n=7");

    // 4. Corrector Levenshtein en subcomando, bandera y modo
    let sub = Command::new(lux_bin()).args(["crons"]).output().unwrap();
    assert!(!sub.status.success());
    assert!(
        String::from_utf8_lossy(&sub.stderr).contains("lux cronos"),
        "{}",
        String::from_utf8_lossy(&sub.stderr)
    );

    let flag = Command::new(lux_bin())
        .args(["cronos", &wasm.to_string_lossy(), "--mod", "primero"])
        .output()
        .unwrap();
    assert!(!flag.status.success());
    assert!(
        String::from_utf8_lossy(&flag.stderr).contains("--modo"),
        "{}",
        String::from_utf8_lossy(&flag.stderr)
    );

    let modo = Command::new(lux_bin())
        .args(["cronos", &wasm.to_string_lossy(), "--modo", "mejro"])
        .output()
        .unwrap();
    assert!(!modo.status.success());
    assert!(
        String::from_utf8_lossy(&modo.stderr).contains("mejor"),
        "{}",
        String::from_utf8_lossy(&modo.stderr)
    );

    let _ = fs::remove_dir_all(&dir);
}
