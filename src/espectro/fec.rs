/// FEC Convolucional Rate-1/2, K=7 (polinomios estandar NASA 171 / 133 octal)
/// + Decodificador Viterbi de decision suave + Entrelazador tiempo-frecuencia.
const G1: u8 = 0x79; // 0o171
const G2: u8 = 0x5B; // 0o133
const ESTADOS: usize = 64;
const FLUSH_BITS: usize = 6;

pub fn bits_codificados_para_bytes(num_bytes: usize) -> usize {
    (num_bytes * 8 + FLUSH_BITS) * 2
}

pub fn codificar_convolucional(datos: &[u8]) -> Vec<u8> {
    let total_in = datos.len() * 8 + FLUSH_BITS;
    let mut out = Vec::with_capacity(total_in * 2);
    let mut estado = 0u8;

    for &byte in datos {
        for b in (0..8).rev() {
            let bit = (byte >> b) & 1;
            let reg = ((estado << 1) | bit) & 0x7F;
            out.push((reg & G1).count_ones() as u8 & 1);
            out.push((reg & G2).count_ones() as u8 & 1);
            estado = reg & 0x3F;
        }
    }
    for _ in 0..FLUSH_BITS {
        let reg = (estado << 1) & 0x7F;
        out.push((reg & G1).count_ones() as u8 & 1);
        out.push((reg & G2).count_ones() as u8 & 1);
        estado = reg & 0x3F;
    }
    out
}

/// Convencion LLR: positivo favorece bit 0 (+1.0), negativo favorece bit 1 (-1.0).
pub fn decodificar_viterbi(llrs: &[f32], num_bytes: usize) -> Vec<u8> {
    let pasos = num_bytes * 8 + FLUSH_BITS;
    if llrs.len() < pasos * 2 {
        return vec![0u8; num_bytes];
    }

    // Tabla precomputada de salidas (s0, s1) en {-1.0, +1.0} para cada (estado, bit).
    let mut tabla_s0 = [[0.0_f32; 2]; ESTADOS];
    let mut tabla_s1 = [[0.0_f32; 2]; ESTADOS];
    let mut tabla_sig = [[0usize; 2]; ESTADOS];
    for est in 0..ESTADOS {
        for bit in 0..2usize {
            let reg = (((est as u8) << 1) | (bit as u8)) & 0x7F;
            let c0 = (reg & G1).count_ones() & 1;
            let c1 = (reg & G2).count_ones() & 1;
            tabla_s0[est][bit] = if c0 == 0 { 1.0 } else { -1.0 };
            tabla_s1[est][bit] = if c1 == 0 { 1.0 } else { -1.0 };
            tabla_sig[est][bit] = (reg & 0x3F) as usize;
        }
    }

    let mut metrica = vec![f32::NEG_INFINITY; ESTADOS];
    let mut sig_metrica = vec![f32::NEG_INFINITY; ESTADOS];
    metrica[0] = 0.0;

    let mut traceback = vec![0u8; pasos * ESTADOS];

    for p in 0..pasos {
        let r0 = llrs[p * 2];
        let r1 = llrs[p * 2 + 1];
        sig_metrica.fill(f32::NEG_INFINITY);
        let base = p * ESTADOS;

        for est in 0..ESTADOS {
            let m_act = metrica[est];
            if m_act == f32::NEG_INFINITY {
                continue;
            }
            for bit in 0..2usize {
                let ns = tabla_sig[est][bit];
                let cand = m_act + r0 * tabla_s0[est][bit] + r1 * tabla_s1[est][bit];
                if cand > sig_metrica[ns] {
                    sig_metrica[ns] = cand;
                    traceback[base + ns] = est as u8;
                }
            }
        }
        std::mem::swap(&mut metrica, &mut sig_metrica);
    }

    // Regresamos desde el estado 0 (gracias a los 6 flush bits).
    let mut bits = vec![0u8; pasos];
    let mut est = 0usize;
    for p in (0..pasos).rev() {
        bits[p] = (est & 1) as u8;
        est = traceback[p * ESTADOS + est] as usize;
    }

    let mut out = vec![0u8; num_bytes];
    for (i, slot) in out.iter_mut().enumerate() {
        let mut v = 0u8;
        for b in 0..8 {
            v = (v << 1) | bits[i * 8 + b];
        }
        *slot = v;
    }
    out
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

pub fn paso_entrelazado(total: usize, objetivo: usize) -> usize {
    let mut p = objetivo.max(3);
    while gcd(p, total) != 1 {
        p += 1;
    }
    p
}

pub fn intercalar_bits(bits: &[u8], total_len: usize, paso: usize) -> Vec<u8> {
    let mut out = vec![0u8; total_len];
    for (i, &b) in bits.iter().enumerate() {
        out[(i * paso) % total_len] = b;
    }
    out
}

pub fn desintercalar_llrs(llrs: &[f32], paso: usize) -> Vec<f32> {
    let n = llrs.len();
    let mut out = vec![0.0_f32; n];
    for i in 0..n {
        out[i] = llrs[(i * paso) % n];
    }
    out
}
