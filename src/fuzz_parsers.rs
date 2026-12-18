use crate::boveda::{
    abrir_boveda, inspeccionar_boveda, sellar_boveda, CredencialBoveda, OpcionesBoveda,
};
use crate::luxnet::IdentidadLux;
use crate::lxp::{
    leer_trama_desde_reader, validar_trama_descifrada_lxp, PeticionLxp, RespuestaLxp, MAX_TRAMA_LXP,
};
use crate::manifiesto::{parsear_dotenv, parsear_manifiesto};
use crate::mqtt::{
    decodificar_remaining_length, fuzz_decodificar_publish_y_props, parsear_opciones_mqtt_json,
    parsear_paquete_mqtt_de, parsear_url_mqtt,
};
use crate::red::{
    leer_cabeceras_http, leer_frame, leer_peticion_http_de, leer_respuesta_http_de,
    parsear_url_http, parsear_url_ws,
};
use crate::sello::{firmar_wasm, verificar_wasm};
use crate::{compilar_fuente, inspeccionar_wasm};
use std::io::Cursor;

const SEMILLA_FUZZ_FIJA: u64 = 0x4C55_585F_4655_5A5A;
const ITERACIONES_POR_PARSER: usize = 400;

struct Xorshift64 {
    estado: u64,
}

impl Xorshift64 {
    fn nuevo(semilla: u64) -> Self {
        Self {
            estado: if semilla == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                semilla
            },
        }
    }

    fn siguiente_u64(&mut self) -> u64 {
        let mut x = self.estado;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.estado = x;
        x
    }

    fn rango(&mut self, max_excl: usize) -> usize {
        if max_excl == 0 {
            return 0;
        }
        (self.siguiente_u64() as usize) % max_excl
    }

    fn byte(&mut self) -> u8 {
        (self.siguiente_u64() & 0xFF) as u8
    }
}

fn mutar_bytes(rng: &mut Xorshift64, semillas: &[&[u8]], max_extra: usize) -> Vec<u8> {
    let modo = rng.rango(6);
    if modo == 0 {
        let len = rng.rango(max_extra.clamp(1, 512));
        return (0..len).map(|_| rng.byte()).collect();
    }
    let base = semillas[rng.rango(semillas.len())];
    let mut out = base.to_vec();
    match modo {
        1 => {
            if !out.is_empty() {
                let nuevo_tam = rng.rango(out.len());
                out.truncate(nuevo_tam);
            }
        }
        2 => {
            let flips = 1 + rng.rango(6);
            for _ in 0..flips {
                if !out.is_empty() {
                    let pos = rng.rango(out.len());
                    out[pos] ^= 1u8 << rng.rango(8);
                }
            }
        }
        3 => {
            if out.len() >= 4 {
                let pos = rng.rango(out.len() - 3);
                let extremos: [u32; 5] = [0, 1, 0xFFFF, 0x0100_0000, u32::MAX];
                let val = extremos[rng.rango(extremos.len())];
                let bytes = if rng.rango(2) == 0 {
                    val.to_le_bytes()
                } else {
                    val.to_be_bytes()
                };
                out[pos..pos + 4].copy_from_slice(&bytes);
            }
        }
        4 => {
            let extra = 1 + rng.rango(64);
            for _ in 0..extra {
                out.push(rng.byte());
            }
        }
        _ => {
            if !out.is_empty() {
                let pos = rng.rango(out.len());
                out[pos] = match rng.rango(4) {
                    0 => 0x00,
                    1 => 0x7F,
                    2 => 0x80,
                    _ => 0xFF,
                };
            }
        }
    }
    out
}

fn mutar_texto(rng: &mut Xorshift64, semillas: &[&str]) -> String {
    let raw_seeds: Vec<&[u8]> = semillas.iter().map(|s| s.as_bytes()).collect();
    let mut bytes = mutar_bytes(rng, &raw_seeds, 384);
    if rng.rango(5) == 0 {
        bytes.extend_from_slice(b"\x00\xff\xfe\"\\[]{}===\n\"\"\"");
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[test]
fn fuzz_determinista_wasm_y_sello() {
    let mut rng = Xorshift64::nuevo(SEMILLA_FUZZ_FIJA ^ 1);
    let id = IdentidadLux::generar().unwrap();
    let (wasm_ok, _) = compilar_fuente("pide consola\nmuestra \"seed\"").unwrap();
    let wasm_firmado = firmar_wasm(&wasm_ok, &id, "FuzzSeed").unwrap();
    let mut len_gigante = b"\0asm\x01\0\0\0\x00".to_vec();
    len_gigante.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);

    let semillas: [&[u8]; 5] = [
        &wasm_ok,
        &wasm_firmado,
        &len_gigante,
        b"\0asm\x01\0\0\0",
        b"\0asm\x99\0\0\0",
    ];
    assert!(verificar_wasm(&len_gigante, None).is_err());

    for _ in 0..ITERACIONES_POR_PARSER {
        let entrada = mutar_bytes(&mut rng, &semillas, 512);
        let _ = inspeccionar_wasm(&entrada);
        let _ = verificar_wasm(&entrada, None);
        let _ = verificar_wasm(&entrada, Some(id.clave_publica()));
    }
}

#[test]
fn fuzz_determinista_boveda_luxb() {
    let mut rng = Xorshift64::nuevo(SEMILLA_FUZZ_FIJA ^ 2);
    let id = IdentidadLux::generar().unwrap();
    let (wasm_ok, _) = compilar_fuente("pide consola\nmuestra 42").unwrap();
    let llave = [0x42u8; 32];
    let luxb_ok = sellar_boveda(
        &wasm_ok,
        &id,
        CredencialBoveda::Llave256(&llave),
        &OpcionesBoveda::default(),
    )
    .unwrap();

    let mut cab_gigante = b"LUX\xCF\x80\x01\x01\0\0\0\0\x00\x10\0\0\0\0\0\0\0\0".to_vec();
    cab_gigante.extend_from_slice(&[0xAA; 64]);
    cab_gigante.extend_from_slice(&0xFFFFu16.to_le_bytes());

    let mut ct_gigante = luxb_ok.clone();
    if ct_gigante.len() > 140 {
        let fin = ct_gigante.len() - 64;
        ct_gigante[120..124].copy_from_slice(&u32::MAX.to_le_bytes());
        let _ = fin;
    }

    let semillas: [&[u8]; 4] = [&luxb_ok, &cab_gigante, &ct_gigante, b"LUX\xCF\x80\x01"];
    assert!(inspeccionar_boveda(&cab_gigante, None).is_err());
    assert!(abrir_boveda(&cab_gigante, CredencialBoveda::Llave256(&llave), None).is_err());
    assert!(inspeccionar_boveda(&ct_gigante, None).is_err());

    for _ in 0..ITERACIONES_POR_PARSER {
        let entrada = mutar_bytes(&mut rng, &semillas, 512);
        let _ = inspeccionar_boveda(&entrada, None);
        let _ = inspeccionar_boveda(&entrada, Some(id.clave_publica()));
        let _ = abrir_boveda(&entrada, CredencialBoveda::Llave256(&llave), None);
    }
}

#[test]
fn fuzz_determinista_lxp() {
    let mut rng = Xorshift64::nuevo(SEMILLA_FUZZ_FIJA ^ 3);
    let pet_ok = PeticionLxp::invocar(
        7,
        "/boveda/v1/llave",
        "application/octet-stream",
        vec![1, 2, 3],
    )
    .serializar()
    .unwrap();
    let resp_ok = RespuestaLxp::ok(7, "text/plain", b"ok".to_vec())
        .serializar()
        .unwrap();

    let mut trama_wire_ok = (pet_ok.len() as u32).to_le_bytes().to_vec();
    trama_wire_ok.extend_from_slice(&pet_ok);

    let mut trama_max_trunc = (MAX_TRAMA_LXP as u32).to_le_bytes().to_vec();
    trama_max_trunc.extend_from_slice(b"abc");
    let mut trama_u32_max = u32::MAX.to_le_bytes().to_vec();
    trama_u32_max.extend_from_slice(b"abc");

    let semillas_msg: [&[u8]; 4] = [&pet_ok, &resp_ok, b"\x01\0\0\0", b"\x02\x01\0\0\0"];
    let semillas_wire: [&[u8]; 4] = [
        &trama_wire_ok,
        &trama_max_trunc,
        &trama_u32_max,
        b"\0\0\0\0",
    ];
    assert!(leer_trama_desde_reader(&mut Cursor::new(trama_max_trunc.as_slice())).is_err());
    assert!(leer_trama_desde_reader(&mut Cursor::new(trama_u32_max.as_slice())).is_err());

    for _ in 0..ITERACIONES_POR_PARSER {
        let m_msg = mutar_bytes(&mut rng, &semillas_msg, 512);
        let _ = PeticionLxp::deserializar(&m_msg);
        let _ = RespuestaLxp::deserializar(&m_msg);
        let _ = validar_trama_descifrada_lxp(false, m_msg.clone());
        let _ = validar_trama_descifrada_lxp(true, m_msg);

        let m_wire = mutar_bytes(&mut rng, &semillas_wire, 512);
        let mut cur = Cursor::new(m_wire.as_slice());
        let _ = leer_trama_desde_reader(&mut cur);
    }
}

#[test]
fn fuzz_determinista_mqtt() {
    let mut rng = Xorshift64::nuevo(SEMILLA_FUZZ_FIJA ^ 4);
    // MQTT 5.0 PUBLISH con propiedades de usuario 0x26
    let pub_v5_ok: &[u8] = &[
        0x32, 0x16, 0x00, 0x03, b'a', b'/', b'b', 0x00, 0x01, 0x09, 0x26, 0x00, 0x01, b'k', 0x00,
        0x01, b'v', b'o', b'k',
    ];
    // Remaining Length > MAX_PAQUETE_MQTT (268 MB) o truncado en ~4 MB sin reserva OOM
    let rl_gigante: &[u8] = &[0x30, 0xFF, 0xFF, 0xFF, 0x7F, 0x01, 0x02];
    let rl_casi_max_trunc: &[u8] = &[0x30, 0xFE, 0xFF, 0x7F, 0x00, 0x01, b't'];
    let semillas: [&[u8]; 4] = [
        pub_v5_ok,
        rl_gigante,
        rl_casi_max_trunc,
        &[0x20, 0x02, 0, 0],
    ];
    let json_seeds = [
        r#"{"version":"5.0","propiedades":{"a":"1","b":"2"}}"#,
        "{\"version\":5",
        "mqtts://broker.ejemplo.com:8883",
        "mqtt://[::1:88",
    ];

    assert!(parsear_paquete_mqtt_de(&mut Cursor::new(rl_gigante)).is_err());
    assert!(parsear_paquete_mqtt_de(&mut Cursor::new(rl_casi_max_trunc)).is_err());

    for i in 0..ITERACIONES_POR_PARSER {
        let pkt = mutar_bytes(&mut rng, &semillas, 512);
        let _ = decodificar_remaining_length(&pkt);
        let mut cur = Cursor::new(pkt.as_slice());
        let _ = parsear_paquete_mqtt_de(&mut cur);

        if let Some((&cab, cuerpo)) = pkt.split_first() {
            let _ = fuzz_decodificar_publish_y_props(cab, cuerpo, (i & 1) == 0);
        }

        let txt = mutar_texto(&mut rng, &json_seeds);
        let _ = parsear_opciones_mqtt_json(&txt);
        let _ = parsear_url_mqtt(&txt);
    }
}

#[test]
fn fuzz_determinista_http_websocket_y_toml() {
    let mut rng = Xorshift64::nuevo(SEMILLA_FUZZ_FIJA ^ 5);
    let req_ok = b"POST /api?x=1 HTTP/1.1\r\nHost: x\r\nContent-Length: 4\r\n\r\nhola";
    let resp_chunk_oom = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nff0000\r\ntruncado";
    let resp_cl_oom = b"HTTP/1.1 200 OK\r\nContent-Length: 16000000\r\n\r\ntruncado";
    let http_seeds: [&[u8]; 4] = [
        req_ok,
        resp_chunk_oom,
        resp_cl_oom,
        b"GET / HTTP/1.0\r\n\r\n",
    ];

    let ws_ok = b"\x81\x84\x12\x34\x56\x78\x7a\x5b\x3a\x19";
    let ws_len_max = b"\x81\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\x00\x00\x00\x00";
    let ws_15mb_trunc = b"\x81\x7F\x00\x00\x00\x00\x00\xF0\x00\x00abc";
    let ws_seeds: [&[u8]; 3] = [ws_ok, ws_len_max, ws_15mb_trunc];

    let toml_seeds = [
        "[proyecto]\nnombre=\"a\"\nversion=\"1.0.0\"\n[limites]\nmax_memoria_mb=32\n[[servicio]]\nnombre=\"s\"\nentrada=\"s.wasm\"\n",
        "CLAVE=\"valor\"\nOTRA='x'\n# comentario\nMAL_LINEA",
        "http://ejemplo.com:8080/ruta?q=1",
        "wss://[::ffff:127.0.0.1]:9000/ws",
    ];
    assert!(leer_respuesta_http_de(&mut Cursor::new(resp_chunk_oom.as_slice()), "GET").is_err());
    assert!(leer_respuesta_http_de(&mut Cursor::new(resp_cl_oom.as_slice()), "GET").is_err());
    assert!(leer_frame(&mut Cursor::new(ws_len_max.as_slice())).is_err());
    assert!(leer_frame(&mut Cursor::new(ws_15mb_trunc.as_slice())).is_err());

    for _ in 0..ITERACIONES_POR_PARSER {
        let h = mutar_bytes(&mut rng, &http_seeds, 512);
        let mut c1 = Cursor::new(h.as_slice());
        let _ = leer_peticion_http_de(&mut c1);
        let mut c2 = Cursor::new(h.as_slice());
        let _ = leer_respuesta_http_de(&mut c2, "GET");
        let mut c3 = Cursor::new(h.as_slice());
        let _ = leer_cabeceras_http(&mut c3);

        let w = mutar_bytes(&mut rng, &ws_seeds, 512);
        let mut cw = Cursor::new(w.as_slice());
        let _ = leer_frame(&mut cw);

        let txt = mutar_texto(&mut rng, &toml_seeds);
        let _ = parsear_url_http(&txt);
        let _ = parsear_url_ws(&txt);
        let _ = parsear_manifiesto(&txt);
        let _ = parsear_dotenv(&txt);
    }
}

#[test]
fn fuzz_determinista_espectro() {
    use crate::espectro::comp::{comprimir_lzss, descomprimir_lzss, MAX_SALIDA_LZSS};
    use crate::espectro::fountain::{DecodificadorLT, Gota, GOTA_BYTES};
    use crate::espectro::pulso::PulsoTelemetria;
    use crate::espectro::stream::RemuestreadorLanczos;
    use crate::espectro::wav::parsear_wav_bytes;

    let mut rng = Xorshift64::nuevo(SEMILLA_FUZZ_FIJA ^ 0xE59E_C7A0_5201);

    // 1. Bombas de descompresión LZSS (cabecera > MAX_SALIDA_LZSS y relación imposible > 9x)
    let mut bomba_max = Vec::from(((MAX_SALIDA_LZSS as u32) + 1).to_le_bytes());
    bomba_max.extend_from_slice(&[0x00, 0x41]);
    assert!(descomprimir_lzss(&bomba_max).is_none());

    let mut bomba_ratio = Vec::from((1_000_000u32).to_le_bytes());
    bomba_ratio.extend_from_slice(&[0xFF, 0x00, 0x0F]);
    assert!(descomprimir_lzss(&bomba_ratio).is_none());

    let lzss_ok = comprimir_lzss(b"hola mundo hola mundo hola mundo lux espectro v5.2.1");
    let lzss_seeds: [&[u8]; 3] = [&lzss_ok, &bomba_max, &bomba_ratio];

    // 2. WAV malformados: sample_rate=0, canales=0, chunk_size=u32::MAX
    let mut wav_sr0 = vec![0u8; 48];
    wav_sr0[0..4].copy_from_slice(b"RIFF");
    wav_sr0[8..12].copy_from_slice(b"WAVE");
    wav_sr0[12..16].copy_from_slice(b"fmt ");
    wav_sr0[16..20].copy_from_slice(&16u32.to_le_bytes());
    wav_sr0[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    wav_sr0[22..24].copy_from_slice(&1u16.to_le_bytes()); // 1 canal
    wav_sr0[24..28].copy_from_slice(&0u32.to_le_bytes()); // sample_rate = 0
    wav_sr0[34..36].copy_from_slice(&16u16.to_le_bytes());
    wav_sr0[36..40].copy_from_slice(b"data");
    wav_sr0[40..44].copy_from_slice(&4u32.to_le_bytes());
    assert!(parsear_wav_bytes(&wav_sr0).is_err());

    let mut wav_chunk_max = wav_sr0.clone();
    wav_chunk_max[24..28].copy_from_slice(&48_000u32.to_le_bytes());
    wav_chunk_max[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(parsear_wav_bytes(&wav_chunk_max).is_err());

    let mut wav_can0 = wav_sr0.clone();
    wav_can0[24..28].copy_from_slice(&48_000u32.to_le_bytes());
    wav_can0[22..24].copy_from_slice(&0u16.to_le_bytes());
    assert!(parsear_wav_bytes(&wav_can0).is_err());

    let wav_seeds: [&[u8]; 3] = [&wav_sr0, &wav_chunk_max, &wav_can0];

    // 3. Remuestreador con sr_in=0 no debe entrar en bucle infinito
    let mut rem = RemuestreadorLanczos::nuevo(0);
    let mut out_pcm = Vec::new();
    rem.alimentar(&[0.1, -0.2, 0.3, 0.0], &mut out_pcm);
    assert_eq!(out_pcm.len(), 4);

    // 4. Mutación determinista sobre LZSS, WAV, Gota/RLNC y Pulso
    let pulso_ok = PulsoTelemetria {
        latitud: 14.53,
        longitud: -91.57,
        bpm: 72,
        temp_decimas_c: 365,
        bateria_pct: 90,
        sos: false,
    }
    .codificar();

    let mut dec = DecodificadorLT::nuevo();
    for _ in 0..ITERACIONES_POR_PARSER {
        let lz = mutar_bytes(&mut rng, &lzss_seeds, 512);
        let _ = descomprimir_lzss(&lz);

        let wv = mutar_bytes(&mut rng, &wav_seeds, 512);
        let _ = parsear_wav_bytes(&wv);

        let pu = mutar_bytes(&mut rng, &[&pulso_ok], 32);
        let _ = PulsoTelemetria::decodificar(&pu);

        let raw = mutar_bytes(&mut rng, &[&[0u8; GOTA_BYTES]], GOTA_BYTES);
        if raw.len() == GOTA_BYTES {
            let mut arr = [0u8; GOTA_BYTES];
            arr.copy_from_slice(&raw);
            if let Some(g) = Gota::desde_bytes(&arr) {
                let _ = dec.insertar_gota(g);
                let _ = dec.extraer_payload();
            }
        }
    }
}
