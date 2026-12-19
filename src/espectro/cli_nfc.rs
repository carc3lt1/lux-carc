use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::boveda;
use crate::espectro::cli::{
    escribir_pcm_stdout, sufijo_sugerencia, tomar_valor, PERFILES_EMISION, PERFILES_RECEPCION,
};
use crate::espectro::modem::{PerfilBanda, SAMPLE_RATE};
use crate::espectro::nfc::{
    a_hex, calcular_dest_id, calcular_kid_hmac, calcular_tx_hash, construir_pase_pago_con_firmante,
    construir_pase_rapido, decodificar_pase_desde_pcm, emitir_pase_pcm, generar_nonce_64,
    ConfigVerificadorNfc, ContadorEmisorPersistente, ErrorNfc, ParametrosPago, PasePago,
    PaseRapido, VerificadorNfc, MODO_PAGO_V1, MODO_RAPIDO_V1,
};
use crate::espectro::stream::{EventoNfcStreaming, ReceptorNfcStreaming};
use crate::espectro::wav::{escribir_wav, leer_wav_detallado};
use crate::luxnet::IdentidadLux;
use crate::sello;

const GANANCIA_SUSURRO: f32 = 0.35;

fn uso_nfc() -> &'static str {
    "Lux Espectro-NFC — Pases acústicos anti-replay (puertas, bóvedas y pagos)

Uso:
  lux espectro nfc emitir-rapido --llave <ruta> --dest <id> [opciones] (-o <salida.wav> | --stdout)
      --accion <0-255>             Código de acción (defecto: 1)
      --param <0-65535>            Parámetro auxiliar (defecto: 0)
      --seq <u32>                  Contador manual (si se omite, usa contador persistente)
      --seq-estado <ruta>          Archivo de contador monótono del emisor
      --perfil <banda>             Defecto: ultra-turbo (~0.64s)
      --extra <N>                  Gotas redundantes adicionales (defecto: 0)
      --susurro                    Atenúa la emisión (ganancia 0.35) para proximidad corta
      --ganancia <0.05-1.0>        Ganancia explícita de emisión

  lux espectro nfc emitir-pago --dest <id> --tx <especificacion> [opciones] (-o <salida.wav> | --stdout)
      --identidad <ruta>           Clave privada PKCS#8 Ed25519 (defecto: $LUX_HOME/identidad.key)
      --ttl <1-60>                 Ventana de validez en segundos (defecto: 20)
      --perfil <banda>             Defecto: ultra-turbo (~1.75s)
      --extra <N>                  Gotas redundantes adicionales (defecto: 0)
      --susurro | --ganancia <f32> Control de potencia acústica

  lux espectro nfc leer <entrada.wav> --dest <id> (--llave <ruta> | --clave-publica <@hex|ruta>) [opciones]
      --tx <especificacion>        Exige coincidencia exacta de transacción (modo pago)
      --perfil <auto|banda>        Defecto: ultra-turbo
      --estado <ruta>              Almacén persistente anti-replay
      --min-pico <0.0-1.0>         Umbral mínimo de proximidad (defecto: 0.0)
      --json                       Salida JSON de una línea

  lux espectro nfc leer-vivo --dest <id> (--llave <ruta> | --clave-publica <@hex|ruta>) [opciones]
      --rate <Hz>                  Tasa de muestreo de stdin (defecto: 48000)
      --canales <1|2>              Canales de stdin (defecto: 1)
      --formato <s16le|f32le>      Formato PCM de stdin (defecto: s16le)
      --perfil <banda>             Defecto: ultra-turbo (stride ~180ms)
      --tx <especificacion>        Exige coincidencia exacta de transacción
      --estado <ruta>              Almacén persistente anti-replay
      --min-pico <0.0-1.0>         Umbral mínimo de proximidad (defecto: 0.0)
      --continuo                   Mantiene escucha activa para múltiples toques hasta EOF
      --json                       Emite una línea JSON por cada pase aceptado"
}

fn dir_base_lux() -> PathBuf {
    if let Ok(v) = std::env::var("LUX_HOME") {
        let t = v.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let t = home.trim();
        if !t.is_empty() {
            return PathBuf::from(t).join(".lux");
        }
    }
    PathBuf::from(".lux")
}

fn ahora_unix_seg() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cargar_o_crear_identidad_nfc(ruta_explicita: Option<&str>) -> Result<IdentidadLux, String> {
    if let Some(r) = ruta_explicita {
        return IdentidadLux::cargar_de_archivo(Path::new(r));
    }
    if let Ok(r) = std::env::var("LUX_CLAVE_FIRMA") {
        let t = r.trim();
        if !t.is_empty() {
            return IdentidadLux::cargar_de_archivo(Path::new(t));
        }
    }
    let ruta = dir_base_lux().join("identidad.key");
    if ruta.exists() {
        IdentidadLux::cargar_de_archivo(&ruta)
    } else {
        let id = IdentidadLux::generar()?;
        id.guardar_en_archivo(&ruta)?;
        eprintln!(
            "[espectro-nfc] Identidad Ed25519 generada en: {} ({})",
            ruta.display(),
            id.id_corto()
        );
        Ok(id)
    }
}

fn parsear_perfil_emision(p: &str) -> Result<PerfilBanda, String> {
    PerfilBanda::desde_str(p).ok_or_else(|| {
        format!(
            "Perfil inválido '{}'. Usa: ultra-turbo | ultra | ultra-largo | audible | piezo.{}",
            p,
            sufijo_sugerencia(p, PERFILES_EMISION)
        )
    })
}

fn emitir_salida_audio(
    pcm: &[f32],
    salida_wav: Option<&str>,
    a_stdout: bool,
) -> Result<(), String> {
    if a_stdout {
        escribir_pcm_stdout(pcm)
    } else if let Some(ruta) = salida_wav {
        if let Some(padre) = Path::new(ruta).parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre)
                    .map_err(|e| format!("No se pudo crear directorio de salida: {}", e))?;
            }
        }
        escribir_wav(Path::new(ruta), pcm)
            .map_err(|e| format!("Error escribiendo WAV '{}': {}", ruta, e))
    } else {
        Err("Debes indicar -o <salida.wav> o --stdout".into())
    }
}

fn cmd_emitir_rapido(args: &[String]) -> Result<(), String> {
    let mut ruta_llave: Option<String> = None;
    let mut dest: Option<String> = None;
    let mut accion: u8 = 1;
    let mut param: u16 = 0;
    let mut seq_manual: Option<u32> = None;
    let mut ruta_seq: Option<String> = None;
    let mut perfil = PerfilBanda::UltraDqpsk;
    let mut extra: usize = 0;
    let mut ganancia: f32 = 1.0;
    let mut salida_wav: Option<String> = None;
    let mut a_stdout = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--llave" => ruta_llave = Some(tomar_valor(args, &mut i, "--llave")?),
            "--dest" => dest = Some(tomar_valor(args, &mut i, "--dest")?),
            "--accion" => {
                accion = tomar_valor(args, &mut i, "--accion")?
                    .parse()
                    .map_err(|_| "--accion debe ser un entero entre 0 y 255")?;
            }
            "--param" => {
                param = tomar_valor(args, &mut i, "--param")?
                    .parse()
                    .map_err(|_| "--param debe ser un entero entre 0 y 65535")?;
            }
            "--seq" => {
                seq_manual = Some(
                    tomar_valor(args, &mut i, "--seq")?
                        .parse()
                        .map_err(|_| "--seq debe ser un entero u32 >= 1")?,
                );
            }
            "--seq-estado" => ruta_seq = Some(tomar_valor(args, &mut i, "--seq-estado")?),
            "--perfil" => perfil = parsear_perfil_emision(&tomar_valor(args, &mut i, "--perfil")?)?,
            "--extra" => {
                extra = tomar_valor(args, &mut i, "--extra")?
                    .parse()
                    .map_err(|_| "--extra debe ser un entero >= 0")?;
            }
            "--susurro" => ganancia = GANANCIA_SUSURRO,
            "--ganancia" => {
                ganancia = tomar_valor(args, &mut i, "--ganancia")?
                    .parse()
                    .map_err(|_| "--ganancia debe ser un número entre 0.05 y 1.0")?;
            }
            "-o" | "--salida" => salida_wav = Some(tomar_valor(args, &mut i, "-o")?),
            "--stdout" => a_stdout = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'emitir-rapido': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--llave",
                            "--dest",
                            "--accion",
                            "--param",
                            "--seq",
                            "--seq-estado",
                            "--perfil",
                            "--extra",
                            "--susurro",
                            "--ganancia",
                            "-o",
                            "--stdout",
                        ]
                    )
                ));
            }
        }
        i += 1;
    }

    let ruta_llave = ruta_llave.ok_or("Falta --llave <ruta> (archivo de llave 256 bits)")?;
    let dest_nombre = dest.ok_or("Falta --dest <id> (identificador del receptor)")?;
    let clave = boveda::leer_archivo_llave_seguro(Path::new(&ruta_llave))?;
    let dest_id = calcular_dest_id(&dest_nombre);
    let clave_slice: &[u8] = &clave;
    let clave_arr: &[u8; 32] = clave_slice
        .try_into()
        .map_err(|_| "Llave HMAC no mide 32 bytes".to_string())?;
    let kid = calcular_kid_hmac(clave_arr);

    let seq = match seq_manual {
        Some(s) => s,
        None => {
            let ruta_estado = ruta_seq
                .map(PathBuf::from)
                .unwrap_or_else(|| dir_base_lux().join("espectro_nfc_seq.state"));
            let contador = ContadorEmisorPersistente::nuevo(ruta_estado);
            contador
                .siguiente_seq(dest_id, kid)
                .map_err(|e| e.to_string())?
        }
    };

    let trama =
        construir_pase_rapido(clave_arr, dest_id, seq, accion, param).map_err(|e| e.to_string())?;
    let pcm = emitir_pase_pcm(&trama, perfil, extra, ganancia);
    emitir_salida_audio(&pcm, salida_wav.as_deref(), a_stdout)?;

    let dur_seg = (pcm.len() as f32) / (SAMPLE_RATE as f32);
    eprintln!(
        "[espectro-nfc] Pase rápido emitido | perfil={} | dest={} ({}) | kid={} | seq={} | accion={} | param={} | {:.2}s",
        perfil.nombre(),
        dest_nombre,
        a_hex(&dest_id),
        a_hex(&kid),
        seq,
        accion,
        param,
        dur_seg
    );
    Ok(())
}

fn cmd_emitir_pago(args: &[String]) -> Result<(), String> {
    let mut dest: Option<String> = None;
    let mut tx: Option<String> = None;
    let mut ruta_identidad: Option<String> = None;
    let mut ttl_seg: u8 = 20;
    let mut perfil = PerfilBanda::UltraDqpsk;
    let mut extra: usize = 0;
    let mut ganancia: f32 = 1.0;
    let mut salida_wav: Option<String> = None;
    let mut a_stdout = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dest" => dest = Some(tomar_valor(args, &mut i, "--dest")?),
            "--tx" => tx = Some(tomar_valor(args, &mut i, "--tx")?),
            "--identidad" => ruta_identidad = Some(tomar_valor(args, &mut i, "--identidad")?),
            "--ttl" => {
                ttl_seg = tomar_valor(args, &mut i, "--ttl")?
                    .parse()
                    .map_err(|_| "--ttl debe ser un entero entre 1 y 60")?;
            }
            "--perfil" => perfil = parsear_perfil_emision(&tomar_valor(args, &mut i, "--perfil")?)?,
            "--extra" => {
                extra = tomar_valor(args, &mut i, "--extra")?
                    .parse()
                    .map_err(|_| "--extra debe ser un entero >= 0")?;
            }
            "--susurro" => ganancia = GANANCIA_SUSURRO,
            "--ganancia" => {
                ganancia = tomar_valor(args, &mut i, "--ganancia")?
                    .parse()
                    .map_err(|_| "--ganancia debe ser un número entre 0.05 y 1.0")?;
            }
            "-o" | "--salida" => salida_wav = Some(tomar_valor(args, &mut i, "-o")?),
            "--stdout" => a_stdout = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'emitir-pago': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--dest",
                            "--tx",
                            "--identidad",
                            "--ttl",
                            "--perfil",
                            "--extra",
                            "--susurro",
                            "--ganancia",
                            "-o",
                            "--stdout",
                        ]
                    )
                ));
            }
        }
        i += 1;
    }

    let dest_nombre = dest.ok_or("Falta --dest <id> (identificador del receptor/caja)")?;
    let tx_spec = tx.ok_or("Falta --tx <especificacion> (ej. ORDEN-01|GTQ|50.00)")?;
    let identidad = cargar_o_crear_identidad_nfc(ruta_identidad.as_deref())?;
    let dest_id = calcular_dest_id(&dest_nombre);
    let tx_hash = calcular_tx_hash(&tx_spec);
    let nonce = generar_nonce_64().map_err(|e| e.to_string())?;
    let params = ParametrosPago {
        dest_id,
        tx_hash,
        ts_unix: ahora_unix_seg(),
        ttl_seg,
        nonce,
    };

    let trama = construir_pase_pago_con_firmante(identidad.clave_publica(), &params, |msg| {
        identidad.firmar(msg)
    })
    .map_err(|e| e.to_string())?;
    let pcm = emitir_pase_pcm(&trama, perfil, extra, ganancia);
    emitir_salida_audio(&pcm, salida_wav.as_deref(), a_stdout)?;

    let dur_seg = (pcm.len() as f32) / (SAMPLE_RATE as f32);
    eprintln!(
        "[espectro-nfc] Pase pago emitido | perfil={} | dest={} ({}) | tx={} | nonce={} | ttl={}s | emisor={} | {:.2}s",
        perfil.nombre(),
        dest_nombre,
        a_hex(&dest_id),
        a_hex(&tx_hash),
        a_hex(&nonce),
        ttl_seg,
        identidad.id_corto(),
        dur_seg
    );
    Ok(())
}

struct ContextoLecturaNfc {
    dest_nombre: String,
    dest_id: [u8; 4],
    clave_hmac: Option<boveda::BufferSecreto<[u8; boveda::TAM_LLAVE_256]>>,
    clave_pub: Option<[u8; 32]>,
    tx_hash_esperado: Option<[u8; 8]>,
    min_pico: f32,
    json: bool,
    verificador: VerificadorNfc,
}

enum PaseVerificado {
    Rapido(PaseRapido),
    Pago(PasePago),
}

impl ContextoLecturaNfc {
    fn verificar_trama(&mut self, trama: &[u8]) -> Result<PaseVerificado, ErrorNfc> {
        let ahora = ahora_unix_seg();
        match trama.first().copied() {
            Some(MODO_RAPIDO_V1) => {
                let clave = self.clave_hmac.as_ref().ok_or_else(|| {
                    ErrorNfc::FormatoInvalido(
                        "Se recibió pase rápido HMAC pero no se proporcionó --llave".into(),
                    )
                })?;
                let clave_slice: &[u8] = clave;
                let clave_arr: &[u8; 32] = clave_slice
                    .try_into()
                    .map_err(|_| ErrorNfc::FormatoInvalido("Llave HMAC no mide 32 bytes".into()))?;
                self.verificador
                    .verificar_pase_rapido(trama, self.dest_id, clave_arr, ahora)
                    .map(PaseVerificado::Rapido)
            }
            Some(MODO_PAGO_V1) => {
                let pubk = self.clave_pub.as_ref().ok_or_else(|| {
                    ErrorNfc::FormatoInvalido(
                        "Se recibió pase de pago Ed25519 pero no se proporcionó --clave-publica"
                            .into(),
                    )
                })?;
                self.verificador
                    .verificar_pase_pago(trama, self.dest_id, pubk, self.tx_hash_esperado, ahora)
                    .map(PaseVerificado::Pago)
            }
            Some(otro) => Err(ErrorNfc::FormatoInvalido(format!(
                "Modo NFC desconocido 0x{:02x}",
                otro
            ))),
            None => Err(ErrorNfc::SinTramaValida),
        }
    }

    fn imprimir_aceptado(
        &self,
        perfil: PerfilBanda,
        pase: &PaseVerificado,
        nivel_pico: f32,
        seg_vivo: Option<f32>,
    ) {
        match pase {
            PaseVerificado::Rapido(p) => {
                if self.json {
                    println!(
                        "{{\"ok\":true,\"modo\":\"rapido\",\"perfil\":\"{}\",\"dest_id\":\"{}\",\"kid\":\"{}\",\"seq\":{},\"accion\":{},\"param\":{},\"nivel_pico\":{:.4},\"segundos\":{:.3}}}",
                        perfil.nombre(),
                        a_hex(&p.dest_id),
                        a_hex(&p.kid),
                        p.seq,
                        p.accion,
                        p.param,
                        nivel_pico,
                        seg_vivo.unwrap_or(0.0)
                    );
                } else {
                    println!("=== ESPECTRO-NFC ACEPTADO (RAPIDO / HMAC-SHA256) ===");
                    println!("Perfil  : {}", perfil.nombre());
                    println!("Destino : {} ({})", self.dest_nombre, a_hex(&p.dest_id));
                    println!("Llave   : {}", a_hex(&p.kid));
                    println!("Seq     : {}", p.seq);
                    println!("Accion  : {} (param={})", p.accion, p.param);
                    println!("Pico    : {:.3}", nivel_pico);
                    if let Some(s) = seg_vivo {
                        println!("Tiempo  : {:.2}s", s);
                    }
                }
            }
            PaseVerificado::Pago(p) => {
                if self.json {
                    println!(
                        "{{\"ok\":true,\"modo\":\"pago\",\"perfil\":\"{}\",\"dest_id\":\"{}\",\"kid\":\"{}\",\"ts_unix\":{},\"ttl_seg\":{},\"nonce\":\"{}\",\"tx_hash\":\"{}\",\"nivel_pico\":{:.4},\"segundos\":{:.3}}}",
                        perfil.nombre(),
                        a_hex(&p.dest_id),
                        a_hex(&p.kid),
                        p.ts_unix,
                        p.ttl_seg,
                        a_hex(&p.nonce),
                        a_hex(&p.tx_hash),
                        nivel_pico,
                        seg_vivo.unwrap_or(0.0)
                    );
                } else {
                    println!("=== ESPECTRO-NFC ACEPTADO (PAGO / Ed25519) ===");
                    println!("Perfil  : {}", perfil.nombre());
                    println!("Destino : {} ({})", self.dest_nombre, a_hex(&p.dest_id));
                    println!("Emisor  : {}", a_hex(&p.kid));
                    println!("TxHash  : {}", a_hex(&p.tx_hash));
                    println!("Nonce   : {}", a_hex(&p.nonce));
                    println!("Emitido : {} (ttl={}s)", p.ts_unix, p.ttl_seg);
                    println!("Pico    : {:.3}", nivel_pico);
                    if let Some(s) = seg_vivo {
                        println!("Tiempo  : {:.2}s", s);
                    }
                }
            }
        }
    }
}

fn construir_contexto_lectura(
    dest: Option<String>,
    ruta_llave: Option<String>,
    spec_pub: Option<String>,
    tx_spec: Option<String>,
    ruta_estado: Option<String>,
    min_pico: f32,
    json: bool,
) -> Result<ContextoLecturaNfc, String> {
    let dest_nombre = dest.ok_or("Falta --dest <id> (identificador de este receptor)")?;
    if ruta_llave.is_none() && spec_pub.is_none() {
        return Err(
            "Debes indicar --llave <ruta> (HMAC) y/o --clave-publica <@hex|ruta> (Ed25519)".into(),
        );
    }
    let clave_hmac = match ruta_llave {
        Some(r) => Some(boveda::leer_archivo_llave_seguro(Path::new(&r))?),
        None => None,
    };
    let clave_pub = match spec_pub {
        Some(spec) => Some(sello::parsear_clave_publica(&spec)?),
        None => None,
    };
    let tx_hash_esperado = tx_spec.map(|t| calcular_tx_hash(&t));
    let estado = ruta_estado
        .map(PathBuf::from)
        .unwrap_or_else(|| dir_base_lux().join("espectro_nfc_estado.state"));
    Ok(ContextoLecturaNfc {
        dest_id: calcular_dest_id(&dest_nombre),
        dest_nombre,
        clave_hmac,
        clave_pub,
        tx_hash_esperado,
        min_pico,
        json,
        verificador: VerificadorNfc::nuevo(estado, ConfigVerificadorNfc::default()),
    })
}

fn cmd_leer(args: &[String]) -> Result<(), String> {
    let mut entrada: Option<String> = None;
    let mut dest: Option<String> = None;
    let mut ruta_llave: Option<String> = None;
    let mut spec_pub: Option<String> = None;
    let mut tx_spec: Option<String> = None;
    let mut ruta_estado: Option<String> = None;
    let mut perfil_elegido: Option<PerfilBanda> = Some(PerfilBanda::UltraDqpsk);
    let mut min_pico: f32 = 0.0;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dest" => dest = Some(tomar_valor(args, &mut i, "--dest")?),
            "--llave" => ruta_llave = Some(tomar_valor(args, &mut i, "--llave")?),
            "--clave-publica" => spec_pub = Some(tomar_valor(args, &mut i, "--clave-publica")?),
            "--tx" => tx_spec = Some(tomar_valor(args, &mut i, "--tx")?),
            "--estado" => ruta_estado = Some(tomar_valor(args, &mut i, "--estado")?),
            "--perfil" => {
                let p = tomar_valor(args, &mut i, "--perfil")?;
                if p == "auto" {
                    perfil_elegido = None;
                } else {
                    perfil_elegido = Some(PerfilBanda::desde_str(&p).ok_or_else(|| {
                        format!(
                            "Perfil inválido '{}'. Usa: auto | ultra-turbo | ultra | ultra-largo | audible | piezo.{}",
                            p,
                            sufijo_sugerencia(&p, PERFILES_RECEPCION)
                        )
                    })?);
                }
            }
            "--min-pico" => {
                min_pico = tomar_valor(args, &mut i, "--min-pico")?
                    .parse()
                    .map_err(|_| "--min-pico debe ser un número entre 0.0 y 1.0")?;
            }
            "--json" => json = true,
            otro if !otro.starts_with('-') && entrada.is_none() => entrada = Some(otro.to_string()),
            otro => {
                return Err(format!(
                    "Opción desconocida en 'lux espectro nfc leer': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--dest",
                            "--llave",
                            "--clave-publica",
                            "--tx",
                            "--estado",
                            "--perfil",
                            "--min-pico",
                            "--json",
                        ]
                    )
                ));
            }
        }
        i += 1;
    }

    let ruta_wav = entrada.ok_or("Falta <entrada.wav> en 'lux espectro nfc leer'")?;
    let mut ctx = construir_contexto_lectura(
        dest,
        ruta_llave,
        spec_pub,
        tx_spec,
        ruta_estado,
        min_pico,
        json,
    )?;

    let wav = leer_wav_detallado(Path::new(&ruta_wav))
        .map_err(|e| format!("Error leyendo WAV '{}': {}", ruta_wav, e))?;
    let pico_wav = wav.pcm.iter().fold(0.0f32, |m, &x| m.max(x.abs()));

    let perfiles: Vec<PerfilBanda> = match perfil_elegido {
        Some(p) => vec![p],
        None => vec![
            PerfilBanda::UltraDqpsk,
            PerfilBanda::UltraDbpsk,
            PerfilBanda::AudibleMfsk,
            PerfilBanda::UltraLargo,
            PerfilBanda::PiezoMfsk,
        ],
    };

    let mut ultimo_err = ErrorNfc::SinTramaValida;
    for p in perfiles {
        match decodificar_pase_desde_pcm(&wav.pcm, p, ctx.min_pico) {
            Ok(trama) => {
                let aceptado = ctx.verificar_trama(&trama).map_err(|e| e.to_string())?;
                ctx.imprimir_aceptado(p, &aceptado, pico_wav, None);
                return Ok(());
            }
            Err(e @ ErrorNfc::ProximidadInsuficiente { .. }) => {
                return Err(e.to_string());
            }
            Err(e) => ultimo_err = e,
        }
    }

    Err(ultimo_err.to_string())
}

fn cmd_leer_vivo(args: &[String]) -> Result<(), String> {
    let mut rate = SAMPLE_RATE;
    let mut canales = 1usize;
    let mut es_f32 = false;
    let mut perfil = PerfilBanda::UltraDqpsk;
    let mut dest: Option<String> = None;
    let mut ruta_llave: Option<String> = None;
    let mut spec_pub: Option<String> = None;
    let mut tx_spec: Option<String> = None;
    let mut ruta_estado: Option<String> = None;
    let mut min_pico: f32 = 0.0;
    let mut continuo = false;
    let mut json = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--rate" => {
                rate = tomar_valor(args, &mut i, "--rate")?
                    .parse()
                    .map_err(|_| "--rate inválido")?;
            }
            "--canales" => {
                canales = tomar_valor(args, &mut i, "--canales")?
                    .parse()
                    .map_err(|_| "--canales inválido")?;
            }
            "--formato" => {
                let fmt = tomar_valor(args, &mut i, "--formato")?.to_ascii_lowercase();
                es_f32 = match fmt.as_str() {
                    "s16le" | "i16" => false,
                    "f32le" | "f32" => true,
                    _ => return Err(format!("Formato inválido '{}' (usa s16le|f32le)", fmt)),
                };
            }
            "--perfil" => perfil = parsear_perfil_emision(&tomar_valor(args, &mut i, "--perfil")?)?,
            "--dest" => dest = Some(tomar_valor(args, &mut i, "--dest")?),
            "--llave" => ruta_llave = Some(tomar_valor(args, &mut i, "--llave")?),
            "--clave-publica" => spec_pub = Some(tomar_valor(args, &mut i, "--clave-publica")?),
            "--tx" => tx_spec = Some(tomar_valor(args, &mut i, "--tx")?),
            "--estado" => ruta_estado = Some(tomar_valor(args, &mut i, "--estado")?),
            "--min-pico" => {
                min_pico = tomar_valor(args, &mut i, "--min-pico")?
                    .parse()
                    .map_err(|_| "--min-pico debe ser un número entre 0.0 y 1.0")?;
            }
            "--continuo" => continuo = true,
            "--json" => json = true,
            otro => {
                return Err(format!(
                    "Opción desconocida en 'lux espectro nfc leer-vivo': '{}'.{}",
                    otro,
                    sufijo_sugerencia(
                        otro,
                        &[
                            "--rate",
                            "--canales",
                            "--formato",
                            "--perfil",
                            "--dest",
                            "--llave",
                            "--clave-publica",
                            "--tx",
                            "--estado",
                            "--min-pico",
                            "--continuo",
                            "--json",
                        ]
                    )
                ));
            }
        }
        i += 1;
    }

    if canales == 0 || rate < 8_000 {
        return Err("rate o canales inválidos".into());
    }

    let mut ctx = construir_contexto_lectura(
        dest,
        ruta_llave,
        spec_pub,
        tx_spec,
        ruta_estado,
        min_pico,
        json,
    )?;

    let bytes_por_muestra = if es_f32 { 4 } else { 2 };
    let bytes_por_frame = bytes_por_muestra * canales;
    let mut rx = ReceptorNfcStreaming::nuevo(rate, perfil);

    eprintln!(
        "[espectro-nfc] Escuchando en vivo ({} Hz, {} ch, perfil={}, dest={}, continuo={})...",
        rate,
        canales,
        perfil.nombre(),
        ctx.dest_nombre,
        continuo
    );

    let stdin = io::stdin();
    let mut lector = stdin.lock();
    let mut crudo = [0u8; 8192];
    let mut resto: Vec<u8> = Vec::with_capacity(8192 + bytes_por_frame);
    let mut muestras: Vec<f32> = Vec::with_capacity(4096);

    let mut aceptados = 0usize;
    let mut ultimo_error: Option<String> = None;

    let mut manejar_evento = |ev: EventoNfcStreaming| -> bool {
        if ctx.min_pico > 0.0 && ev.nivel_pico < ctx.min_pico {
            let msg = ErrorNfc::ProximidadInsuficiente {
                pico_milli: (ev.nivel_pico * 1000.0).round() as u32,
                minimo_milli: (ctx.min_pico * 1000.0).round() as u32,
            }
            .to_string();
            eprintln!(
                "[espectro-nfc] Rechazado ({:.2}s): {}",
                ev.segundos_audio, msg
            );
            ultimo_error = Some(msg);
            return false;
        }
        match ctx.verificar_trama(&ev.datos) {
            Ok(pase) => {
                ctx.imprimir_aceptado(ev.perfil, &pase, ev.nivel_pico, Some(ev.segundos_audio));
                aceptados += 1;
                !continuo
            }
            Err(e) => {
                let msg = e.to_string();
                eprintln!(
                    "[espectro-nfc] Rechazado ({:.2}s): {}",
                    ev.segundos_audio, msg
                );
                ultimo_error = Some(msg);
                false
            }
        }
    };

    let mut detener = false;
    while !detener {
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

        rx.alimentar(&muestras, |ev| {
            if !detener && manejar_evento(ev) {
                detener = true;
            }
        });
    }

    if !detener {
        rx.finalizar(|ev| {
            if !detener && manejar_evento(ev) {
                detener = true;
            }
        });
    }

    if aceptados > 0 || continuo {
        Ok(())
    } else {
        Err(ultimo_error.unwrap_or_else(|| {
            format!(
                "Fin de flujo ({:.2}s) sin ningún pase Espectro-NFC aceptado",
                rx.segundos_procesados()
            )
        }))
    }
}

pub fn cmd_nfc(args: &[String]) -> Result<(), String> {
    match args.first().map(|s| s.as_str()) {
        Some("emitir-rapido") => cmd_emitir_rapido(&args[1..]),
        Some("emitir-pago") => cmd_emitir_pago(&args[1..]),
        Some("leer") => cmd_leer(&args[1..]),
        Some("leer-vivo") => cmd_leer_vivo(&args[1..]),
        Some("-h" | "--help" | "ayuda") | None => {
            println!("{}", uso_nfc());
            Ok(())
        }
        Some(otro) => Err(format!(
            "Subcomando desconocido 'lux espectro nfc {}'. Usa: emitir-rapido | emitir-pago | leer | leer-vivo.{}",
            otro,
            sufijo_sugerencia(
                otro,
                &["emitir-rapido", "emitir-pago", "leer", "leer-vivo", "ayuda"]
            )
        )),
    }
}
