#![allow(dead_code, clippy::needless_range_loop)]
mod cli;
mod cli_nfc;
pub use cli::ejecutar_cli_espectro;

pub mod comp;
pub mod crc;
pub mod fec;
pub mod fft;
pub mod fountain;
pub mod modem;
pub mod nfc;
pub mod pulso;
pub mod stream;
pub mod wav;

use comp::{comprimir_lzss, descomprimir_lzss};
use fountain::{CodificadorLT, DecodificadorLT, TipoCarga};
use modem::{demodular_gotas_con_stats, modular_gota, PerfilBanda};

#[derive(Debug, Clone)]
pub struct ResumenEmision {
    pub pcm: Vec<f32>,
    pub bytes_originales: usize,
    pub bytes_transmitidos: usize,
    pub comprimido: bool,
    pub total_bloques: usize,
    pub num_gotas: usize,
}

#[derive(Debug, Clone)]
pub struct DiagnosticoEscucha {
    pub perfil: PerfilBanda,
    pub nivel_pico: f32,
    pub chirps_detectados: usize,
    pub preambulos_ok: usize,
    pub preambulos_crc_fallido: usize,
    pub bloques_resueltos: usize,
    pub total_bloques: Option<usize>,
    pub resultado: Option<(TipoCarga, Vec<u8>, usize)>,
}

pub fn emitir_detallado(
    payload: &[u8],
    tipo: TipoCarga,
    perfil: PerfilBanda,
    semilla_inicial: u16,
    factor_redundancia: f32,
) -> ResumenEmision {
    let comp = comprimir_lzss(payload);
    let (a_enviar, comprimido) = if comp.len() < payload.len() {
        (comp, true)
    } else {
        (payload.to_vec(), false)
    };

    let cod = CodificadorLT::nuevo(&a_enviar, tipo, comprimido);
    let total_bloques = cod.total_bloques();
    let num_gotas = ((total_bloques as f32) * factor_redundancia)
        .ceil()
        .max(2.0) as usize;

    let mut pcm = Vec::new();
    // Silencio breve inicial para que el filtro y la deteccion de chirp no recorten el borde.
    pcm.resize((modem::SAMPLE_RATE as usize) / 10, 0.0);
    for offset in 0..num_gotas {
        let semilla = semilla_inicial.wrapping_add(offset as u16);
        let gota = cod.generar_gota(semilla);
        pcm.extend_from_slice(&modular_gota(&gota, perfil));
    }
    pcm.resize(pcm.len() + (modem::SAMPLE_RATE as usize) / 10, 0.0);

    ResumenEmision {
        pcm,
        bytes_originales: payload.len(),
        bytes_transmitidos: a_enviar.len(),
        comprimido,
        total_bloques,
        num_gotas,
    }
}

pub fn emitir_a_pcm(
    payload: &[u8],
    tipo: TipoCarga,
    perfil: PerfilBanda,
    semilla_inicial: u16,
    factor_redundancia: f32,
) -> Vec<f32> {
    emitir_detallado(payload, tipo, perfil, semilla_inicial, factor_redundancia).pcm
}

pub fn decodificar_con_diagnostico(pcm: &[f32], perfil: PerfilBanda) -> DiagnosticoEscucha {
    let demod = demodular_gotas_con_stats(pcm, perfil);
    let mut dec = DecodificadorLT::nuevo();
    for g in demod.gotas {
        if dec.insertar_gota(g) {
            break;
        }
    }

    let resultado = dec.extraer_payload().and_then(|(tipo, comprimido, crudo)| {
        let final_datos = if comprimido {
            descomprimir_lzss(&crudo)?
        } else {
            crudo
        };
        Some((tipo, final_datos, dec.gotas_aceptadas))
    });

    DiagnosticoEscucha {
        perfil,
        nivel_pico: demod.nivel_pico,
        chirps_detectados: demod.chirps_detectados,
        preambulos_ok: demod.preambulos_ok,
        preambulos_crc_fallido: demod.preambulos_crc_fallido,
        bloques_resueltos: dec.rango(),
        total_bloques: dec.total_bloques(),
        resultado,
    }
}

pub fn decodificar_desde_pcm(
    pcm: &[f32],
    perfil: PerfilBanda,
) -> Option<(TipoCarga, Vec<u8>, usize)> {
    decodificar_con_diagnostico(pcm, perfil).resultado
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::espectro::pulso::PulsoTelemetria;

    fn canal_hostil_larga_distancia(
        limpio: &[f32],
        atenuacion: f32,
        ruido_blanco: f32,
        ruido_voz_grave: f32,
        eco_ms: usize,
        eco_ganancia: f32,
        cortes: &[(f32, f32)],
    ) -> Vec<f32> {
        let pad = (modem::SAMPLE_RATE as usize) / 5;
        let mut canal = vec![0.0_f32; pad];
        for &s in limpio {
            canal.push(s * atenuacion);
        }
        canal.resize(canal.len() + pad, 0.0);

        let retardo = (modem::SAMPLE_RATE as usize * eco_ms) / 1000;
        let copia = canal.clone();
        for i in retardo..canal.len() {
            canal[i] += copia[i - retardo] * eco_ganancia;
        }

        let total = canal.len();
        for &(a, b) in cortes {
            let ini = ((total as f32) * a) as usize;
            let fin = (((total as f32) * b) as usize).min(total);
            for x in &mut canal[ini..fin] {
                *x = 0.0;
            }
        }

        let mut st: u64 = 0xD1B5_4A32_D192_ED03;
        for (i, s) in canal.iter_mut().enumerate() {
            st = st.wrapping_mul(6364136223846793005).wrapping_add(1);
            let u = (((st >> 33) as f32) / (u32::MAX as f32)) * 2.0 - 1.0;
            let voz = (2.0 * std::f32::consts::PI * 350.0 * (i as f32)
                / (modem::SAMPLE_RATE as f32))
                .sin()
                * ruido_voz_grave;
            *s = (*s + u * ruido_blanco + voz).clamp(-1.0, 1.0);
        }
        canal
    }

    #[test]
    fn prueba_compresion_lzss_y_wasm_ultrasonico_rapido() {
        let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
        let bloque = b"\0lux.permisos:consola;lux.firma:CARC3LT;Hola desde el aire en Lux;";
        for i in 0..8u8 {
            wasm.extend_from_slice(bloque);
            wasm.push(i);
        }

        let em = emitir_detallado(
            &wasm,
            TipoCarga::CapsulaWasm,
            PerfilBanda::UltraDbpsk,
            0,
            1.8,
        );
        assert!(em.comprimido);
        assert!(em.bytes_transmitidos < em.bytes_originales / 2);

        // Atenuado 15x (-23 dB), con ruido blanco, voz fuerte (0.35), eco de 4 ms y un corte del 25%.
        let hostil =
            canal_hostil_larga_distancia(&em.pcm, 0.065, 0.045, 0.35, 4, 0.30, &[(0.20, 0.45)]);

        let diag = decodificar_con_diagnostico(&hostil, PerfilBanda::UltraDbpsk);
        let (tipo, datos, gotas) = diag
            .resultado
            .expect("debe reconstruir WASM en ultra-turbo con ruido, voz y cortes");
        assert_eq!(tipo, TipoCarga::CapsulaWasm);
        assert_eq!(datos, wasm);
        println!(
            "UltraTurbo OK: {}B -> {}B (LZSS) | {:.2}s | {} gotas usadas",
            em.bytes_originales,
            em.bytes_transmitidos,
            (em.pcm.len() as f32) / (modem::SAMPLE_RATE as f32),
            gotas
        );
    }

    #[test]
    fn prueba_ultra_largo_alcance_extremo() {
        let pulso = PulsoTelemetria {
            latitud: 14.5333,
            longitud: -91.5667,
            bpm: 78,
            temp_decimas_c: 366,
            bateria_pct: 95,
            sos: true,
        };
        let em = emitir_detallado(
            &pulso.codificar(),
            TipoCarga::PulsoTelemetria,
            PerfilBanda::UltraLargo,
            0,
            3.0,
        );
        // Atenuado 50x (-34 dB) simulando varios metros de distancia + ruido fuerte + eco de 8 ms.
        let lejano =
            canal_hostil_larga_distancia(&em.pcm, 0.020, 0.030, 0.40, 8, 0.35, &[(0.0, 0.25)]);

        let (tipo, datos, _) = decodificar_desde_pcm(&lejano, PerfilBanda::UltraLargo)
            .expect("debe reconstruir pulso a -34 dB en ultra-largo");
        assert_eq!(tipo, TipoCarga::PulsoTelemetria);
        let dec = PulsoTelemetria::decodificar(&datos).unwrap();
        assert_eq!(dec.bpm, 78);
        assert!(dec.sos);
    }

    #[test]
    fn prueba_audible_turbo_con_deriva_de_reloj() {
        let payload = b"\0asm\x01\x00\x00\x00Prueba rapida OFDM-DBPSK con deriva de reloj de 150 ppm en Lux Espectro v2!".repeat(5);
        let em = emitir_detallado(
            &payload,
            TipoCarga::CapsulaWasm,
            PerfilBanda::AudibleMfsk,
            0,
            1.6,
        );

        // Simula deriva de reloj de +150 ppm entre emisor y receptor + ruido + eco.
        let factor = 1.00015_f64;
        let nueva_len = ((em.pcm.len() as f64) / factor) as usize;
        let mut derivado = Vec::with_capacity(nueva_len);
        for i in 0..nueva_len {
            let pos = (i as f64) * factor;
            let idx = (pos as usize).min(em.pcm.len() - 2);
            let frac = (pos - (idx as f64)) as f32;
            derivado.push(em.pcm[idx] * (1.0 - frac) + em.pcm[idx + 1] * frac);
        }
        let hostil = canal_hostil_larga_distancia(&derivado, 0.08, 0.04, 0.15, 4, 0.25, &[]);

        let (tipo, datos, _) = decodificar_desde_pcm(&hostil, PerfilBanda::AudibleMfsk)
            .expect("debe tolerar deriva de 150 ppm gracias a pilotos CPE");
        assert_eq!(tipo, TipoCarga::CapsulaWasm);
        assert_eq!(datos, payload);
        println!(
            "AudibleTurbo OK: {}B -> {}B (LZSS) | {:.2}s",
            em.bytes_originales,
            em.bytes_transmitidos,
            (em.pcm.len() as f32) / (modem::SAMPLE_RATE as f32)
        );
    }

    #[test]
    fn prueba_piezo_mfsk_eco_largo_y_ruido_extremo() {
        let payload =
            b"\0asm\x01\x00\x00\x00Lux Espectro Piezo Ping-Pong 16-FSK multiplataforma!".repeat(4);
        let em = emitir_detallado(
            &payload,
            TipoCarga::CapsulaWasm,
            PerfilBanda::PiezoMfsk,
            0,
            1.6,
        );
        // Atenuacion -28 dB + eco fuerte de 15 ms (40%) + voz grave + ruido blanco + corte 20%.
        let hostil =
            canal_hostil_larga_distancia(&em.pcm, 0.040, 0.035, 0.35, 15, 0.40, &[(0.30, 0.50)]);
        let (tipo, datos, _) = decodificar_desde_pcm(&hostil, PerfilBanda::PiezoMfsk)
            .expect("Piezo Ping-Pong 16-FSK debe sobrevivir eco de 15ms y ruido extremo");
        assert_eq!(tipo, TipoCarga::CapsulaWasm);
        assert_eq!(datos, payload);
        println!(
            "PiezoLargo M-FSK OK: {}B -> {}B (LZSS) | {:.2}s",
            em.bytes_originales,
            em.bytes_transmitidos,
            (em.pcm.len() as f32) / (modem::SAMPLE_RATE as f32)
        );
    }

    #[test]
    fn prueba_ultra_dqpsk_rapido() {
        let mut wasm = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
        let bloque = b"\0lux.permisos:consola;lux.firma:CARC3LT;Hola rapido en DQPSK;";
        for i in 0..8u8 {
            wasm.extend_from_slice(bloque);
            wasm.push(i);
        }
        let em = emitir_detallado(
            &wasm,
            TipoCarga::CapsulaWasm,
            PerfilBanda::UltraDqpsk,
            0,
            1.8,
        );
        let hostil =
            canal_hostil_larga_distancia(&em.pcm, 0.08, 0.030, 0.35, 3, 0.25, &[(0.3, 0.5)]);
        let (tipo, datos, gotas) = decodificar_desde_pcm(&hostil, PerfilBanda::UltraDqpsk)
            .expect("UltraDqpsk debe reconstruir WASM el doble de rapido");
        assert_eq!(tipo, TipoCarga::CapsulaWasm);
        assert_eq!(datos, wasm);
        println!(
            "UltraDqpsk OK: {}B -> {}B (LZSS) | {:.2}s | {} gotas",
            em.bytes_originales,
            em.bytes_transmitidos,
            (em.pcm.len() as f32) / (modem::SAMPLE_RATE as f32),
            gotas
        );
    }

    #[test]
    fn prueba_fountain_rango_alto() {
        let datos: Vec<u8> = (0..384u32).map(|i| ((i * 37 + 13) & 0xFF) as u8).collect();
        let cod = CodificadorLT::nuevo(&datos, TipoCarga::CapsulaWasm, true);
        let k = cod.total_bloques();
        assert_eq!(k, 12);
        let mut exitos = 0usize;
        // 20 patrones de perdida severa: solo llegan 13 de 22 gotas (41% perdida).
        for desfase in 0..20usize {
            let mut dec = DecodificadorLT::nuevo();
            for j in 0..13usize {
                let sem = ((desfase * 5 + j * 3) % 22) as u16;
                if dec.insertar_gota(cod.generar_gota(sem)) {
                    break;
                }
            }
            if let Some((_, _, rec)) = dec.extraer_payload() {
                assert_eq!(rec, datos);
                exitos += 1;
            }
        }
        assert!(
            exitos >= 18,
            "solo {} de 20 reconstrucciones con 13 gotas",
            exitos
        );
    }

    #[test]
    fn prueba_streaming_corte_temprano() {
        let payload =
            b"\0asm\x01\x00\x00\x00Lux Espectro streaming corte temprano en vivo!".repeat(10);
        let em = emitir_detallado(
            &payload,
            TipoCarga::CapsulaWasm,
            PerfilBanda::UltraDqpsk,
            0,
            2.2,
        );
        let dur_total = (em.pcm.len() as f32) / (modem::SAMPLE_RATE as f32);
        let mut rx = crate::espectro::stream::ReceptorStreaming::nuevo(modem::SAMPLE_RATE, None);

        // Alimenta en bloques de 200 ms simulando microfono en vivo.
        let chunk = (modem::SAMPLE_RATE as usize) / 5;
        let mut corto_antes = false;
        for pedazo in em.pcm.chunks(chunk) {
            if rx.alimentar(pedazo, |_| {}) {
                corto_antes = true;
                break;
            }
        }
        let res = rx
            .finalizar(|_| {})
            .expect("streaming debe reconstruir el payload");
        assert!(
            corto_antes,
            "debio cortar antes de terminar el audio completo"
        );
        assert_eq!(res.perfil, PerfilBanda::UltraDqpsk);
        assert_eq!(res.datos, payload);
        assert!(
            res.segundos_audio < dur_total * 0.75,
            "corte en {:.2}s de {:.2}s",
            res.segundos_audio,
            dur_total
        );
        println!(
            "Streaming corte temprano OK: completo en {:.2}s de {:.2}s totales ({} gotas)",
            res.segundos_audio, dur_total, res.gotas_usadas
        );
    }
}
