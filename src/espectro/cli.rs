use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use crate::espectro::crc::crc32;
use crate::espectro::fountain::TipoCarga;
use crate::espectro::modem::{PerfilBanda, SAMPLE_RATE};
use crate::espectro::pulso::PulsoTelemetria;
use crate::espectro::stream::ReceptorStreaming;
use crate::espectro::wav::{escribir_wav, leer_wav_detallado};
use crate::espectro::{decodificar_con_diagnostico, emitir_detallado};

use crate::sello;

fn uso_espectro() -> &'static str {
    "Lux Espectro v4.1 — Capa física acústica integrada en Lux

Uso:
  lux espectro emitir <archivo.wasm|datos> [opciones] (-o <salida.wav> | --stdout)
      --tipo <wasm|datos>          Auto-detecta .wasm si inicia con \\0asm
      --perfil <banda>             ultra-turbo | ultra | ultra-largo | audible | piezo (defecto: ultra)
      --red <factor>               Redundancia RLNC GF(256) (defecto: 1.8)
      --stdout                     Escribe PCM s16le 48kHz mono a stdout

  lux espectro pulso [opciones] (-o <salida.wav> | --stdout)
      --lat <grados> --lon <grados> --bpm <N> --temp <C> --bat <0-100> [--sos]
      --perfil <banda>             Defecto: ultra
      --red <factor>               Defecto: 3.0

  lux espectro escuchar <entrada.wav> [opciones]
      --perfil <auto|banda>        Defecto: auto
      --guardar <ruta>             Ruta donde guardar el .wasm o binario recuperado
      --exigir-firma               Bloquea si la cápsula .wasm no tiene sello Ed25519 válido
      --clave-publica <@hex|ruta>  Exige que la firma pertenezca a esta clave pública Ed25519
      --ejecutar                   Ejecuta automáticamente el .wasm en el sandbox de Lux

  lux espectro escuchar-vivo [opciones]
      --rate <Hz>                  Tasa de muestreo de stdin (defecto: 48000)
      --canales <1|2>              Canales de stdin (defecto: 1)
      --formato <s16le|f32le>      Formato PCM de stdin (defecto: s16le)
      --perfil <auto|banda>        Defecto: auto
      --guardar <ruta>             Ruta de salida
      --exigir-firma               Bloquea si falta sello Ed25519 válido
      --clave-publica <@hex|ruta>  Valida firma contra clave pública confiable
      --ejecutar                   Ejecuta al instante al completar el bloque K/K

  lux espectro nfc <emitir-rapido|emitir-pago|leer|leer-vivo> [opciones]
      Pases acústicos anti-replay (~0.64s HMAC puertas / ~1.75s Ed25519 pagos)"
}

pub(super) fn tomar_valor(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("Falta valor para '{}'", flag))
}

pub(super) fn escribir_pcm_stdout(pcm: &[f32]) -> Result<(), String> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut buf = Vec::with_capacity(pcm.len() * 2);
    for &x in pcm {
        let s = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buf.extend_from_slice(&s.to_le_bytes());
    }
    match out.write_all(&buf).and_then(|_| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(format!("Error escribiendo PCM a stdout: {}", e)),
    }
}

struct OpcionesRecepcion {
    guardar: Option<String>,
    exigir_firma: bool,
    clave_publica: Option<String>,
    ejecutar: bool,
}

fn procesar_recepcion(
    perfil: PerfilBanda,
    tipo: TipoCarga,
    datos: &[u8],
    gotas: usize,
    seg_vivo: Option<f32>,
    opc: &OpcionesRecepcion,
) -> Result<(), String> {
    if let Some(seg) = seg_vivo {
        println!(
            "\n=== LUX ESPECTRO: RECIBIDO EN VIVO ({}, {} gotas, {:.2}s) ===",
            perfil.nombre(),
            gotas,
            seg
        );
    } else {
        println!(
            "\n=== LUX ESPECTRO: RECIBIDO ({}, {} gotas) ===",
            perfil.nombre(),
            gotas
        );
    }

    match tipo {
        TipoCarga::PulsoTelemetria => {
            if let Some(p) = PulsoTelemetria::decodificar(datos) {
                println!("Tipo        : PULSO TELEMETRIA");
                println!("GPS         : {:.6}, {:.6}", p.latitud, p.longitud);
                println!(
                    "Mapa        : https://maps.google.com/?q={:.6},{:.6}",
                    p.latitud, p.longitud
                );
                println!("Ritmo       : {} BPM", p.bpm);
                println!("Temp        : {:.1} C", (p.temp_decimas_c as f32) / 10.0);
                println!("Bateria     : {}%", p.bateria_pct);
                println!("SOS         : {}", if p.sos { "ACTIVO" } else { "no" });
            }
            Ok(())
        }
        TipoCarga::CapsulaWasm => {
            let clave_esperada = match opc.clave_publica.as_deref() {
                Some(spec) => Some(sello::parsear_clave_publica(spec)?),
                None => None,
            };
            let estado_sello = sello::verificar_wasm(datos, clave_esperada.as_ref())?;
            let valido_wasm = datos.len() >= 4 && &datos[0..4] == b"\0asm";
            let tiene_permisos = datos.windows(12).any(|w| w == b"lux.permisos");

            println!(
                "Tipo        : CAPSULA WASM ({} bytes, CRC32={:08x})",
                datos.len(),
                crc32(datos)
            );
            println!(
                "Header      : {}",
                if valido_wasm {
                    "\\0asm VALIDO"
                } else {
                    "invalido"
                }
            );
            println!(
                "Manifiesto  : {}",
                if tiene_permisos {
                    "lux.permisos detectado"
                } else {
                    "sin seccion lux.permisos"
                }
            );
            match &estado_sello {
                sello::EstadoSello::Valido(info) => {
                    println!("Sello Ed25519: VALIDO (autor: {})", info.autor);
                }
                sello::EstadoSello::SinSello => {
                    println!("Sello Ed25519: SIN SELLO");
                    if opc.exigir_firma || clave_esperada.is_some() {
                        return Err(format!(
                            "Recepción bloqueada: la cápsula .wasm recibida por aire no tiene firma Ed25519 (sección '{}' ausente)",
                            sello::SECCION_SELLO
                        ));
                    }
                }
            }

            let destino = opc
                .guardar
                .clone()
                .unwrap_or_else(|| "capsula_espectro.wasm".to_string());
            fs::write(&destino, datos)
                .map_err(|e| format!("No se pudo guardar '{}': {}", destino, e))?;
            println!("Guardado    : {}", destino);

            if opc.ejecutar {
                println!("--- Ejecutando cápsula recibida en sandbox Lux ---");
                let mut exec_args = Vec::new();
                if opc.exigir_firma {
                    exec_args.push("--exigir-firma".to_string());
                }
                if let Some(ref pubk) = opc.clave_publica {
                    exec_args.push("--clave-publica".to_string());
                    exec_args.push(pubk.clone());
                }
                exec_args.push(destino);
                crate::ejecutar_cli_ejecutar_en(&exec_args, Path::new("."))?;
            }
            Ok(())
        }
        TipoCarga::PaseNfc => {
            println!("Tipo        : PASE ESPECTRO-NFC ({} bytes)", datos.len());
            println!(
                "Nota        : Usa 'lux espectro nfc leer' para validar firma/HMAC y anti-replay."
            );
            Ok(())
        }
        TipoCarga::DatosCrudos => {
            if let Some(ref dest) = opc.guardar {
                fs::write(dest, datos)
                    .map_err(|e| format!("No se pudo guardar '{}': {}", dest, e))?;
                println!("Tipo        : DATOS ({} bytes) -> {}", datos.len(), dest);
            } else if let Ok(txt) = std::str::from_utf8(datos) {
                println!("Tipo        : TEXTO ({} bytes)\n{}", datos.len(), txt);
            } else {
                println!(
                    "Tipo        : BINARIO ({} bytes, CRC32={:08x})",
                    datos.len(),
                    crc32(datos)
                );
            }
            Ok(())
        }
    }
}

fn cmd_emitir(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err(
            "Indica el archivo a emitir (ej: lux espectro emitir app.wasm -o app.wav)".into(),
        );
    }
    let ruta = &args[0];
    let datos = fs::read(ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
    if datos.is_empty() {
        return Err("El archivo de entrada está vacío".into());
    }

    let mut tipo = if datos.len() >= 4 && &datos[0..4] == b"\0asm" {
        TipoCarga::CapsulaWasm
    } else {
        TipoCarga::DatosCrudos
    };
    let mut perfil = PerfilBanda::UltraDbpsk;
    let mut red = 1.8_f32;
    let mut salida = String::from("capsula_lux.wav");
    let mut a_stdout = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--tipo" => {
                let t = tomar_valor(args, &mut i, "--tipo")?;
                tipo = match t.as_str() {
                    "wasm" => TipoCarga::CapsulaWasm,
                    "datos" => TipoCarga::DatosCrudos,
                    _ => {
                        return Err(format!(
                            "Tipo inválido '{}', usa wasm|datos.{}",
                            t,
                            sufijo_sugerencia(&t, &["wasm", "datos"])
                        ))
                    }
                };
            }
            "--perfil" => {
                let p = tomar_valor(args, &mut i, "--perfil")?;
                perfil = PerfilBanda::desde_str(&p).ok_or_else(|| {
                    format!(
                        "Perfil inválido '{}'. Usa: ultra-turbo | ultra | ultra-largo | audible | piezo.{}",
                        p,
                        sufijo_sugerencia(&p, PERFILES_EMISION)
                    )
                })?;
            }
            "--red" => {
                red = tomar_valor(args, &mut i, "--red")?
                    .parse()
                    .map_err(|_| "Valor inválido para --red".to_string())?;
            }
            "-o" | "--salida" => salida = tomar_valor(args, &mut i, "-o")?,
            "--stdout" => a_stdout = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'lux espectro emitir': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &["--tipo", "--perfil", "--red", "-o", "--salida", "--stdout"]
                    )
                ))
            }
        }
        i += 1;
    }

    let em = emitir_detallado(&datos, tipo, perfil, 0, red);
    let dur = (em.pcm.len() as f32) / (SAMPLE_RATE as f32);

    if a_stdout {
        eprintln!(
            "[espectro] Emitiendo {:?} por stdout (s16le 48kHz mono) | {} bloques ({} gotas) | perfil={} | {:.2}s",
            tipo, em.total_bloques, em.num_gotas, perfil.nombre(), dur
        );
        escribir_pcm_stdout(&em.pcm)
    } else {
        escribir_wav(Path::new(&salida), &em.pcm)
            .map_err(|e| format!("Error escribiendo '{}': {}", salida, e))?;
        println!(
            "Emitido {:?} -> {} | {}B -> {}B | {} bloques ({} gotas) | perfil={} | {:.2}s | CRC32={:08x}",
            tipo,
            salida,
            em.bytes_originales,
            em.bytes_transmitidos,
            em.total_bloques,
            em.num_gotas,
            perfil.nombre(),
            dur,
            crc32(&datos)
        );
        Ok(())
    }
}

fn cmd_pulso(args: &[String]) -> Result<(), String> {
    let mut lat = 14.533300_f64;
    let mut lon = -91.566700_f64;
    let mut bpm = 78_u8;
    let mut temp_c = 36.6_f32;
    let mut bat = 95_u8;
    let mut sos = false;
    let mut perfil = PerfilBanda::UltraDbpsk;
    let mut red = 3.0_f32;
    let mut salida = String::from("pulso_lux.wav");
    let mut a_stdout = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--lat" => {
                lat = tomar_valor(args, &mut i, "--lat")?
                    .parse()
                    .map_err(|_| "lat inválida")?
            }
            "--lon" => {
                lon = tomar_valor(args, &mut i, "--lon")?
                    .parse()
                    .map_err(|_| "lon inválida")?
            }
            "--bpm" => {
                bpm = tomar_valor(args, &mut i, "--bpm")?
                    .parse()
                    .map_err(|_| "bpm inválido")?
            }
            "--temp" => {
                temp_c = tomar_valor(args, &mut i, "--temp")?
                    .parse()
                    .map_err(|_| "temp inválida")?
            }
            "--bat" => {
                bat = tomar_valor(args, &mut i, "--bat")?
                    .parse()
                    .map_err(|_| "bat inválida")?
            }
            "--sos" => sos = true,
            "--perfil" => {
                let p = tomar_valor(args, &mut i, "--perfil")?;
                perfil = PerfilBanda::desde_str(&p)
                    .ok_or_else(|| format!("Perfil inválido '{}'. Usa: ultra-turbo | ultra | ultra-largo | audible | piezo.{}", p, sufijo_sugerencia(&p, PERFILES_EMISION)))?;
            }
            "--red" => {
                red = tomar_valor(args, &mut i, "--red")?
                    .parse()
                    .map_err(|_| "red inválida")?
            }
            "-o" | "--salida" => salida = tomar_valor(args, &mut i, "-o")?,
            "--stdout" => a_stdout = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'lux espectro pulso': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--lat", "--lon", "--bpm", "--temp", "--bat", "--sos", "--perfil",
                            "--red", "-o", "--salida", "--stdout"
                        ]
                    )
                ))
            }
        }
        i += 1;
    }

    let pulso = PulsoTelemetria {
        latitud: lat,
        longitud: lon,
        bpm,
        temp_decimas_c: (temp_c * 10.0).round() as i16,
        bateria_pct: bat,
        sos,
    };
    let bytes = pulso.codificar();
    let em = emitir_detallado(&bytes, TipoCarga::PulsoTelemetria, perfil, 0, red);
    let dur = (em.pcm.len() as f32) / (SAMPLE_RATE as f32);

    if a_stdout {
        eprintln!(
            "[espectro] Emitiendo PULSO por stdout | perfil={} | {} gotas | {:.2}s",
            perfil.nombre(),
            em.num_gotas,
            dur
        );
        escribir_pcm_stdout(&em.pcm)
    } else {
        escribir_wav(Path::new(&salida), &em.pcm)
            .map_err(|e| format!("Error escribiendo '{}': {}", salida, e))?;
        println!(
            "Emitido PULSO -> {} | perfil={} | {} gotas | {:.2}s | lat={:.6}, lon={:.6}, bpm={}, sos={}",
            salida,
            perfil.nombre(),
            em.num_gotas,
            dur,
            pulso.latitud,
            pulso.longitud,
            pulso.bpm,
            pulso.sos
        );
        Ok(())
    }
}

fn cmd_escuchar(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err(
            "Indica el archivo WAV a escuchar (ej: lux espectro escuchar audio.wav)".into(),
        );
    }
    let ruta = &args[0];
    let mut perfil_elegido: Option<PerfilBanda> = None;
    let mut opc = OpcionesRecepcion {
        guardar: None,
        exigir_firma: false,
        clave_publica: None,
        ejecutar: false,
    };

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--perfil" => {
                let p = tomar_valor(args, &mut i, "--perfil")?;
                if p != "auto" {
                    perfil_elegido = Some(PerfilBanda::desde_str(&p).ok_or_else(|| {
                        format!(
                            "Perfil inválido '{}'. Usa: auto | ultra-turbo | ultra | ultra-largo | audible | piezo.{}",
                            p,
                            sufijo_sugerencia(&p, PERFILES_RECEPCION)
                        )
                    })?);
                }
            }
            "--guardar" => opc.guardar = Some(tomar_valor(args, &mut i, "--guardar")?),
            "--exigir-firma" => opc.exigir_firma = true,
            "--clave-publica" => {
                opc.clave_publica = Some(tomar_valor(args, &mut i, "--clave-publica")?)
            }
            "--ejecutar" => opc.ejecutar = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'lux espectro escuchar': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--perfil",
                            "--guardar",
                            "--exigir-firma",
                            "--clave-publica",
                            "--ejecutar"
                        ]
                    )
                ))
            }
        }
        i += 1;
    }

    let audio = leer_wav_detallado(Path::new(ruta))
        .map_err(|e| format!("Error al leer '{}': {}", ruta, e))?;
    let dur = (audio.pcm.len() as f32) / (SAMPLE_RATE as f32);
    println!(
        "Audio: {} | {} Hz, {} ch, {} bits | duracion={:.2}s",
        ruta, audio.sample_rate_original, audio.canales_originales, audio.bits_originales, dur
    );

    let perfiles = match perfil_elegido {
        Some(p) => vec![p],
        None => vec![
            PerfilBanda::UltraDqpsk,
            PerfilBanda::UltraDbpsk,
            PerfilBanda::AudibleMfsk,
            PerfilBanda::UltraLargo,
            PerfilBanda::PiezoMfsk,
        ],
    };

    for perfil in perfiles {
        let diag = decodificar_con_diagnostico(&audio.pcm, perfil);
        println!(
            "  [{:11}] pico={:.3} | chirps={} | ok={} | crc_err={} | bloques={}/{}",
            perfil.nombre(),
            diag.nivel_pico,
            diag.chirps_detectados,
            diag.preambulos_ok,
            diag.preambulos_crc_fallido,
            diag.bloques_resueltos,
            diag.total_bloques
                .map(|k| k.to_string())
                .unwrap_or_else(|| "?".into())
        );

        if let Some((tipo, datos, gotas)) = diag.resultado {
            return procesar_recepcion(perfil, tipo, &datos, gotas, None, &opc);
        }
    }

    Err("No se pudo reconstruir ningún paquete completo desde el audio".into())
}

fn cmd_escuchar_vivo(args: &[String]) -> Result<(), String> {
    let mut rate = SAMPLE_RATE;
    let mut canales = 1usize;
    let mut es_f32 = false;
    let mut perfil_elegido: Option<PerfilBanda> = None;
    let mut opc = OpcionesRecepcion {
        guardar: None,
        exigir_firma: false,
        clave_publica: None,
        ejecutar: false,
    };

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rate" => {
                rate = tomar_valor(args, &mut i, "--rate")?
                    .parse()
                    .map_err(|_| "rate inválido")?
            }
            "--canales" => {
                canales = tomar_valor(args, &mut i, "--canales")?
                    .parse()
                    .map_err(|_| "canales inválido")?
            }
            "--formato" => {
                let fmt = tomar_valor(args, &mut i, "--formato")?.to_ascii_lowercase();
                es_f32 = match fmt.as_str() {
                    "s16le" | "i16" => false,
                    "f32le" | "f32" => true,
                    _ => {
                        return Err(format!(
                            "Formato inválido '{}' (usa s16le|f32le).{}",
                            fmt,
                            sufijo_sugerencia(&fmt, &["s16le", "f32le", "i16", "f32"])
                        ))
                    }
                };
            }
            "--perfil" => {
                let p = tomar_valor(args, &mut i, "--perfil")?;
                if p != "auto" {
                    perfil_elegido = Some(PerfilBanda::desde_str(&p).ok_or_else(|| {
                        format!(
                            "Perfil inválido '{}'. Usa: auto | ultra-turbo | ultra | ultra-largo | audible | piezo.{}",
                            p,
                            sufijo_sugerencia(&p, PERFILES_RECEPCION)
                        )
                    })?);
                }
            }
            "--guardar" => opc.guardar = Some(tomar_valor(args, &mut i, "--guardar")?),
            "--exigir-firma" => opc.exigir_firma = true,
            "--clave-publica" => {
                opc.clave_publica = Some(tomar_valor(args, &mut i, "--clave-publica")?)
            }
            "--ejecutar" => opc.ejecutar = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'lux espectro escuchar-vivo': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--rate",
                            "--canales",
                            "--formato",
                            "--perfil",
                            "--guardar",
                            "--exigir-firma",
                            "--clave-publica",
                            "--ejecutar"
                        ]
                    )
                ))
            }
        }
        i += 1;
    }

    if canales == 0 || rate < 8_000 {
        return Err("rate o canales inválidos".into());
    }

    let bytes_por_muestra = if es_f32 { 4 } else { 2 };
    let bytes_por_frame = bytes_por_muestra * canales;
    let mut rx = ReceptorStreaming::nuevo(rate, perfil_elegido);

    eprintln!(
        "[espectro] Escuchando en vivo por stdin ({} Hz, {} ch, {}, perfil={})...",
        rate,
        canales,
        if es_f32 { "f32le" } else { "s16le" },
        perfil_elegido.map(|p| p.nombre()).unwrap_or("auto")
    );

    let stdin = io::stdin();
    let mut lector = stdin.lock();
    let mut crudo = [0u8; 8192];
    let mut resto: Vec<u8> = Vec::with_capacity(8192 + bytes_por_frame);
    let mut muestras: Vec<f32> = Vec::with_capacity(4096);

    let progreso = |p: &crate::espectro::stream::ProgresoStreaming| {
        eprintln!(
            "  [vivo {:11}] t={:5.2}s | bloques={}/{} | gotas={}",
            p.perfil.nombre(),
            p.segundos_audio,
            p.bloques_resueltos,
            p.total_bloques
                .map(|k| k.to_string())
                .unwrap_or_else(|| "?".into()),
            p.gotas_unicas
        );
    };

    loop {
        let n = match lector.read(&mut crudo) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Error leyendo stdin: {}", e)),
        };
        resto.extend_from_slice(&crudo[..n]);
        let frames = resto.len() / bytes_por_frame;
        if frames == 0 {
            continue;
        }
        let consumidos = frames * bytes_por_frame;
        muestras.clear();
        for f in 0..frames {
            let base = f * bytes_por_frame;
            let mut acc = 0.0_f32;
            for c in 0..canales {
                let off = base + c * bytes_por_muestra;
                let s = if es_f32 {
                    f32::from_le_bytes([resto[off], resto[off + 1], resto[off + 2], resto[off + 3]])
                } else {
                    (i16::from_le_bytes([resto[off], resto[off + 1]]) as f32) / 32768.0
                };
                acc += s;
            }
            muestras.push(acc / (canales as f32));
        }
        resto.drain(0..consumidos);

        if rx.alimentar(&muestras, progreso) {
            break;
        }
    }

    if let Some(res) = rx.finalizar(progreso) {
        procesar_recepcion(
            res.perfil,
            res.tipo,
            &res.datos,
            res.gotas_usadas,
            Some(res.segundos_audio),
            &opc,
        )
    } else {
        let (resueltos, total) = rx.bloques_resueltos();
        Err(format!(
            "Fin de flujo ({:.2}s). Paquete incompleto: bloques={}/{}",
            rx.segundos_procesados(),
            resueltos,
            total.map(|k| k.to_string()).unwrap_or_else(|| "?".into())
        ))
    }
}

pub(super) const PERFILES_EMISION: &[&str] =
    &["ultra-turbo", "ultra", "ultra-largo", "audible", "piezo"];
pub(super) const PERFILES_RECEPCION: &[&str] = &[
    "auto",
    "ultra-turbo",
    "ultra",
    "ultra-largo",
    "audible",
    "piezo",
];

pub(super) fn sufijo_sugerencia(buscado: &str, candidatos: &[&str]) -> String {
    match crate::diagnostico::sugerir_cercano(buscado, candidatos.iter().copied()) {
        Some(s) => format!(" ¿Quisiste decir '{}'?", s),
        None => String::new(),
    }
}

pub fn ejecutar_cli_espectro(args: &[String]) -> Result<(), String> {
    match args.first().map(|s| s.as_str()) {
        Some("emitir") => cmd_emitir(&args[1..]),
        Some("pulso") => cmd_pulso(&args[1..]),
        Some("escuchar") => cmd_escuchar(&args[1..]),
        Some("escuchar-vivo") => cmd_escuchar_vivo(&args[1..]),
        Some("nfc") => crate::espectro::cli_nfc::cmd_nfc(&args[1..]),
        Some("-h" | "--help" | "ayuda") | None => {
            println!("{}", uso_espectro());
            Ok(())
        }
        Some(otro) => Err(format!(
            "Subcomando desconocido 'lux espectro {}'. Usa: emitir | pulso | escuchar | escuchar-vivo | nfc.{}",
            otro,
            sufijo_sugerencia(otro, &["emitir", "pulso", "escuchar", "escuchar-vivo", "nfc", "ayuda"])
        )),
    }
}
