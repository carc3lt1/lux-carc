use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
        "lux_espectro_e2e_{}_{}_{}",
        nombre,
        std::process::id(),
        ts
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

fn crear_identidad(ruta: &Path) -> String {
    let out = Command::new(lux_bin())
        .args(["identidad", "crear", "--archivo", &ruta.to_string_lossy()])
        .output()
        .expect("lux identidad crear");
    assert!(
        out.status.success(),
        "fallo identidad crear: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .find(|l| l.contains("ID completo"))
        .and_then(|l| l.split_whitespace().last())
        .expect("ID completo en salida")
        .to_string()
}

fn compilar_capsula_prueba(dir: &Path) -> PathBuf {
    let src = dir.join("hola_espectro.lux");
    let wasm = dir.join("hola_espectro.wasm");
    fs::write(&src, "pide consola\nmuestra \"OK_ESPECTRO_E2E\"\n").unwrap();

    let out = Command::new(lux_bin())
        .args([
            "compilar",
            &src.to_string_lossy(),
            "-o",
            &wasm.to_string_lossy(),
        ])
        .output()
        .expect("lux compilar");
    assert!(
        out.status.success(),
        "fallo lux compilar: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    wasm
}

#[test]
fn e2e_espectro_pulso_wav_roundtrip() {
    let dir = dir_temp("pulso");
    let wav = dir.join("pulso.wav");

    let emit = Command::new(lux_bin())
        .args([
            "espectro",
            "pulso",
            "--lat",
            "14.533300",
            "--lon",
            "-91.566700",
            "--bpm",
            "82",
            "--temp",
            "36.7",
            "--bat",
            "88",
            "--sos",
            "--perfil",
            "ultra-turbo",
            "--red",
            "2.0",
            "-o",
            &wav.to_string_lossy(),
        ])
        .output()
        .expect("lux espectro pulso");
    assert!(
        emit.status.success(),
        "fallo emitir pulso: {}",
        String::from_utf8_lossy(&emit.stderr)
    );

    let rx = Command::new(lux_bin())
        .args(["espectro", "escuchar", &wav.to_string_lossy()])
        .output()
        .expect("lux espectro escuchar");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        rx.status.success(),
        "fallo escuchar pulso: {}",
        String::from_utf8_lossy(&rx.stderr)
    );
    let stdout = String::from_utf8_lossy(&rx.stdout);
    assert!(stdout.contains("PULSO TELEMETRIA"), "stdout:\n{}", stdout);
    assert!(stdout.contains("82 BPM"), "stdout:\n{}", stdout);
    assert!(stdout.contains("ACTIVO"), "stdout:\n{}", stdout);
}

#[test]
fn e2e_espectro_wasm_ed25519_y_streaming_vivo() {
    let dir = dir_temp("ed25519");
    let wasm = compilar_capsula_prueba(&dir);
    let id_ok = dir.join("id_ok.key");
    let id_otra = dir.join("id_otra.key");
    let pub_ok = crear_identidad(&id_ok);
    let pub_otra = crear_identidad(&id_otra);

    // 1. Cápsula sin firma debe bloquearse con --exigir-firma
    let wav_sin_firma = dir.join("sin_firma.wav");
    let emit_sf = Command::new(lux_bin())
        .args([
            "espectro",
            "emitir",
            &wasm.to_string_lossy(),
            "--perfil",
            "ultra-turbo",
            "--red",
            "1.5",
            "-o",
            &wav_sin_firma.to_string_lossy(),
        ])
        .output()
        .expect("emitir sin firma");
    assert!(emit_sf.status.success());

    let rx_bloqueo_sf = Command::new(lux_bin())
        .args([
            "espectro",
            "escuchar",
            &wav_sin_firma.to_string_lossy(),
            "--exigir-firma",
            "--ejecutar",
        ])
        .output()
        .expect("escuchar sin firma");
    assert!(
        !rx_bloqueo_sf.status.success(),
        "debió bloquear cápsula sin firma"
    );

    // 2. Firmar con Ed25519 y emitir por stdout (PCM s16le 48kHz)
    let wasm_firmado = dir.join("firmado.wasm");
    let firmar = Command::new(lux_bin())
        .args([
            "firmar",
            &wasm.to_string_lossy(),
            "--clave",
            &id_ok.to_string_lossy(),
            "--autor",
            "CARC3LT",
            "--salida",
            &wasm_firmado.to_string_lossy(),
        ])
        .output()
        .expect("lux firmar");
    assert!(
        firmar.status.success(),
        "fallo firmar: {}",
        String::from_utf8_lossy(&firmar.stderr)
    );

    let emit_pcm = Command::new(lux_bin())
        .args([
            "espectro",
            "emitir",
            &wasm_firmado.to_string_lossy(),
            "--perfil",
            "ultra-turbo",
            "--red",
            "2.0",
            "--stdout",
        ])
        .output()
        .expect("emitir stdout");
    assert!(emit_pcm.status.success());
    assert!(!emit_pcm.stdout.is_empty());

    // 3. Clave ajena debe ser rechazada en streaming en vivo
    let mut rx_ajena = Command::new(lux_bin())
        .args([
            "espectro",
            "escuchar-vivo",
            "--rate",
            "48000",
            "--perfil",
            "auto",
            "--exigir-firma",
            "--clave-publica",
            &pub_otra,
            "--ejecutar",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn escuchar-vivo ajena");
    if let Some(mut stdin) = rx_ajena.stdin.take() {
        for chunk in emit_pcm.stdout.chunks(8192) {
            if stdin.write_all(chunk).is_err() {
                break;
            }
        }
    }
    let out_ajena = rx_ajena.wait_with_output().unwrap();
    assert!(
        !out_ajena.status.success(),
        "debió rechazar clave pública ajena"
    );

    // 4. Clave confiable en vivo debe reconstruir, verificar Ed25519 y ejecutar
    let rec_vivo = dir.join("vivo_ok.wasm");
    let mut rx_ok = Command::new(lux_bin())
        .args([
            "espectro",
            "escuchar-vivo",
            "--rate",
            "48000",
            "--perfil",
            "auto",
            "--exigir-firma",
            "--clave-publica",
            &pub_ok,
            "--guardar",
            &rec_vivo.to_string_lossy(),
            "--ejecutar",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn escuchar-vivo ok");
    if let Some(mut stdin) = rx_ok.stdin.take() {
        for chunk in emit_pcm.stdout.chunks(8192) {
            if stdin.write_all(chunk).is_err() {
                break;
            }
        }
    }
    let out_ok = rx_ok.wait_with_output().unwrap();
    let _ = fs::remove_dir_all(&dir);

    let stdout_ok = String::from_utf8_lossy(&out_ok.stdout);
    let stderr_ok = String::from_utf8_lossy(&out_ok.stderr);
    assert!(
        out_ok.status.success(),
        "fallo escuchar-vivo confiable:\nstdout:\n{}\nstderr:\n{}",
        stdout_ok,
        stderr_ok
    );
    assert!(
        stdout_ok.contains("RECIBIDO EN VIVO"),
        "stdout:\n{}",
        stdout_ok
    );
    assert!(
        stdout_ok.contains("Sello Ed25519: VALIDO (autor: CARC3LT)"),
        "stdout:\n{}",
        stdout_ok
    );
    assert!(
        stdout_ok.contains("OK_ESPECTRO_E2E"),
        "stdout:\n{}",
        stdout_ok
    );
}

#[test]
fn e2e_cli_y_espectro_sugerencias_levenshtein() {
    let out_cli = Command::new(lux_bin())
        .arg("espector")
        .output()
        .expect("lux espector");
    assert!(!out_cli.status.success());
    let err_cli = String::from_utf8_lossy(&out_cli.stderr);
    assert!(
        err_cli.contains("lux espectro"),
        "debió sugerir 'lux espectro':\n{}",
        err_cli
    );

    let out_sub = Command::new(lux_bin())
        .args(["espectro", "emtir"])
        .output()
        .expect("lux espectro emtir");
    assert!(!out_sub.status.success());
    let err_sub = String::from_utf8_lossy(&out_sub.stderr);
    assert!(
        err_sub.contains("emitir"),
        "debió sugerir 'emitir':\n{}",
        err_sub
    );

    let out_perf = Command::new(lux_bin())
        .args(["espectro", "pulso", "--perfil", "ultra-tubro"])
        .output()
        .expect("lux espectro pulso perfil");
    assert!(!out_perf.status.success());
    let err_perf = String::from_utf8_lossy(&out_perf.stderr);
    assert!(
        err_perf.contains("ultra-turbo"),
        "debió sugerir 'ultra-turbo':\n{}",
        err_perf
    );

    let out_flag = Command::new(lux_bin())
        .args(["espectro", "escuchar-vivo", "--exigir-fimra"])
        .output()
        .expect("lux espectro escuchar-vivo flag");
    assert!(!out_flag.status.success());
    let err_flag = String::from_utf8_lossy(&out_flag.stderr);
    assert!(
        err_flag.contains("--exigir-firma"),
        "debió sugerir '--exigir-firma':\n{}",
        err_flag
    );
}

#[test]
fn e2e_espectro_nfc_rapido_pago_y_continuo() {
    let dir = dir_temp("nfc_completo");
    let home_emisor = dir.join("home_emisor");
    let home_receptor = dir.join("home_receptor");
    fs::create_dir_all(&home_emisor).unwrap();
    fs::create_dir_all(&home_receptor).unwrap();

    // 1. Generar llave simétrica 256-bit (0600) con `lux boveda generar-llave`
    let ruta_llave = dir.join("puerta.key");
    let gen = Command::new(lux_bin())
        .env("LUX_HOME", &home_emisor)
        .args(["boveda", "generar-llave", "-o"])
        .arg(&ruta_llave)
        .output()
        .expect("boveda generar-llave");
    assert!(
        gen.status.success(),
        "{}",
        String::from_utf8_lossy(&gen.stderr)
    );

    // 2. Emitir pase rápido (seq=1 automático persistente) -> WAV
    let wav_seq1 = dir.join("toque1.wav");
    let em1 = Command::new(lux_bin())
        .env("LUX_HOME", &home_emisor)
        .args([
            "espectro",
            "nfc",
            "emitir-rapido",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--dest",
            "puerta-laboratorio",
            "--accion",
            "1",
            "--param",
            "7",
            "-o",
            wav_seq1.to_str().unwrap(),
        ])
        .output()
        .expect("emitir-rapido 1");
    assert!(
        em1.status.success(),
        "{}",
        String::from_utf8_lossy(&em1.stderr)
    );

    // 3. Otra puerta (dest distinto) rechaza sin quemar el estado de puerta-laboratorio
    let estado = dir.join("receptor.state");
    let otro_dest = Command::new(lux_bin())
        .env("LUX_HOME", &home_receptor)
        .args([
            "espectro",
            "nfc",
            "leer",
            wav_seq1.to_str().unwrap(),
            "--dest",
            "otra-puerta",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--estado",
            estado.to_str().unwrap(),
        ])
        .output()
        .expect("leer otro dest");
    assert!(!otro_dest.status.success());

    // 4. Puerta correcta acepta seq=1 con salida JSON
    let ok1 = Command::new(lux_bin())
        .env("LUX_HOME", &home_receptor)
        .args([
            "espectro",
            "nfc",
            "leer",
            wav_seq1.to_str().unwrap(),
            "--dest",
            "puerta-laboratorio",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--estado",
            estado.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("leer puerta ok");
    assert!(
        ok1.status.success(),
        "{}",
        String::from_utf8_lossy(&ok1.stderr)
    );
    let out1 = String::from_utf8_lossy(&ok1.stdout);
    assert!(out1.contains(r#""ok":true"#), "{}", out1);
    assert!(out1.contains(r#""seq":1"#), "{}", out1);
    assert!(out1.contains(r#""param":7"#), "{}", out1);

    // 5. Reproducir el mismo WAV -> REPLAY_DETECTADO
    let replay1 = Command::new(lux_bin())
        .env("LUX_HOME", &home_receptor)
        .args([
            "espectro",
            "nfc",
            "leer",
            wav_seq1.to_str().unwrap(),
            "--dest",
            "puerta-laboratorio",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--estado",
            estado.to_str().unwrap(),
        ])
        .output()
        .expect("leer replay");
    assert!(!replay1.status.success());
    assert!(
        String::from_utf8_lossy(&replay1.stderr).contains("REPLAY_DETECTADO"),
        "{}",
        String::from_utf8_lossy(&replay1.stderr)
    );

    // 6. Emitir dos toques consecutivos por stdout (seq=2 y seq=3) y leer en modo vivo --continuo
    let pcm_seq2 = Command::new(lux_bin())
        .env("LUX_HOME", &home_emisor)
        .args([
            "espectro",
            "nfc",
            "emitir-rapido",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--dest",
            "puerta-laboratorio",
            "--stdout",
        ])
        .output()
        .expect("emitir seq 2");
    assert!(pcm_seq2.status.success());

    let pcm_seq3 = Command::new(lux_bin())
        .env("LUX_HOME", &home_emisor)
        .args([
            "espectro",
            "nfc",
            "emitir-rapido",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--dest",
            "puerta-laboratorio",
            "--stdout",
        ])
        .output()
        .expect("emitir seq 3");
    assert!(pcm_seq3.status.success());

    let mut flujo_vivo = Vec::new();
    flujo_vivo.extend_from_slice(&pcm_seq2.stdout);
    flujo_vivo.extend(std::iter::repeat_n(0u8, 48_000)); // 0.5s silencio s16le
    flujo_vivo.extend_from_slice(&pcm_seq3.stdout);

    let mut hijo = Command::new(lux_bin())
        .env("LUX_HOME", &home_receptor)
        .args([
            "espectro",
            "nfc",
            "leer-vivo",
            "--dest",
            "puerta-laboratorio",
            "--llave",
            ruta_llave.to_str().unwrap(),
            "--estado",
            estado.to_str().unwrap(),
            "--continuo",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn leer-vivo");
    {
        let mut sin = hijo.stdin.take().unwrap();
        sin.write_all(&flujo_vivo).unwrap();
    }
    let res_vivo = hijo.wait_with_output().expect("wait leer-vivo");
    assert!(
        res_vivo.status.success(),
        "{}",
        String::from_utf8_lossy(&res_vivo.stderr)
    );
    let lineas: Vec<&str> = std::str::from_utf8(&res_vivo.stdout)
        .unwrap()
        .lines()
        .collect();
    assert_eq!(lineas.len(), 2, "Esperaba 2 eventos JSON: {:?}", lineas);
    assert!(lineas[0].contains(r#""seq":2"#), "{}", lineas[0]);
    assert!(lineas[1].contains(r#""seq":3"#), "{}", lineas[1]);

    // 7. Pago Ed25519 con tx_hash y bloqueo de replay
    let id_path = dir.join("cliente.key");
    let pub_id = crear_identidad(&id_path);
    let wav_pago = dir.join("pago.wav");
    let em_pago = Command::new(lux_bin())
        .args([
            "espectro",
            "nfc",
            "emitir-pago",
            "--dest",
            "caja-01",
            "--tx",
            "ORDEN-530|GTQ|85.00",
            "--identidad",
            id_path.to_str().unwrap(),
            "-o",
            wav_pago.to_str().unwrap(),
        ])
        .output()
        .expect("emitir-pago");
    assert!(
        em_pago.status.success(),
        "{}",
        String::from_utf8_lossy(&em_pago.stderr)
    );

    let leer_pago = Command::new(lux_bin())
        .args([
            "espectro",
            "nfc",
            "leer",
            wav_pago.to_str().unwrap(),
            "--dest",
            "caja-01",
            "--clave-publica",
            &pub_id,
            "--tx",
            "ORDEN-530|GTQ|85.00",
            "--estado",
            estado.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("leer pago");
    assert!(
        leer_pago.status.success(),
        "{}",
        String::from_utf8_lossy(&leer_pago.stderr)
    );
    assert!(String::from_utf8_lossy(&leer_pago.stdout).contains(r#""modo":"pago""#));

    let replay_pago = Command::new(lux_bin())
        .args([
            "espectro",
            "nfc",
            "leer",
            wav_pago.to_str().unwrap(),
            "--dest",
            "caja-01",
            "--clave-publica",
            &pub_id,
            "--tx",
            "ORDEN-530|GTQ|85.00",
            "--estado",
            estado.to_str().unwrap(),
        ])
        .output()
        .expect("replay pago");
    assert!(!replay_pago.status.success());
    assert!(String::from_utf8_lossy(&replay_pago.stderr).contains("REPLAY_DETECTADO"));

    let _ = fs::remove_dir_all(&dir);
}
