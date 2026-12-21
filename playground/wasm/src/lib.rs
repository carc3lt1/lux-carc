//! Puente `cdylib` puro para compilar, auditar y decodificar audio Lux Espectro
//! en el navegador sin dependencias externas (`wasm-bindgen`, Node ni bundlers).

use std::fmt::Write as _;
use std::sync::Mutex;

use lux_compiler::espectro::fountain::TipoCarga;
use lux_compiler::espectro::modem::{PerfilBanda, SAMPLE_RATE};
use lux_compiler::espectro::pulso::PulsoTelemetria;
use lux_compiler::espectro::wav::parsear_wav_bytes;
use lux_compiler::espectro::{
    decodificar_con_diagnostico, emitir_a_pcm, DiagnosticoEscucha, ReceptorStreaming,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Estado {
    wasm: Vec<u8>,
    meta: Vec<u8>,
    espectro_json: Vec<u8>,
    espectro_datos: Vec<u8>,
    espectro_pcm: Vec<f32>,
    stream: Option<ReceptorStreaming>,
}

impl Estado {
    const fn vacio() -> Self {
        Self {
            wasm: Vec::new(),
            meta: Vec::new(),
            espectro_json: Vec::new(),
            espectro_datos: Vec::new(),
            espectro_pcm: Vec::new(),
            stream: None,
        }
    }
}

static ESTADO: Mutex<Estado> = Mutex::new(Estado::vacio());

fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_opcion(v: Option<&str>) -> String {
    match v {
        Some(s) => escapar_json(s),
        None => "null".to_string(),
    }
}

fn json_lista(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escapar_json(item));
    }
    out.push(']');
    out
}

fn a_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{:02x}", b);
    }
    s
}

fn guardar_error(msg: &str) {
    let meta = format!(
        "{{\"ok\":false,\"version\":{},\"tamano\":0,\"permisos_lux\":null,\"firma_lux\":null,\"imports\":[],\"exports\":[],\"error\":{}}}",
        escapar_json(VERSION),
        escapar_json(msg)
    );
    if let Ok(mut estado) = ESTADO.lock() {
        estado.wasm.clear();
        estado.meta = meta.into_bytes();
    }
}

fn guardar_espectro_error(msg: &str) {
    let json = format!(
        "{{\"ok\":false,\"decodificado\":false,\"error\":{}}}",
        escapar_json(msg)
    );
    if let Ok(mut estado) = ESTADO.lock() {
        estado.espectro_datos.clear();
        estado.espectro_json = json.into_bytes();
    }
}

fn perfil_desde_id(id: u32) -> Option<PerfilBanda> {
    match id {
        1 => Some(PerfilBanda::AudibleMfsk),
        2 => Some(PerfilBanda::UltraDqpsk),
        3 => Some(PerfilBanda::UltraDbpsk),
        4 => Some(PerfilBanda::UltraLargo),
        5 => Some(PerfilBanda::PiezoMfsk),
        _ => None,
    }
}

fn nombre_perfil(p: PerfilBanda) -> &'static str {
    match p {
        PerfilBanda::UltraDqpsk => "ultra-turbo",
        PerfilBanda::UltraDbpsk => "ultra",
        PerfilBanda::UltraLargo => "ultra-largo",
        PerfilBanda::AudibleMfsk => "audible",
        PerfilBanda::PiezoMfsk => "piezo",
    }
}

fn nombre_tipo(t: TipoCarga) -> &'static str {
    match t {
        TipoCarga::CapsulaWasm => "capsula_wasm",
        TipoCarga::PulsoTelemetria => "pulso",
        TipoCarga::DatosCrudos => "datos",
        TipoCarga::PaseNfc => "nfc",
    }
}

fn remuestrear_a_48k(pcm: &[f32], sr_in: u32) -> Vec<f32> {
    if sr_in == 0 || sr_in == SAMPLE_RATE || pcm.is_empty() {
        return pcm.to_vec();
    }
    let ratio = f64::from(sr_in) / f64::from(SAMPLE_RATE);
    let out_len = ((pcm.len() as f64) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    let a = 4.0_f64;
    let max_idx = (pcm.len() - 1) as isize;

    for i in 0..out_len {
        let pos = (i as f64) * ratio;
        let centro = pos.floor() as isize;
        let ini = (centro - 3).max(0) as usize;
        let fin = (centro + 4).min(max_idx) as usize;
        let mut sum = 0.0_f64;
        let mut wsum = 0.0_f64;
        for (offset, &muestra) in pcm[ini..=fin].iter().enumerate() {
            let x = pos - ((ini + offset) as f64);
            let ax = x.abs();
            let w = if ax < 1e-9 {
                1.0
            } else if ax >= a {
                0.0
            } else {
                let px = std::f64::consts::PI * x;
                (px.sin() / px) * ((px / a).sin() / (px / a))
            };
            sum += f64::from(muestra) * w;
            wsum += w;
        }
        out.push(if wsum.abs() > 1e-9 {
            (sum / wsum) as f32
        } else {
            0.0
        });
    }
    out
}

fn serializar_nfc_json(datos: &[u8]) -> String {
    if datos.len() == 32 && datos[0] == 0x11 {
        let kid = a_hex(&datos[1..5]);
        let dest_id = a_hex(&datos[5..9]);
        let seq = u32::from_be_bytes([datos[9], datos[10], datos[11], datos[12]]);
        let accion = datos[13];
        let param = u16::from_be_bytes([datos[14], datos[15]]);
        let cabecera_hex = a_hex(&datos[0..16]);
        let mac_hex = a_hex(&datos[16..32]);
        format!(
            "{{\"modo\":\"rapido\",\"kid\":{},\"dest_id\":{},\"seq\":{},\"accion\":{},\"param\":{},\"cabecera_hex\":{},\"mac_hex\":{}}}",
            escapar_json(&kid),
            escapar_json(&dest_id),
            seq,
            accion,
            param,
            escapar_json(&cabecera_hex),
            escapar_json(&mac_hex)
        )
    } else if datos.len() == 96 && datos[0] == 0x12 {
        let kid = a_hex(&datos[1..5]);
        let dest_id = a_hex(&datos[5..9]);
        let ts_unix = u64::from_be_bytes([
            0, 0, datos[9], datos[10], datos[11], datos[12], datos[13], datos[14],
        ]);
        let ttl_seg = datos[15];
        let nonce = a_hex(&datos[16..24]);
        let tx_hash = a_hex(&datos[24..32]);
        let cabecera_hex = a_hex(&datos[0..32]);
        let firma_hex = a_hex(&datos[32..96]);
        format!(
            "{{\"modo\":\"pago\",\"kid\":{},\"dest_id\":{},\"ts_unix\":{},\"ttl_seg\":{},\"nonce\":{},\"tx_hash\":{},\"cabecera_hex\":{},\"firma_hex\":{}}}",
            escapar_json(&kid),
            escapar_json(&dest_id),
            ts_unix,
            ttl_seg,
            escapar_json(&nonce),
            escapar_json(&tx_hash),
            escapar_json(&cabecera_hex),
            escapar_json(&firma_hex)
        )
    } else {
        format!(
            "{{\"modo\":\"desconocido\",\"tamano\":{},\"crudo_hex\":{}}}",
            datos.len(),
            escapar_json(&a_hex(datos))
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn serializar_exito_json(
    perfil: PerfilBanda,
    tipo: TipoCarga,
    datos: &[u8],
    gotas: usize,
    nivel_pico: f32,
    chirps: usize,
    preambulos_ok: usize,
    bloques_resueltos: usize,
    total_bloques: Option<usize>,
    segundos: f32,
) -> String {
    let total_bloques_json = match total_bloques {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    };
    let texto_opt = std::str::from_utf8(datos).ok();
    let es_utf8 = texto_opt.is_some();
    let texto_json = match (tipo, texto_opt) {
        (TipoCarga::DatosCrudos, Some(s)) => escapar_json(s),
        _ => "null".to_string(),
    };
    let nfc_json = if tipo == TipoCarga::PaseNfc {
        serializar_nfc_json(datos)
    } else {
        "null".to_string()
    };
    let pulso_json = if tipo == TipoCarga::PulsoTelemetria {
        if let Some(p) = PulsoTelemetria::decodificar(datos) {
            format!(
                "{{\"latitud\":{:.7},\"longitud\":{:.7},\"bpm\":{},\"temp_c\":{:.1},\"bateria_pct\":{},\"sos\":{}}}",
                p.latitud,
                p.longitud,
                p.bpm,
                f64::from(p.temp_decimas_c) / 10.0,
                p.bateria_pct,
                p.sos
            )
        } else {
            "null".to_string()
        }
    } else {
        "null".to_string()
    };

    format!(
        "{{\"ok\":true,\"decodificado\":true,\"perfil\":{},\"tipo\":{},\"gotas\":{},\"tamano\":{},\"nivel_pico\":{:.4},\"chirps\":{},\"preambulos_ok\":{},\"bloques_resueltos\":{},\"total_bloques\":{},\"gotas_unicas\":{},\"segundos\":{:.2},\"es_utf8\":{},\"texto\":{},\"nfc\":{},\"pulso\":{},\"error\":null}}",
        escapar_json(nombre_perfil(perfil)),
        escapar_json(nombre_tipo(tipo)),
        gotas,
        datos.len(),
        nivel_pico,
        chirps,
        preambulos_ok,
        bloques_resueltos,
        total_bloques_json,
        gotas,
        segundos,
        es_utf8,
        texto_json,
        nfc_json,
        pulso_json
    )
}

fn serializar_diagnostico_json(diag: &DiagnosticoEscucha) -> (i32, String, Vec<u8>) {
    if let Some((tipo, datos, gotas)) = &diag.resultado {
        let json = serializar_exito_json(
            diag.perfil,
            *tipo,
            datos,
            *gotas,
            diag.nivel_pico,
            diag.chirps_detectados,
            diag.preambulos_ok,
            diag.bloques_resueltos,
            diag.total_bloques,
            0.0,
        );
        (0, json, datos.clone())
    } else {
        let total_bloques_json = match diag.total_bloques {
            Some(n) => n.to_string(),
            None => "null".to_string(),
        };
        let json = format!(
            "{{\"ok\":true,\"decodificado\":false,\"perfil\":{},\"tipo\":null,\"gotas\":0,\"tamano\":0,\"nivel_pico\":{:.4},\"chirps\":{},\"preambulos_ok\":{},\"bloques_resueltos\":{},\"total_bloques\":{},\"gotas_unicas\":0,\"segundos\":0.00,\"es_utf8\":false,\"texto\":null,\"nfc\":null,\"pulso\":null,\"error\":null}}",
            escapar_json(nombre_perfil(diag.perfil)),
            diag.nivel_pico,
            diag.chirps_detectados,
            diag.preambulos_ok,
            diag.bloques_resueltos,
            total_bloques_json
        );
        (1, json, Vec::new())
    }
}

fn decodificar_pcm_a_estado(pcm: &[f32], perfil_id: u32) -> i32 {
    let perfiles: &[PerfilBanda] = match perfil_desde_id(perfil_id) {
        Some(PerfilBanda::AudibleMfsk) => &[PerfilBanda::AudibleMfsk],
        Some(PerfilBanda::UltraDqpsk) => &[PerfilBanda::UltraDqpsk],
        Some(PerfilBanda::UltraDbpsk) => &[PerfilBanda::UltraDbpsk],
        Some(PerfilBanda::UltraLargo) => &[PerfilBanda::UltraLargo],
        Some(PerfilBanda::PiezoMfsk) => &[PerfilBanda::PiezoMfsk],
        None => &[
            PerfilBanda::UltraDqpsk,
            PerfilBanda::AudibleMfsk,
            PerfilBanda::UltraDbpsk,
            PerfilBanda::UltraLargo,
            PerfilBanda::PiezoMfsk,
        ],
    };

    let mut mejor_diag: Option<DiagnosticoEscucha> = None;
    for &perfil in perfiles {
        let diag = decodificar_con_diagnostico(pcm, perfil);
        if diag.resultado.is_some() {
            let (rc, json, datos) = serializar_diagnostico_json(&diag);
            if let Ok(mut estado) = ESTADO.lock() {
                estado.espectro_json = json.into_bytes();
                estado.espectro_datos = datos;
            }
            return rc;
        }
        let reemplazar = match &mejor_diag {
            None => true,
            Some(prev) => {
                (diag.bloques_resueltos, diag.preambulos_ok, diag.chirps_detectados)
                    > (prev.bloques_resueltos, prev.preambulos_ok, prev.chirps_detectados)
            }
        };
        if reemplazar {
            mejor_diag = Some(diag);
        }
    }

    if let Some(diag) = mejor_diag {
        let (rc, json, datos) = serializar_diagnostico_json(&diag);
        if let Ok(mut estado) = ESTADO.lock() {
            estado.espectro_json = json.into_bytes();
            estado.espectro_datos = datos;
        }
        rc
    } else {
        guardar_espectro_error("Sin muestras PCM para decodificar");
        2
    }
}

fn alimentar_stream_a_estado(pcm: &[f32]) -> i32 {
    let Ok(mut estado) = ESTADO.lock() else {
        return 2;
    };
    let stream = estado
        .stream
        .get_or_insert_with(|| ReceptorStreaming::nuevo(SAMPLE_RATE, None));

    let listo = stream.alimentar(pcm);
    if listo {
        if let Some(res) = stream.tomar_resultado() {
            let st = stream.estado();
            let json = serializar_exito_json(
                res.perfil,
                res.tipo,
                &res.datos,
                res.gotas_usadas,
                res.nivel_pico,
                st.chirps,
                st.preambulos_ok,
                res.bloques_resueltos,
                res.total_bloques,
                res.segundos_audio,
            );
            stream.reiniciar();
            estado.espectro_json = json.into_bytes();
            estado.espectro_datos = res.datos;
            return 0;
        }
    }

    let st = stream.estado();
    let perfil_txt = st.perfil.map(nombre_perfil).unwrap_or("auto");
    let total_bloques_json = match st.total_bloques {
        Some(n) => n.to_string(),
        None => "null".to_string(),
    };
    let json = format!(
        "{{\"ok\":true,\"decodificado\":false,\"perfil\":{},\"tipo\":null,\"gotas\":0,\"tamano\":0,\"nivel_pico\":{:.4},\"chirps\":{},\"preambulos_ok\":{},\"bloques_resueltos\":{},\"total_bloques\":{},\"gotas_unicas\":{},\"segundos\":{:.2},\"es_utf8\":false,\"texto\":null,\"nfc\":null,\"pulso\":null,\"error\":null}}",
        escapar_json(perfil_txt),
        st.nivel_pico,
        st.chirps,
        st.preambulos_ok,
        st.bloques_resueltos,
        total_bloques_json,
        st.gotas_unicas,
        st.segundos_audio
    );
    estado.espectro_json = json.into_bytes();
    estado.espectro_datos.clear();
    1
}

pub fn compilar_a_estado(codigo: &str) -> i32 {
    match lux_compiler::compilar_puro(codigo) {
        Ok(res) => {
            let aud = &res.auditoria;
            let meta = format!(
                "{{\"ok\":true,\"version\":{},\"tamano\":{},\"permisos_lux\":{},\"firma_lux\":{},\"imports\":{},\"exports\":{},\"error\":null}}",
                escapar_json(VERSION),
                aud.tamano,
                json_opcion(aud.permisos_lux.as_deref()),
                json_opcion(aud.firma_lux.as_deref()),
                json_lista(&aud.imports),
                json_lista(&aud.exports)
            );
            if let Ok(mut estado) = ESTADO.lock() {
                estado.wasm = res.wasm;
                estado.meta = meta.into_bytes();
            }
            0
        }
        Err(err) => {
            guardar_error(&err);
            1
        }
    }
}

#[no_mangle]
pub extern "C" fn lux_alloc(len: usize) -> *mut u8 {
    if len == 0 {
        return std::ptr::NonNull::dangling().as_ptr();
    }
    let buf = vec![0u8; len].into_boxed_slice();
    Box::into_raw(buf) as *mut u8
}

/// # Safety
/// `ptr` debe haber sido devuelto por `lux_alloc` con exactamente el mismo `len`
/// y no haber sido liberado previamente.
#[no_mangle]
pub unsafe extern "C" fn lux_free(ptr: *mut u8, len: usize) {
    if len == 0 || ptr.is_null() {
        return;
    }
    let slice = std::ptr::slice_from_raw_parts_mut(ptr, len);
    drop(Box::from_raw(slice));
}

/// Compila código fuente `.lux` UTF-8 y almacena el binario WASM + metadatos JSON.
/// Devuelve `0` si compiló, `1` si hubo error de sintaxis/capacidades, `2` si la entrada es inválida.
///
/// # Safety
/// Si `src_len > 0`, `src_ptr` debe apuntar a `src_len` bytes válidos y legibles en memoria.
#[no_mangle]
pub unsafe extern "C" fn lux_compilar(src_ptr: *const u8, src_len: usize) -> i32 {
    let bytes = if src_len == 0 {
        &[]
    } else if src_ptr.is_null() {
        guardar_error("Puntero de código fuente nulo");
        return 2;
    } else {
        std::slice::from_raw_parts(src_ptr, src_len)
    };

    match std::str::from_utf8(bytes) {
        Ok(codigo) => compilar_a_estado(codigo),
        Err(_) => {
            guardar_error("El código fuente no es UTF-8 válido");
            2
        }
    }
}

/// Inicializa o reinicia el receptor continuo `ReceptorStreaming` para el micrófono.
#[no_mangle]
pub extern "C" fn lux_espectro_stream_iniciar(sample_rate: u32, perfil_id: u32) -> i32 {
    let sr = if sample_rate == 0 {
        SAMPLE_RATE
    } else {
        sample_rate
    };
    if let Ok(mut estado) = ESTADO.lock() {
        estado.stream = Some(ReceptorStreaming::nuevo(sr, perfil_desde_id(perfil_id)));
        estado.espectro_datos.clear();
        return 0;
    }
    2
}

/// Alimenta un bloque continuo de muestras PCM mono `f32` al `ReceptorStreaming`.
/// Devuelve `0` si completó un paquete, `1` si sigue acumulando gotas, `2` si la entrada es inválida.
///
/// # Safety
/// Si `num_muestras > 0`, `pcm_ptr` debe apuntar a `num_muestras * 4` bytes legibles en memoria.
#[no_mangle]
pub unsafe extern "C" fn lux_espectro_stream_alimentar(
    pcm_ptr: *const u8,
    num_muestras: usize,
) -> i32 {
    if num_muestras == 0 || pcm_ptr.is_null() {
        guardar_espectro_error("Bloque PCM vacío en stream");
        return 2;
    }
    let bytes = std::slice::from_raw_parts(pcm_ptr, num_muestras.saturating_mul(4));
    let mut pcm = Vec::with_capacity(num_muestras);
    for &chunk in bytes.as_chunks::<4>().0 {
        pcm.push(f32::from_le_bytes(chunk));
    }
    alimentar_stream_a_estado(&pcm)
}

/// Decodifica muestras PCM mono `f32` (remuestreando a 48 kHz si `sample_rate != 48000`).
/// `perfil_id`: 0=auto, 1=audible, 2=ultra-turbo, 3=ultra, 4=ultra-largo, 5=piezo.
///
/// # Safety
/// Si `num_muestras > 0`, `pcm_ptr` debe apuntar a `num_muestras * 4` bytes legibles en memoria.
#[no_mangle]
pub unsafe extern "C" fn lux_espectro_decodificar_pcm(
    pcm_ptr: *const u8,
    num_muestras: usize,
    sample_rate: u32,
    perfil_id: u32,
) -> i32 {
    if num_muestras == 0 || pcm_ptr.is_null() {
        guardar_espectro_error("Búfer PCM vacío");
        return 2;
    }
    let bytes = std::slice::from_raw_parts(pcm_ptr, num_muestras.saturating_mul(4));
    let mut pcm = Vec::with_capacity(num_muestras);
    for &chunk in bytes.as_chunks::<4>().0 {
        pcm.push(f32::from_le_bytes(chunk));
    }
    let pcm_48k = remuestrear_a_48k(&pcm, sample_rate);
    decodificar_pcm_a_estado(&pcm_48k, perfil_id)
}

/// Decodifica un archivo `.wav` completo en memoria (cualquier frecuencia 8..192 kHz).
///
/// # Safety
/// Si `wav_len > 0`, `wav_ptr` debe apuntar a `wav_len` bytes válidos y legibles en memoria.
#[no_mangle]
pub unsafe extern "C" fn lux_espectro_decodificar_wav(
    wav_ptr: *const u8,
    wav_len: usize,
    perfil_id: u32,
) -> i32 {
    if wav_len == 0 || wav_ptr.is_null() {
        guardar_espectro_error("Archivo WAV vacío");
        return 2;
    }
    let bytes = std::slice::from_raw_parts(wav_ptr, wav_len);
    match parsear_wav_bytes(bytes) {
        Ok(audio) => decodificar_pcm_a_estado(&audio.pcm, perfil_id),
        Err(e) => {
            guardar_espectro_error(&format!("WAV inválido: {}", e));
            2
        }
    }
}

/// Modula bytes a PCM mono `f32` a 48 kHz para reproducir por bocina desde el navegador.
/// `tipo_id`: 1=wasm, 2=pulso, 3=datos, 4=nfc. `perfil_id`: 1=audible, 2=ultra-turbo, 3=ultra, 4=ultra-largo, 5=piezo.
///
/// # Safety
/// Si `data_len > 0`, `data_ptr` debe apuntar a `data_len` bytes válidos y legibles en memoria.
#[no_mangle]
pub unsafe extern "C" fn lux_espectro_emitir_pcm(
    data_ptr: *const u8,
    data_len: usize,
    tipo_id: u32,
    perfil_id: u32,
) -> i32 {
    if data_len == 0 || data_ptr.is_null() {
        guardar_espectro_error("Payload vacío para emisión");
        return 2;
    }
    let bytes = std::slice::from_raw_parts(data_ptr, data_len);
    let tipo = TipoCarga::desde_u8(tipo_id as u8).unwrap_or(TipoCarga::DatosCrudos);
    let perfil = perfil_desde_id(perfil_id).unwrap_or(PerfilBanda::AudibleMfsk);
    let redundancia = if tipo == TipoCarga::PaseNfc {
        3.0
    } else {
        1.5
    };
    let pcm = emitir_a_pcm(bytes, tipo, perfil, 1, redundancia);
    if let Ok(mut estado) = ESTADO.lock() {
        estado.espectro_pcm = pcm;
    }
    0
}

#[no_mangle]
pub extern "C" fn lux_wasm_ptr() -> *const u8 {
    ESTADO.lock().map(|e| e.wasm.as_ptr()).unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_wasm_len() -> usize {
    ESTADO.lock().map(|e| e.wasm.len()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn lux_meta_ptr() -> *const u8 {
    ESTADO.lock().map(|e| e.meta.as_ptr()).unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_meta_len() -> usize {
    ESTADO.lock().map(|e| e.meta.len()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn lux_espectro_json_ptr() -> *const u8 {
    ESTADO
        .lock()
        .map(|e| e.espectro_json.as_ptr())
        .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_espectro_json_len() -> usize {
    ESTADO.lock().map(|e| e.espectro_json.len()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn lux_espectro_datos_ptr() -> *const u8 {
    ESTADO
        .lock()
        .map(|e| e.espectro_datos.as_ptr())
        .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_espectro_datos_len() -> usize {
    ESTADO.lock().map(|e| e.espectro_datos.len()).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn lux_espectro_pcm_ptr() -> *const f32 {
    ESTADO
        .lock()
        .map(|e| e.espectro_pcm.as_ptr())
        .unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn lux_espectro_pcm_len() -> usize {
    ESTADO.lock().map(|e| e.espectro_pcm.len()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compila_y_serializa_auditoria_json() {
        let rc = compilar_a_estado("pide consola\nmuestra \"hola playground\"\n");
        assert_eq!(rc, 0);
        let estado = ESTADO.lock().unwrap();
        assert!(estado.wasm.starts_with(b"\0asm"));
        let json = std::str::from_utf8(&estado.meta).unwrap();
        assert!(json.contains("\"ok\":true"));
        assert!(json.contains("wasi_snapshot_preview1.fd_write"));
        assert!(json.contains("\"firma_lux\":\"CARC3LT\""));
    }

    #[test]
    fn reporta_error_de_sandbox_en_json() {
        let rc = compilar_a_estado("muestra \"sin permiso\"\n");
        assert_eq!(rc, 1);
        let estado = ESTADO.lock().unwrap();
        assert!(estado.wasm.is_empty());
        let json = std::str::from_utf8(&estado.meta).unwrap();
        assert!(json.contains("\"ok\":false"));
        assert!(json.contains("pide consola"));
    }

    #[test]
    fn espectro_roundtrip_texto_y_pase_nfc() {
        let codigo = "pide consola\nmuestra \"hola por sonido\"\n";
        let pcm = emitir_a_pcm(codigo.as_bytes(), TipoCarga::DatosCrudos, PerfilBanda::AudibleMfsk, 1, 1.5);
        let rc = decodificar_pcm_a_estado(&pcm, 1);
        assert_eq!(rc, 0);
        {
            let st = ESTADO.lock().unwrap();
            let json = std::str::from_utf8(&st.espectro_json).unwrap();
            assert!(json.contains("\"decodificado\":true"), "{}", json);
            assert!(json.contains("\"tipo\":\"datos\""), "{}", json);
            assert_eq!(st.espectro_datos, codigo.as_bytes());
        }

        let mut pase = [0u8; 32];
        pase[0] = 0x11;
        pase[1..5].copy_from_slice(&[0x73, 0xac, 0x4f, 0x66]);
        pase[5..9].copy_from_slice(&[0x51, 0x26, 0x22, 0x2b]);
        pase[9..13].copy_from_slice(&7u32.to_be_bytes());
        pase[13] = 1;
        pase[14..16].copy_from_slice(&30u16.to_be_bytes());
        let pcm_nfc = emitir_a_pcm(&pase, TipoCarga::PaseNfc, PerfilBanda::UltraDqpsk, 1, 2.0);
        let rc_nfc = decodificar_pcm_a_estado(&pcm_nfc, 2);
        assert_eq!(rc_nfc, 0);
        let st = ESTADO.lock().unwrap();
        let json = std::str::from_utf8(&st.espectro_json).unwrap();
        assert!(json.contains("\"tipo\":\"nfc\""), "{}", json);
        assert!(json.contains("\"modo\":\"rapido\""), "{}", json);
        assert!(json.contains("\"seq\":7"), "{}", json);
    }

    #[test]
    fn espectro_streaming_acumula_script_largo_en_bloques() {
        let script_largo = concat!(
            "pide consola\n",
            "funcion fib(n: entero) -> entero {\n",
            "    si n <= 1 { retorna n }\n",
            "    retorna fib(n - 1) + fib(n - 2)\n",
            "}\n",
            "para i en 0..8 {\n",
            "    muestra \"fib(\" + a_texto(i) + \") = \" + a_texto(fib(i))\n",
            "}\n",
            "muestra \"Transmitido completo por ReceptorStreaming WASM\"\n"
        );
        let mut pcm = emitir_a_pcm(
            script_largo.as_bytes(),
            TipoCarga::DatosCrudos,
            PerfilBanda::AudibleMfsk,
            1,
            2.0,
        );
        // Añadir cola de silencio para disparar la última ventana de paso
        pcm.resize(pcm.len() + 36_000, 0.0);

        assert_eq!(lux_espectro_stream_iniciar(48_000, 1), 0);
        let mut decodificado = false;
        for bloque in pcm.chunks(4096) {
            if alimentar_stream_a_estado(bloque) == 0 {
                decodificado = true;
                break;
            }
        }
        assert!(decodificado, "ReceptorStreaming debe acumular múltiples gotas en audible");
        let st = ESTADO.lock().unwrap();
        assert_eq!(st.espectro_datos, script_largo.as_bytes());
        let json = std::str::from_utf8(&st.espectro_json).unwrap();
        assert!(json.contains("\"decodificado\":true"), "{}", json);
        assert!(json.contains("\"perfil\":\"audible\""), "{}", json);
    }
    #[test]
    fn espectro_roundtrip_paquete_cifrado_binario() {
        let mut paquete = Vec::from(&b"LUXC\x01"[..]);
        paquete.extend_from_slice(&[0xAB; 16]); // salt
        paquete.extend_from_slice(&[0xCD; 12]); // iv
        paquete.extend_from_slice(&[0xEF; 32]); // ciphertext + tag
        let pcm = emitir_a_pcm(&paquete, TipoCarga::DatosCrudos, PerfilBanda::UltraDqpsk, 1, 1.5);
        let rc = decodificar_pcm_a_estado(&pcm, 2);
        assert_eq!(rc, 0);
        let st = ESTADO.lock().unwrap();
        assert_eq!(st.espectro_datos, paquete);
        let json = std::str::from_utf8(&st.espectro_json).unwrap();
        assert!(json.contains("\"es_utf8\":false"), "{}", json);
        assert!(json.contains("\"texto\":null"), "{}", json);
    }

}
