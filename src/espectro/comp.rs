/// Compresor LZSS sin dependencias (ventana 4096 bytes, coincidencias 3..18 bytes).
const VENTANA: usize = 4096;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 18;
/// Tope estricto de salida descomprimida (2 MiB) para prevenir bombas de descompresión.
pub const MAX_SALIDA_LZSS: usize = 2 * 1024 * 1024;
const PREALLOC_INICIAL_MAX: usize = 64 * 1024;

pub fn comprimir_lzss(entrada: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entrada.len().saturating_add(16));
    out.extend_from_slice(&(entrada.len() as u32).to_le_bytes());

    let n = entrada.len();
    let mut i = 0usize;

    while i < n {
        let flag_pos = out.len();
        out.push(0u8);
        let mut flags = 0u8;

        for bit in 0..8 {
            if i >= n {
                break;
            }
            let ini_busq = i.saturating_sub(VENTANA);
            let max_len = MAX_MATCH.min(n - i);
            let mut mejor_len = 0usize;
            let mut mejor_off = 0usize;

            if max_len >= MIN_MATCH {
                let b0 = entrada[i];
                let b1 = entrada[i + 1];
                let b2 = entrada[i + 2];
                for pos in (ini_busq..i).rev() {
                    if entrada[pos] == b0 && entrada[pos + 1] == b1 && entrada[pos + 2] == b2 {
                        let mut l = 3usize;
                        while l < max_len && entrada[pos + l] == entrada[i + l] {
                            l += 1;
                        }
                        if l > mejor_len {
                            mejor_len = l;
                            mejor_off = i - pos;
                            if mejor_len == max_len {
                                break;
                            }
                        }
                    }
                }
            }

            if mejor_len >= MIN_MATCH {
                flags |= 1 << bit;
                let token = (((mejor_off - 1) as u16) << 4) | ((mejor_len - MIN_MATCH) as u16);
                out.extend_from_slice(&token.to_le_bytes());
                i += mejor_len;
            } else {
                out.push(entrada[i]);
                i += 1;
            }
        }
        out[flag_pos] = flags;
    }

    out
}

pub fn descomprimir_lzss(entrada: &[u8]) -> Option<Vec<u8>> {
    if entrada.len() < 4 {
        return None;
    }
    let tam_orig = u32::from_le_bytes(entrada[0..4].try_into().ok()?) as usize;
    if tam_orig > MAX_SALIDA_LZSS {
        return None;
    }
    // Cada token de 2 bytes produce como máximo MAX_MATCH (18) bytes (factor <= 9x por byte).
    // Rechazar cabeceras imposibles evita pre-asignaciones o trabajo inútil en flujos falsos.
    let cuerpo_len = entrada.len() - 4;
    if tam_orig > cuerpo_len.saturating_mul(9) {
        return None;
    }

    // Asignación inicial acotada para que una cabecera manipulada nunca dispare OOM antes de decodificar.
    let cap_inicial = tam_orig
        .min(cuerpo_len.saturating_mul(4))
        .min(PREALLOC_INICIAL_MAX);
    let mut out = Vec::with_capacity(cap_inicial);
    let mut idx = 4usize;

    while out.len() < tam_orig {
        if idx >= entrada.len() {
            return None;
        }
        let flags = entrada[idx];
        idx += 1;

        for bit in 0..8 {
            if out.len() >= tam_orig {
                break;
            }
            if (flags & (1 << bit)) != 0 {
                if idx + 2 > entrada.len() {
                    return None;
                }
                let token = u16::from_le_bytes([entrada[idx], entrada[idx + 1]]);
                idx += 2;
                let offset = ((token >> 4) as usize) + 1;
                let len = ((token & 0x0F) as usize) + MIN_MATCH;
                if offset > out.len() || out.len().saturating_add(len) > tam_orig {
                    return None;
                }
                for _ in 0..len {
                    let b = out[out.len() - offset];
                    out.push(b);
                }
            } else {
                if idx >= entrada.len() {
                    return None;
                }
                out.push(entrada[idx]);
                idx += 1;
            }
        }
    }

    Some(out)
}
