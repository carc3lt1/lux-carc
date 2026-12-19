use crate::espectro::crc::crc32;

pub const BLOQUE_BYTES: usize = 32;
/// 1 (flags+tipo) + 2 (tam_payload u16) + 2 (semilla) + 32 (datos) + 4 (crc32)
pub const GOTA_BYTES: usize = 41;
const FLAG_COMPRIMIDO: u8 = 0x80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TipoCarga {
    CapsulaWasm = 1,
    PulsoTelemetria = 2,
    DatosCrudos = 3,
    PaseNfc = 4,
}

impl TipoCarga {
    pub fn desde_u8(v: u8) -> Option<Self> {
        match v & 0x0F {
            1 => Some(Self::CapsulaWasm),
            2 => Some(Self::PulsoTelemetria),
            3 => Some(Self::DatosCrudos),
            4 => Some(Self::PaseNfc),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Gota {
    pub tipo: TipoCarga,
    pub comprimido: bool,
    pub tam_payload: u32,
    pub total_bloques: u16,
    pub semilla: u16,
    pub datos: [u8; BLOQUE_BYTES],
}

impl Gota {
    pub fn a_bytes(&self) -> [u8; GOTA_BYTES] {
        let mut buf = [0u8; GOTA_BYTES];
        buf[0] = (self.tipo as u8) | if self.comprimido { FLAG_COMPRIMIDO } else { 0 };
        buf[1..3].copy_from_slice(&(self.tam_payload as u16).to_le_bytes());
        buf[3..5].copy_from_slice(&self.semilla.to_le_bytes());
        buf[5..37].copy_from_slice(&self.datos);
        let c = crc32(&buf[0..37]);
        buf[37..41].copy_from_slice(&c.to_le_bytes());
        buf
    }

    pub fn desde_bytes(buf: &[u8; GOTA_BYTES]) -> Option<Self> {
        let esperado = u32::from_le_bytes(buf[37..41].try_into().ok()?);
        if crc32(&buf[0..37]) != esperado {
            return None;
        }
        let tipo = TipoCarga::desde_u8(buf[0])?;
        let comprimido = (buf[0] & FLAG_COMPRIMIDO) != 0;
        let tam_payload = u16::from_le_bytes(buf[1..3].try_into().ok()?) as u32;
        if tam_payload == 0 {
            return None;
        }
        let total_bloques = (tam_payload as usize).div_ceil(BLOQUE_BYTES) as u16;
        let semilla = u16::from_le_bytes(buf[3..5].try_into().ok()?);

        let mut datos = [0u8; BLOQUE_BYTES];
        datos.copy_from_slice(&buf[5..37]);
        Some(Self {
            tipo,
            comprimido,
            tam_payload,
            total_bloques,
            semilla,
            datos,
        })
    }
}

/// Multiplicacion en GF(256) con polinomio primitivo 0x11D (x^8 + x^4 + x^3 + x^2 + 1).
#[inline]
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    p
}

/// Inverso multiplicativo en GF(256): a^(254) = a^(-1) para a != 0.
#[inline]
fn gf_inv(mut base: u8) -> u8 {
    debug_assert!(base != 0);
    let mut exp = 254u8;
    let mut res = 1u8;
    while exp > 0 {
        if (exp & 1) != 0 {
            res = gf_mul(res, base);
        }
        base = gf_mul(base, base);
        exp >>= 1;
    }
    res
}

fn xorshift64(s: &mut u64) -> u64 {
    let mut x = *s;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *s = x;
    x
}

/// Sistematico (identidad) para semillas 0..K y coeficientes RLNC en GF(256) para semillas >= K.
pub fn coeficientes_para_semilla(semilla: u16, total_bloques: usize) -> Vec<u8> {
    let mut coefs = vec![0u8; total_bloques];
    if total_bloques == 0 {
        return coefs;
    }
    let s = semilla as usize;
    if s < total_bloques {
        coefs[s] = 1;
        return coefs;
    }

    let mut rng = ((semilla as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ 0xA076_1D64_78BD_642F;
    if rng == 0 {
        rng = 0x1234_5678_9ABC_DEF0;
    }
    for c in &mut coefs {
        // Coeficientes uniformes en 1..=255 (cualquier K gotas resuelven con >99.6% de probabilidad).
        *c = ((xorshift64(&mut rng) % 255) as u8) + 1;
    }
    coefs
}

pub struct CodificadorLT {
    tipo: TipoCarga,
    comprimido: bool,
    tam_payload: u32,
    bloques: Vec<[u8; BLOQUE_BYTES]>,
}

impl CodificadorLT {
    pub fn nuevo(payload: &[u8], tipo: TipoCarga, comprimido: bool) -> Self {
        assert!(
            payload.len() <= u16::MAX as usize,
            "carga excede 65535 bytes soportados por gota compacta"
        );
        let num_bloques = payload.len().div_ceil(BLOQUE_BYTES).max(1);
        let mut bloques = vec![[0u8; BLOQUE_BYTES]; num_bloques];
        for (i, chunk) in payload.chunks(BLOQUE_BYTES).enumerate() {
            bloques[i][..chunk.len()].copy_from_slice(chunk);
        }
        Self {
            tipo,
            comprimido,
            tam_payload: payload.len() as u32,
            bloques,
        }
    }

    pub fn total_bloques(&self) -> usize {
        self.bloques.len()
    }

    pub fn generar_gota(&self, semilla: u16) -> Gota {
        let coefs = coeficientes_para_semilla(semilla, self.bloques.len());
        let mut datos = [0u8; BLOQUE_BYTES];
        for (idx, &c) in coefs.iter().enumerate() {
            if c == 0 {
                continue;
            }
            if c == 1 {
                for b in 0..BLOQUE_BYTES {
                    datos[b] ^= self.bloques[idx][b];
                }
            } else {
                for b in 0..BLOQUE_BYTES {
                    datos[b] ^= gf_mul(c, self.bloques[idx][b]);
                }
            }
        }
        Gota {
            tipo: self.tipo,
            comprimido: self.comprimido,
            tam_payload: self.tam_payload,
            total_bloques: self.bloques.len() as u16,
            semilla,
            datos,
        }
    }
}

pub struct DecodificadorLT {
    tipo: Option<TipoCarga>,
    comprimido: bool,
    tam_payload: usize,
    total_bloques: usize,
    pivotes: Vec<Option<(Vec<u8>, [u8; BLOQUE_BYTES])>>,
    rango: usize,
    pub gotas_aceptadas: usize,
}

impl DecodificadorLT {
    pub fn nuevo() -> Self {
        Self {
            tipo: None,
            comprimido: false,
            tam_payload: 0,
            total_bloques: 0,
            pivotes: Vec::new(),
            rango: 0,
            gotas_aceptadas: 0,
        }
    }

    pub fn rango(&self) -> usize {
        self.rango
    }

    pub fn total_bloques(&self) -> Option<usize> {
        if self.total_bloques > 0 {
            Some(self.total_bloques)
        } else {
            None
        }
    }

    pub fn insertar_gota(&mut self, gota: Gota) -> bool {
        let k = gota.total_bloques as usize;
        if self.tipo.is_none() {
            self.tipo = Some(gota.tipo);
            self.comprimido = gota.comprimido;
            self.tam_payload = gota.tam_payload as usize;
            self.total_bloques = k;
            self.pivotes = vec![None; k];
        } else if self.tipo != Some(gota.tipo)
            || self.comprimido != gota.comprimido
            || self.tam_payload != gota.tam_payload as usize
            || self.total_bloques != k
        {
            return self.rango == self.total_bloques && self.total_bloques > 0;
        }

        if self.rango == k {
            return true;
        }

        let mut coefs = coeficientes_para_semilla(gota.semilla, k);
        let mut datos = gota.datos;

        for col in 0..k {
            let factor = coefs[col];
            if factor == 0 {
                continue;
            }
            if let Some((ref pcoefs, ref pdatos)) = self.pivotes[col] {
                for j in col..k {
                    coefs[j] ^= gf_mul(factor, pcoefs[j]);
                }
                for b in 0..BLOQUE_BYTES {
                    datos[b] ^= gf_mul(factor, pdatos[b]);
                }
            } else {
                let inv = gf_inv(factor);
                for j in col..k {
                    coefs[j] = gf_mul(coefs[j], inv);
                }
                for b in 0..BLOQUE_BYTES {
                    datos[b] = gf_mul(datos[b], inv);
                }
                self.pivotes[col] = Some((coefs, datos));
                self.rango += 1;
                self.gotas_aceptadas += 1;
                return self.rango == k;
            }
        }

        self.gotas_aceptadas += 1;
        false
    }

    pub fn extraer_payload(&self) -> Option<(TipoCarga, bool, Vec<u8>)> {
        let k = self.total_bloques;
        let tipo = self.tipo?;
        if k == 0 || self.rango < k {
            return None;
        }

        let mut sol = vec![[0u8; BLOQUE_BYTES]; k];
        for col in (0..k).rev() {
            let (ref pcoefs, pdatos) = self.pivotes[col].as_ref()?;
            let mut val = *pdatos;
            for j in (col + 1)..k {
                let c = pcoefs[j];
                if c != 0 {
                    for b in 0..BLOQUE_BYTES {
                        val[b] ^= gf_mul(c, sol[j][b]);
                    }
                }
            }
            sol[col] = val;
        }

        let mut out = Vec::with_capacity(self.tam_payload);
        for blk in &sol {
            out.extend_from_slice(blk);
        }
        out.truncate(self.tam_payload);
        Some((tipo, self.comprimido, out))
    }
}
