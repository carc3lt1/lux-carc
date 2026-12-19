use std::f32::consts::{FRAC_1_SQRT_2, PI};

use crate::espectro::fec::{
    bits_codificados_para_bytes, codificar_convolucional, decodificar_viterbi, desintercalar_llrs,
    intercalar_bits, paso_entrelazado,
};
use crate::espectro::fft::{fft, ifft, Complex};
use crate::espectro::fountain::{Gota, GOTA_BYTES};

pub const SAMPLE_RATE: u32 = 48_000;
const WOLA_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PerfilBanda {
    UltraDqpsk,
    UltraDbpsk,
    UltraLargo,
    AudibleMfsk,
    PiezoMfsk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModulacionOfdm {
    Dbpsk,
    Dqpsk,
}

#[derive(Debug, Clone, Copy)]
struct ChirpCfg {
    chirp_len: usize,
    chirp_f0: f32,
    chirp_f1: f32,
    umbral_ncc: f32,
    amp_chirp: f32,
}

#[derive(Debug, Clone)]
struct ParametrosOfdm {
    mod_ofdm: ModulacionOfdm,
    fft_len: usize,
    cp_len: usize,
    chirp: ChirpCfg,
    gap_len: usize,
    guard_len: usize,
    bpf_hp: f64,
    bpf_lp: f64,
    bins: Vec<usize>,
    pilotos_idx: Vec<usize>,
    rms_objetivo: f32,
    pico_clip: f32,
}

#[derive(Debug, Clone)]
struct ParametrosMfsk {
    fft_len: usize,
    guard_len: usize,
    chirp: ChirpCfg,
    gap_len: usize,
    guard_trama: usize,
    bpf_hp: f64,
    bpf_lp: f64,
    base_bin: usize,
    subbandas: usize,
    bits_por_sub: usize,
    amp_tono: f32,
}

#[derive(Debug, Clone)]
enum ModoPerfil {
    Ofdm(ParametrosOfdm),
    Mfsk(ParametrosMfsk),
}

impl PerfilBanda {
    pub fn nombre(self) -> &'static str {
        match self {
            Self::UltraDqpsk => "ultra-turbo",
            Self::UltraDbpsk => "ultra",
            Self::UltraLargo => "ultra-largo",
            Self::AudibleMfsk => "audible",
            Self::PiezoMfsk => "piezo",
        }
    }

    pub fn desde_str(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "ultra-turbo" | "ultraturbo" | "dqpsk" => Some(Self::UltraDqpsk),
            "ultra" | "ultrasonico" | "dbpsk" => Some(Self::UltraDbpsk),
            "ultra-largo" | "ultralargo" => Some(Self::UltraLargo),
            "audible" | "audible-turbo" | "16fsk" => Some(Self::AudibleMfsk),
            "piezo" | "piezo-largo" | "4fsk" => Some(Self::PiezoMfsk),
            _ => None,
        }
    }

    fn modo(self) -> ModoPerfil {
        match self {
            // 15.47 - 16.73 kHz | OFDM pi/4-DQPSK (44 bits/sim, 6 pilotos, down-chirp) | ~0.54s/gota
            Self::UltraDqpsk => ModoPerfil::Ofdm(ParametrosOfdm {
                mod_ofdm: ModulacionOfdm::Dqpsk,
                fft_len: 1024,
                cp_len: 256,
                chirp: ChirpCfg {
                    chirp_len: 2400,
                    chirp_f0: 16_800.0,
                    chirp_f1: 15_400.0,
                    umbral_ncc: 0.13,
                    amp_chirp: 0.72,
                },
                gap_len: 960,
                guard_len: 960,
                bpf_hp: 15_000.0,
                bpf_lp: 17_200.0,
                bins: (330..358).collect(),
                pilotos_idx: vec![0, 5, 11, 16, 22, 27],
                rms_objetivo: 0.28,
                pico_clip: 0.90,
            }),
            // 15.47 - 16.73 kHz | OFDM-DBPSK (24 bits/sim) | ~0.94s/gota
            Self::UltraDbpsk => ModoPerfil::Ofdm(ParametrosOfdm {
                mod_ofdm: ModulacionOfdm::Dbpsk,
                fft_len: 1024,
                cp_len: 256,
                chirp: ChirpCfg {
                    chirp_len: 2400,
                    chirp_f0: 15_400.0,
                    chirp_f1: 16_800.0,
                    umbral_ncc: 0.14,
                    amp_chirp: 0.72,
                },
                gap_len: 960,
                guard_len: 960,
                bpf_hp: 15_000.0,
                bpf_lp: 17_200.0,
                bins: (330..358).collect(),
                pilotos_idx: vec![0, 9, 18, 27],
                rms_objetivo: 0.36,
                pico_clip: 0.85,
            }),
            // 15.47 - 16.80 kHz | OFDM-DBPSK N=2048 (16 bits/sim) | alcance sigiloso maximo
            Self::UltraLargo => ModoPerfil::Ofdm(ParametrosOfdm {
                mod_ofdm: ModulacionOfdm::Dbpsk,
                fft_len: 2048,
                cp_len: 512,
                chirp: ChirpCfg {
                    chirp_len: 4800,
                    chirp_f0: 15_400.0,
                    chirp_f1: 16_850.0,
                    umbral_ncc: 0.09,
                    amp_chirp: 0.78,
                },
                gap_len: 1440,
                guard_len: 1440,
                bpf_hp: 15_000.0,
                bpf_lp: 17_200.0,
                bins: (0..20).map(|i| 660 + i * 3).collect(),
                pilotos_idx: vec![0, 6, 13, 19],
                rms_objetivo: 0.38,
                pico_clip: 0.88,
            }),
            // 3.75 - 5.95 kHz (<1 octava, sobre voz y bajo corte 6kHz) | Ping-Pong 3x8-FSK (9 bits/sim, up-chirp)
            Self::AudibleMfsk => ModoPerfil::Mfsk(ParametrosMfsk {
                fft_len: 1024,
                guard_len: 256,
                chirp: ChirpCfg {
                    chirp_len: 3600,
                    chirp_f0: 3_700.0,
                    chirp_f1: 6_000.0,
                    umbral_ncc: 0.045,
                    amp_chirp: 0.70,
                },
                gap_len: 1200,
                guard_trama: 1200,
                bpf_hp: 3_350.0,
                bpf_lp: 6_350.0,
                base_bin: 80,
                subbandas: 3,
                bits_por_sub: 3,
                amp_tono: 0.28,
            }),
            // 3.56 - 5.02 kHz (<1 octava, ventana dulce) | Ping-Pong 2x8-FSK N=1024 (6 bits/sim, down-chirp)
            Self::PiezoMfsk => ModoPerfil::Mfsk(ParametrosMfsk {
                fft_len: 1024,
                guard_len: 256,
                chirp: ChirpCfg {
                    chirp_len: 4800,
                    chirp_f0: 5_100.0,
                    chirp_f1: 3_500.0,
                    umbral_ncc: 0.040,
                    amp_chirp: 0.78,
                },
                gap_len: 1440,
                guard_trama: 1440,
                bpf_hp: 3_150.0,
                bpf_lp: 5_450.0,
                base_bin: 76,
                subbandas: 2,
                bits_por_sub: 3,
                amp_tono: 0.42,
            }),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResultadoDemodulacion {
    pub gotas: Vec<Gota>,
    pub chirps_detectados: usize,
    pub preambulos_ok: usize,
    pub preambulos_crc_fallido: usize,
    pub nivel_pico: f32,
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn lpf(fc: f64, fs: f64) -> Self {
        let w0 = 2.0 * std::f64::consts::PI * fc / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn hpf(fc: f64, fs: f64) -> Self {
        let w0 = 2.0 * std::f64::consts::PI * fc / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn procesar(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Filtro pasabanda Butterworth de 4to orden (2 HPF + 2 LPF en cascada).
fn filtrar_pasabanda(pcm: &[f32], f_hp: f64, f_lp: f64) -> Vec<f32> {
    let fs = SAMPLE_RATE as f64;
    let mut hp1 = Biquad::hpf(f_hp, fs);
    let mut hp2 = Biquad::hpf(f_hp, fs);
    let mut lp1 = Biquad::lpf(f_lp, fs);
    let mut lp2 = Biquad::lpf(f_lp, fs);

    let mut out = Vec::with_capacity(pcm.len());
    for &x in pcm {
        let y = lp2.procesar(lp1.procesar(hp2.procesar(hp1.procesar(x as f64))));
        out.push(y as f32);
    }
    out
}

fn construir_chirp_analitico(c: ChirpCfg) -> Vec<Complex> {
    let n = c.chirp_len;
    let fs = SAMPLE_RATE as f64;
    let dur = (n as f64) / fs;
    let f0 = c.chirp_f0 as f64;
    let k = ((c.chirp_f1 as f64) - f0) / dur;
    let rampa = n / 10;

    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = (i as f64) / fs;
        let phi = 2.0 * std::f64::consts::PI * (f0 * t + 0.5 * k * t * t);
        let mut env = 1.0_f64;
        if i < rampa {
            env = 0.5 * (1.0 - (std::f64::consts::PI * (i as f64) / (rampa as f64)).cos());
        } else if i >= n - rampa {
            let m = n - 1 - i;
            env = 0.5 * (1.0 - (std::f64::consts::PI * (m as f64) / (rampa as f64)).cos());
        }
        out.push(Complex::new(
            (env * phi.cos()) as f32,
            (env * phi.sin()) as f32,
        ));
    }
    out
}

/// Limitador suave anti-impulsos para que golpes de ruido no cieguen la deteccion de chirps.
fn suprimir_impulsos_para_chirp(pcm: &[f32]) -> Vec<f32> {
    let n = pcm.len();
    let paso = (n / 4096).max(1);
    let mut muestra: Vec<f32> = pcm.iter().step_by(paso).map(|&x| x.abs()).collect();
    muestra.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p85 = muestra[(muestra.len() * 85 / 100).min(muestra.len().saturating_sub(1))];
    let lim = (p85 * 3.5).max(1e-4);
    let inv = 1.0 / lim;
    pcm.iter().map(|&x| (x * inv).tanh()).collect()
}

/// Detector de chirps por correlacion cruzada normalizada analitica (FFT Overlap-Save).
fn detectar_chirps(pcm_filtrado: &[f32], c: ChirpCfg) -> Vec<(usize, f32)> {
    let n_sig = pcm_filtrado.len();
    let l = c.chirp_len;
    if n_sig <= l {
        return Vec::new();
    }

    let sig = suprimir_impulsos_para_chirp(pcm_filtrado);
    let chirp = construir_chirp_analitico(c);
    let e_h: f64 = chirp.iter().map(|z| z.norm_sq() as f64).sum();

    let fft_n = 16384usize;
    let step = fft_n - l;

    let mut h_fft = vec![Complex::new(0.0, 0.0); fft_n];
    h_fft[..l].copy_from_slice(&chirp[..l]);
    fft(&mut h_fft);
    for z in &mut h_fft {
        *z = z.conj();
    }

    let mut pref_e = Vec::with_capacity(n_sig + 1);
    pref_e.push(0.0_f64);
    let mut acum = 0.0_f64;
    for &x in &sig {
        acum += (x as f64) * (x as f64);
        pref_e.push(acum);
    }

    let max_pos = n_sig - l;
    let mut ncc = vec![0.0_f32; max_pos];
    let mut buf = vec![Complex::new(0.0, 0.0); fft_n];

    let mut offset = 0usize;
    while offset < max_pos {
        let bloque_len = fft_n.min(n_sig - offset);
        for i in 0..bloque_len {
            buf[i] = Complex::new(sig[offset + i], 0.0);
        }
        for i in bloque_len..fft_n {
            buf[i] = Complex::new(0.0, 0.0);
        }
        fft(&mut buf);
        for i in 0..fft_n {
            buf[i] = buf[i] * h_fft[i];
        }
        ifft(&mut buf);

        let validos = step.min(max_pos - offset);
        for i in 0..validos {
            let pos = offset + i;
            let e_x = pref_e[pos + l] - pref_e[pos];
            if e_x > 1e-9 {
                let score = (2.0 * (buf[i].norm_sq() as f64)) / (e_x * e_h + 1e-12);
                ncc[pos] = score as f32;
            }
        }
        offset += step;
    }

    let radio = l / 2;
    let mut candidatos = Vec::new();
    let mut i = 0usize;
    while i < max_pos {
        if ncc[i] >= c.umbral_ncc {
            let fin = (i + radio).min(max_pos);
            let mut mejor_pos = i;
            let mut mejor_val = ncc[i];
            let mut j = i + 1;
            while j < fin {
                if ncc[j] > mejor_val {
                    mejor_val = ncc[j];
                    mejor_pos = j;
                }
                j += 1;
            }
            let ini_chk = mejor_pos.saturating_sub(radio);
            let mut es_max = true;
            for k in ini_chk..mejor_pos {
                if ncc[k] > mejor_val {
                    es_max = false;
                    break;
                }
            }
            if es_max {
                candidatos.push((mejor_pos, mejor_val));
                i = mejor_pos + radio;
                continue;
            }
        }
        i += 1;
    }

    if candidatos.len() > 80 {
        candidatos.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        candidatos.truncate(80);
        candidatos.sort_by_key(|c| c.0);
    }
    candidatos
}

// ================== MOTOR 1: OFDM DBPSK / pi/4-DQPSK (ULTRA) ==================

fn sintetizar_simbolo_ofdm(espectro_activo: &[Complex], p: &ParametrosOfdm) -> Vec<f32> {
    let n = p.fft_len;
    let mut spec = vec![Complex::new(0.0, 0.0); n];
    for (&bin, &val) in p.bins.iter().zip(espectro_activo.iter()) {
        spec[bin] = val;
        spec[n - bin] = val.conj();
    }
    ifft(&mut spec);

    let total = p.cp_len + n + WOLA_LEN;
    let mut out = Vec::with_capacity(total);
    for i in (n - p.cp_len)..n {
        out.push(spec[i].re);
    }
    for i in 0..n {
        out.push(spec[i].re);
    }
    for i in 0..WOLA_LEN {
        out.push(spec[i].re);
    }

    for i in 0..WOLA_LEN {
        let w = 0.5 * (1.0 - (PI * (i as f32) / (WOLA_LEN as f32)).cos());
        out[i] *= w;
        out[p.cp_len + n + i] *= 1.0 - w;
    }
    out
}

fn modular_ofdm(gota: &Gota, p: &ParametrosOfdm) -> Vec<f32> {
    let bytes = gota.a_bytes();
    let num_sub = p.bins.len();
    let num_datos = num_sub - p.pilotos_idx.len();
    let bits_por_sub = match p.mod_ofdm {
        ModulacionOfdm::Dbpsk => 1,
        ModulacionOfdm::Dqpsk => 2,
    };
    let bits_por_sim = num_datos * bits_por_sub;

    let codificados = codificar_convolucional(&bytes);
    let num_sim_datos = codificados.len().div_ceil(bits_por_sim);
    let total_bits = num_sim_datos * bits_por_sim;
    let paso = paso_entrelazado(total_bits, bits_por_sim + 5);
    let bits_tx = intercalar_bits(&codificados, total_bits, paso);

    let mut es_piloto = vec![false; num_sub];
    for &idx in &p.pilotos_idx {
        es_piloto[idx] = true;
    }

    let mut estado_sub: Vec<Complex> = (0..num_sub)
        .map(|k| {
            let theta = PI * ((k * k) as f32) / (num_sub as f32);
            Complex::from_polar(1.0, theta)
        })
        .collect();

    let stride = p.fft_len + p.cp_len;
    let ofdm_len = (1 + num_sim_datos) * stride + WOLA_LEN;
    let mut ofdm_pcm = vec![0.0_f32; ofdm_len];

    let sym0 = sintetizar_simbolo_ofdm(&estado_sub, p);
    for (i, &v) in sym0.iter().enumerate() {
        ofdm_pcm[i] += v;
    }

    let mut bit_cursor = 0usize;
    for s in 0..num_sim_datos {
        for k in 0..num_sub {
            if !es_piloto[k] {
                match p.mod_ofdm {
                    ModulacionOfdm::Dbpsk => {
                        let bit = bits_tx[bit_cursor];
                        bit_cursor += 1;
                        if bit == 1 {
                            estado_sub[k] = Complex::new(-estado_sub[k].re, -estado_sub[k].im);
                        }
                    }
                    ModulacionOfdm::Dqpsk => {
                        let b0 = bits_tx[bit_cursor];
                        let b1 = bits_tx[bit_cursor + 1];
                        bit_cursor += 2;
                        let s0 = if b0 == 0 {
                            FRAC_1_SQRT_2
                        } else {
                            -FRAC_1_SQRT_2
                        };
                        let s1 = if b1 == 0 {
                            FRAC_1_SQRT_2
                        } else {
                            -FRAC_1_SQRT_2
                        };
                        let rot = estado_sub[k] * Complex::new(s0, s1);
                        let norm = rot.norm().max(1e-9);
                        estado_sub[k] = Complex::new(rot.re / norm, rot.im / norm);
                    }
                }
            }
        }
        let sym = sintetizar_simbolo_ofdm(&estado_sub, p);
        let off = (s + 1) * stride;
        for (i, &v) in sym.iter().enumerate() {
            ofdm_pcm[off + i] += v;
        }
    }

    let rms = (ofdm_pcm
        .iter()
        .map(|&x| (x as f64) * (x as f64))
        .sum::<f64>()
        / (ofdm_pcm.len() as f64))
        .sqrt()
        .max(1e-9) as f32;
    let ganancia = p.rms_objetivo / rms;
    for x in &mut ofdm_pcm {
        let escalado = *x * ganancia;
        *x = p.pico_clip * (escalado / p.pico_clip).tanh();
    }

    let chirp = construir_chirp_analitico(p.chirp);
    let mut trama =
        Vec::with_capacity(p.chirp.chirp_len + p.gap_len + ofdm_pcm.len() + p.guard_len);
    for c in &chirp {
        trama.push(c.re * p.chirp.amp_chirp);
    }
    trama.resize(trama.len() + p.gap_len, 0.0);
    trama.extend_from_slice(&ofdm_pcm);
    trama.resize(trama.len() + p.guard_len, 0.0);

    let mut filtrada = filtrar_pasabanda(&trama, p.bpf_hp, p.bpf_lp);
    let pico = filtrada.iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
    if pico > 0.95 {
        let esc = 0.95 / pico;
        for x in &mut filtrada {
            *x *= esc;
        }
    }
    filtrada
}

fn extraer_fft_simbolo_ofdm(pcm: &[f32], inicio: usize, p: &ParametrosOfdm) -> Vec<Complex> {
    let n = p.fft_len;
    let mut buf = vec![Complex::new(0.0, 0.0); n];
    for i in 0..n {
        buf[i] = Complex::new(pcm[inicio + i], 0.0);
    }
    fft(&mut buf);
    p.bins.iter().map(|&b| buf[b]).collect()
}

fn intentar_decodificar_ofdm(pcm: &[f32], chirp_pos: usize, p: &ParametrosOfdm) -> Option<Gota> {
    let num_sub = p.bins.len();
    let num_datos = num_sub - p.pilotos_idx.len();
    let bits_por_sub = match p.mod_ofdm {
        ModulacionOfdm::Dbpsk => 1,
        ModulacionOfdm::Dqpsk => 2,
    };
    let bits_por_sim = num_datos * bits_por_sub;
    let bits_cod = bits_codificados_para_bytes(GOTA_BYTES);
    let num_sim_datos = bits_cod.div_ceil(bits_por_sim);
    let total_bits = num_sim_datos * bits_por_sim;
    let stride = p.fft_len + p.cp_len;
    let margen_cp = p.cp_len / 3;

    let ofdm_base = chirp_pos + p.chirp.chirp_len + p.gap_len;
    let necesarios = (1 + num_sim_datos) * stride;
    if ofdm_base + necesarios > pcm.len() {
        return None;
    }

    let mut es_piloto = vec![false; num_sub];
    for &idx in &p.pilotos_idx {
        es_piloto[idx] = true;
    }
    let paso = paso_entrelazado(total_bits, bits_por_sim + 5);

    let deltas: &[isize] = if p.fft_len == 1024 {
        &[0, -16, 16, -32, 32, -48, 48, -64, 64, -96, 96]
    } else {
        &[0, -32, 32, -64, 64, -128, 128, -192, 192]
    };

    for &delta in deltas {
        let base_i = ofdm_base as isize + delta;
        if base_i < 0 || (base_i as usize) + necesarios > pcm.len() {
            continue;
        }
        let base = base_i as usize;

        let mut prev = extraer_fft_simbolo_ofdm(pcm, base + p.cp_len - margen_cp, p);
        let mut diffs_datos = Vec::with_capacity(num_sim_datos * num_datos);
        let mut cpe_sym = Vec::with_capacity(num_sim_datos);
        let mut suma_pilotos_global = Complex::new(0.0, 0.0);
        let mut suma_mag_sub = vec![0.0_f32; num_datos];

        for s in 1..=num_sim_datos {
            let ini = base + s * stride + p.cp_len - margen_cp;
            let curr = extraer_fft_simbolo_ofdm(pcm, ini, p);

            let mut suma_p = Complex::new(0.0, 0.0);
            let mut d_idx = 0usize;
            for k in 0..num_sub {
                let d = curr[k] * prev[k].conj();
                if es_piloto[k] {
                    suma_p = suma_p + d;
                } else {
                    diffs_datos.push(d);
                    suma_mag_sub[d_idx] += d.norm();
                    d_idx += 1;
                }
            }
            suma_pilotos_global = suma_pilotos_global + suma_p;
            let np = suma_p.norm();
            cpe_sym.push(if np > 1e-12 {
                Complex::new(suma_p.re / np, suma_p.im / np)
            } else {
                Complex::new(1.0, 0.0)
            });
            prev = curr;
        }

        let ng = suma_pilotos_global.norm();
        let cpe_global = if ng > 1e-12 {
            Complex::new(suma_pilotos_global.re / ng, suma_pilotos_global.im / ng)
        } else {
            Complex::new(1.0, 0.0)
        };

        let media_sub: Vec<f32> = suma_mag_sub
            .iter()
            .map(|&m| (m / (num_sim_datos as f32)).max(1e-12))
            .collect();
        let media_global = (media_sub.iter().sum::<f32>() / (num_datos as f32)).max(1e-12);
        let escalas_eq: Vec<f32> = media_sub
            .iter()
            .map(|&m| (m * media_global).sqrt().max(1e-12))
            .collect();

        // Combinaciones: (usar_cpe_global, refinar_fase_dd, usar_mrc)
        let modos = [
            (true, true, true),
            (true, true, false),
            (false, false, false),
            (false, true, true),
        ];

        for &(usar_global, dd_fase, usar_mrc) in &modos {
            let mut corr_vals = Vec::with_capacity(diffs_datos.len());
            for s in 0..num_sim_datos {
                let cpe_c = if usar_global {
                    cpe_global.conj()
                } else {
                    cpe_sym[s].conj()
                };
                for d in 0..num_datos {
                    corr_vals.push(diffs_datos[s * num_datos + d] * cpe_c);
                }
            }

            if dd_fase {
                let mut z_sum = Complex::new(0.0, 0.0);
                for &c in &corr_vals {
                    let mag = c.norm();
                    if mag > 1e-12 {
                        let u = Complex::new(c.re / mag, c.im / mag);
                        let u2 = u * u;
                        match p.mod_ofdm {
                            ModulacionOfdm::Dbpsk => {
                                z_sum = z_sum + Complex::new(u2.re * mag, u2.im * mag);
                            }
                            ModulacionOfdm::Dqpsk => {
                                let u4 = u2 * u2;
                                z_sum = z_sum - Complex::new(u4.re * mag, u4.im * mag);
                            }
                        }
                    }
                }
                let div = match p.mod_ofdm {
                    ModulacionOfdm::Dbpsk => 2.0,
                    ModulacionOfdm::Dqpsk => 4.0,
                };
                let ang = z_sum.im.atan2(z_sum.re) / div;
                let rot = Complex::from_polar(1.0, -ang);
                for c in &mut corr_vals {
                    *c = *c * rot;
                }
            }

            let mut llrs = Vec::with_capacity(total_bits);
            match p.mod_ofdm {
                ModulacionOfdm::Dbpsk => {
                    for (i, &c) in corr_vals.iter().enumerate() {
                        let esc = if usar_mrc {
                            media_global
                        } else {
                            escalas_eq[i % num_datos]
                        };
                        llrs.push((c.re / esc).clamp(-3.5, 3.5));
                    }
                }
                ModulacionOfdm::Dqpsk => {
                    for (i, &c) in corr_vals.iter().enumerate() {
                        let base_esc = if usar_mrc {
                            media_global
                        } else {
                            escalas_eq[i % num_datos]
                        };
                        let esc = base_esc * FRAC_1_SQRT_2;
                        llrs.push((c.re / esc).clamp(-3.5, 3.5));
                        llrs.push((c.im / esc).clamp(-3.5, 3.5));
                    }
                }
            }

            let deint = desintercalar_llrs(&llrs, paso);
            let dec_bytes = decodificar_viterbi(&deint[..bits_cod], GOTA_BYTES);
            if let Ok(arr) = <[u8; GOTA_BYTES]>::try_from(dec_bytes.as_slice()) {
                if let Some(gota) = Gota::desde_bytes(&arr) {
                    return Some(gota);
                }
            }
        }
    }

    None
}

// ========= MOTOR 2: PING-PONG M-FSK NO COHERENTE (AUDIBLE / PIEZO) =========

fn modular_mfsk(gota: &Gota, p: &ParametrosMfsk) -> Vec<f32> {
    let bytes = gota.a_bytes();
    let bits_por_sim = p.subbandas * p.bits_por_sub;
    let m = 1usize << p.bits_por_sub;

    let codificados = codificar_convolucional(&bytes);
    let num_simbolos = codificados.len().div_ceil(bits_por_sim);
    let total_bits = num_simbolos * bits_por_sim;
    let paso = paso_entrelazado(total_bits, bits_por_sim + 5);
    let bits_tx = intercalar_bits(&codificados, total_bits, paso);

    let sym_len = p.fft_len + p.guard_len;
    let ramp = p.guard_len / 4;

    let chirp = construir_chirp_analitico(p.chirp);
    let mut trama =
        Vec::with_capacity(p.chirp.chirp_len + p.gap_len + num_simbolos * sym_len + p.guard_trama);
    for c in &chirp {
        trama.push(c.re * p.chirp.amp_chirp);
    }
    trama.resize(trama.len() + p.gap_len, 0.0);

    let mut env = vec![1.0_f32; sym_len];
    for i in 0..ramp {
        let w = 0.5 * (1.0 - (PI * (i as f32) / (ramp as f32)).cos());
        env[i] = w;
        env[sym_len - 1 - i] = w;
    }

    let mut sym_buf = vec![0.0_f32; sym_len];
    for s in 0..num_simbolos {
        sym_buf.fill(0.0);
        let paridad = s & 1;

        for sb in 0..p.subbandas {
            let mut val = 0usize;
            for b in 0..p.bits_por_sub {
                let bit = bits_tx[s * bits_por_sim + sb * p.bits_por_sub + b] as usize;
                val = (val << 1) | bit;
            }
            let bin = p.base_bin + (sb * m + val) * 2 + paridad;
            let omega = 2.0 * std::f64::consts::PI * (bin as f64) / (p.fft_len as f64);
            let phi0 = std::f64::consts::PI * (((sb * sb + s) % 8) as f64) / 4.0;
            let amp = p.amp_tono as f64;

            for i in 0..sym_len {
                let muestra = (omega * (i as f64) + phi0).sin() * amp;
                sym_buf[i] += muestra as f32;
            }
        }

        for i in 0..sym_len {
            let v = sym_buf[i] * env[i];
            trama.push(0.85 * (v / 0.85).tanh());
        }
    }

    trama.resize(trama.len() + p.guard_trama, 0.0);

    let mut filtrada = filtrar_pasabanda(&trama, p.bpf_hp, p.bpf_lp);
    let pico = filtrada.iter().fold(0.0_f32, |a, &x| a.max(x.abs()));
    if pico > 0.95 {
        let esc = 0.95 / pico;
        for x in &mut filtrada {
            *x *= esc;
        }
    }
    filtrada
}

fn decodificar_mfsk_desde_amps(
    amps: &[Vec<f32>],
    p: &ParametrosMfsk,
    bits_cod: usize,
    paso: usize,
) -> Option<Gota> {
    let m = 1usize << p.bits_por_sub;
    let num_simbolos = amps.len();
    let total_bits = num_simbolos * p.subbandas * p.bits_por_sub;

    let mut suma_max = 0.0_f32;
    for row in amps {
        for sb in 0..p.subbandas {
            let mut mx = 0.0_f32;
            for v in 0..m {
                mx = mx.max(row[sb * m + v]);
            }
            suma_max += mx;
        }
    }
    let frame_ref = (suma_max / ((num_simbolos * p.subbandas) as f32)).max(1e-12);

    let mut llrs = Vec::with_capacity(total_bits);
    for row in amps {
        for sb in 0..p.subbandas {
            let sub = &row[sb * m..(sb + 1) * m];
            let rms = (sub.iter().map(|&x| x * x).sum::<f32>() / (m as f32))
                .sqrt()
                .max(1e-12);
            let escala = (rms * frame_ref).sqrt().max(1e-12) * 0.45;

            for b in 0..p.bits_por_sub {
                let shift = p.bits_por_sub - 1 - b;
                let mut max0 = 0.0_f32;
                let mut max1 = 0.0_f32;
                for (v, &a) in sub.iter().enumerate() {
                    if ((v >> shift) & 1) == 0 {
                        if a > max0 {
                            max0 = a;
                        }
                    } else if a > max1 {
                        max1 = a;
                    }
                }
                llrs.push(((max0 - max1) / escala).clamp(-3.5, 3.5));
            }
        }
    }

    let deint = desintercalar_llrs(&llrs, paso);
    let dec_bytes = decodificar_viterbi(&deint[..bits_cod], GOTA_BYTES);
    let arr = <[u8; GOTA_BYTES]>::try_from(dec_bytes.as_slice()).ok()?;
    Gota::desde_bytes(&arr)
}

fn restar_piso_ruido_mfsk(amps: &[Vec<f32>]) -> Vec<Vec<f32>> {
    let n = amps.len();
    let total_tonos = amps[0].len();
    let mut piso = vec![0.0_f32; total_tonos];
    for t in 0..total_tonos {
        let mut vals: Vec<f32> = amps.iter().map(|r| r[t]).collect();
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        piso[t] = vals[n / 2] * 0.85;
    }
    amps.iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(t, &a)| (a - piso[t]).max(0.0))
                .collect()
        })
        .collect()
}

fn decodificar_mfsk_local(
    amps: &[Vec<f32>],
    p: &ParametrosMfsk,
    bits_cod: usize,
    paso: usize,
) -> Option<Gota> {
    let m = 1usize << p.bits_por_sub;
    let total_bits = amps.len() * p.subbandas * p.bits_por_sub;
    let mut llrs = Vec::with_capacity(total_bits);

    for row in amps {
        for sb in 0..p.subbandas {
            let sub = &row[sb * m..(sb + 1) * m];
            let mut mx = 0.0_f32;
            let mut sum = 0.0_f32;
            for &a in sub {
                if a > mx {
                    mx = a;
                }
                sum += a;
            }
            let prom_resto = ((sum - mx) / ((m - 1) as f32)).max(1e-12);
            let escala = (mx * 0.35 + prom_resto * 0.65).max(1e-12);

            for b in 0..p.bits_por_sub {
                let shift = p.bits_por_sub - 1 - b;
                let mut max0 = 0.0_f32;
                let mut max1 = 0.0_f32;
                for (v, &a) in sub.iter().enumerate() {
                    if ((v >> shift) & 1) == 0 {
                        if a > max0 {
                            max0 = a;
                        }
                    } else if a > max1 {
                        max1 = a;
                    }
                }
                llrs.push(((max0 - max1) / escala).clamp(-3.5, 3.5));
            }
        }
    }

    let deint = desintercalar_llrs(&llrs, paso);
    let dec_bytes = decodificar_viterbi(&deint[..bits_cod], GOTA_BYTES);
    let arr = <[u8; GOTA_BYTES]>::try_from(dec_bytes.as_slice()).ok()?;
    Gota::desde_bytes(&arr)
}

fn ecualizar_amps_mfsk(amps: &[Vec<f32>], p: &ParametrosMfsk) -> Vec<Vec<f32>> {
    let m = 1usize << p.bits_por_sub;
    let total_tonos = p.subbandas * m;
    let num_simbolos = amps.len();
    let top_k = (num_simbolos / (2 * m)).max(2).min(num_simbolos);

    let mut refs = vec![1.0_f32; total_tonos];
    for t in 0..total_tonos {
        let mut vals: Vec<f32> = amps.iter().map(|r| r[t]).collect();
        vals.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
        refs[t] = (vals[..top_k].iter().sum::<f32>() / (top_k as f32)).max(1e-9);
    }

    let mut ord = refs.clone();
    ord.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mediana = ord[total_tonos / 2].max(1e-9);
    let fac: Vec<f32> = refs
        .iter()
        .map(|&r| (mediana / r).clamp(0.4, 2.5))
        .collect();

    amps.iter()
        .map(|row| row.iter().enumerate().map(|(t, &a)| a * fac[t]).collect())
        .collect()
}

fn intentar_decodificar_mfsk(pcm: &[f32], chirp_pos: usize, p: &ParametrosMfsk) -> Option<Gota> {
    let bits_por_sim = p.subbandas * p.bits_por_sub;
    let m = 1usize << p.bits_por_sub;
    let total_tonos = p.subbandas * m;
    let bits_cod = bits_codificados_para_bytes(GOTA_BYTES);
    let num_simbolos = bits_cod.div_ceil(bits_por_sim);
    let total_bits = num_simbolos * bits_por_sim;
    let paso = paso_entrelazado(total_bits, bits_por_sim + 5);

    let sym_len = p.fft_len + p.guard_len;
    let rx_offset = p.guard_len / 2;
    let mfsk_base = chirp_pos + p.chirp.chirp_len + p.gap_len;
    let necesarios = num_simbolos * sym_len;
    if mfsk_base + necesarios > pcm.len() {
        return None;
    }

    let deltas: &[isize] = &[
        0, -32, 32, -64, 64, -96, 96, -128, 128, -160, 160, -192, 192, -240, 240,
    ];
    let mut fft_buf = vec![Complex::new(0.0, 0.0); p.fft_len];

    for &delta in deltas {
        let base_i = mfsk_base as isize + delta;
        if base_i < 0 || (base_i as usize) + necesarios > pcm.len() {
            continue;
        }
        let base = base_i as usize;
        let mut amps = Vec::with_capacity(num_simbolos);

        for s in 0..num_simbolos {
            let ini = base + s * sym_len + rx_offset;
            for i in 0..p.fft_len {
                fft_buf[i] = Complex::new(pcm[ini + i], 0.0);
            }
            fft(&mut fft_buf);

            let paridad = s & 1;
            let mut row = Vec::with_capacity(total_tonos);
            for t in 0..total_tonos {
                let bin = p.base_bin + t * 2 + paridad;
                row.push(fft_buf[bin].norm());
            }
            amps.push(row);
        }

        if let Some(g) = decodificar_mfsk_desde_amps(&amps, p, bits_cod, paso) {
            return Some(g);
        }
        let limpio = restar_piso_ruido_mfsk(&amps);
        if let Some(g) = decodificar_mfsk_local(&limpio, p, bits_cod, paso) {
            return Some(g);
        }
        let eq = ecualizar_amps_mfsk(&limpio, p);
        if let Some(g) = decodificar_mfsk_local(&eq, p, bits_cod, paso) {
            return Some(g);
        }
        let eq_crudo = ecualizar_amps_mfsk(&amps, p);
        if let Some(g) = decodificar_mfsk_desde_amps(&eq_crudo, p, bits_cod, paso) {
            return Some(g);
        }
        let pot: Vec<Vec<f32>> = limpio
            .iter()
            .map(|r| r.iter().map(|&a| a * a).collect())
            .collect();
        if let Some(g) = decodificar_mfsk_local(&pot, p, bits_cod, paso) {
            return Some(g);
        }
    }

    None
}

// ======================= API PUBLICA DEL MODEM =======================

pub fn modular_gota(gota: &Gota, perfil: PerfilBanda) -> Vec<f32> {
    match perfil.modo() {
        ModoPerfil::Ofdm(p) => modular_ofdm(gota, &p),
        ModoPerfil::Mfsk(p) => modular_mfsk(gota, &p),
    }
}

pub fn demodular_gotas_con_stats(pcm: &[f32], perfil: PerfilBanda) -> ResultadoDemodulacion {
    let nivel_pico = pcm.iter().fold(0.0_f32, |acc, &x| acc.max(x.abs()));
    if nivel_pico < 1e-6 {
        return ResultadoDemodulacion {
            gotas: Vec::new(),
            chirps_detectados: 0,
            preambulos_ok: 0,
            preambulos_crc_fallido: 0,
            nivel_pico,
        };
    }

    match perfil.modo() {
        ModoPerfil::Ofdm(p) => {
            let num_sub = p.bins.len();
            let num_datos = num_sub - p.pilotos_idx.len();
            let bits_por_sub = match p.mod_ofdm {
                ModulacionOfdm::Dbpsk => 1,
                ModulacionOfdm::Dqpsk => 2,
            };
            let bits_por_sim = num_datos * bits_por_sub;
            let bits_cod = bits_codificados_para_bytes(GOTA_BYTES);
            let num_sim_datos = bits_cod.div_ceil(bits_por_sim);
            let muestras_trama =
                p.chirp.chirp_len + p.gap_len + (1 + num_sim_datos) * (p.fft_len + p.cp_len);
            if pcm.len() < muestras_trama {
                return ResultadoDemodulacion {
                    gotas: Vec::new(),
                    chirps_detectados: 0,
                    preambulos_ok: 0,
                    preambulos_crc_fallido: 0,
                    nivel_pico,
                };
            }

            let filtrada = filtrar_pasabanda(pcm, p.bpf_hp, p.bpf_lp);
            let candidatos = detectar_chirps(&filtrada, p.chirp);
            let chirps_detectados = candidatos.len();

            let mut gotas = Vec::new();
            let mut preambulos_ok = 0usize;
            let mut preambulos_crc_fallido = 0usize;
            let mut bloqueo_hasta = 0usize;

            for (pos, _score) in candidatos {
                if pos < bloqueo_hasta {
                    continue;
                }
                if let Some(gota) = intentar_decodificar_ofdm(&filtrada, pos, &p) {
                    preambulos_ok += 1;
                    gotas.push(gota);
                    bloqueo_hasta = pos + muestras_trama.saturating_sub(p.chirp.chirp_len / 2);
                } else {
                    preambulos_crc_fallido += 1;
                }
            }

            ResultadoDemodulacion {
                gotas,
                chirps_detectados,
                preambulos_ok,
                preambulos_crc_fallido,
                nivel_pico,
            }
        }
        ModoPerfil::Mfsk(p) => {
            let bits_por_sim = p.subbandas * p.bits_por_sub;
            let bits_cod = bits_codificados_para_bytes(GOTA_BYTES);
            let num_simbolos = bits_cod.div_ceil(bits_por_sim);
            let muestras_trama =
                p.chirp.chirp_len + p.gap_len + num_simbolos * (p.fft_len + p.guard_len);
            if pcm.len() < muestras_trama {
                return ResultadoDemodulacion {
                    gotas: Vec::new(),
                    chirps_detectados: 0,
                    preambulos_ok: 0,
                    preambulos_crc_fallido: 0,
                    nivel_pico,
                };
            }

            let filtrada = filtrar_pasabanda(pcm, p.bpf_hp, p.bpf_lp);
            let candidatos = detectar_chirps(&filtrada, p.chirp);
            let chirps_detectados = candidatos.len();

            let mut gotas = Vec::new();
            let mut preambulos_ok = 0usize;
            let mut preambulos_crc_fallido = 0usize;
            let mut bloqueo_hasta = 0usize;

            for (pos, _score) in candidatos {
                if pos < bloqueo_hasta {
                    continue;
                }
                if let Some(gota) = intentar_decodificar_mfsk(&filtrada, pos, &p) {
                    preambulos_ok += 1;
                    gotas.push(gota);
                    bloqueo_hasta = pos + muestras_trama.saturating_sub(p.chirp.chirp_len / 2);
                } else {
                    preambulos_crc_fallido += 1;
                }
            }

            ResultadoDemodulacion {
                gotas,
                chirps_detectados,
                preambulos_ok,
                preambulos_crc_fallido,
                nivel_pico,
            }
        }
    }
}

pub fn demodular_gotas(pcm: &[f32], perfil: PerfilBanda) -> Vec<Gota> {
    demodular_gotas_con_stats(pcm, perfil).gotas
}
