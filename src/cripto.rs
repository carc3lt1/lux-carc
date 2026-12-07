use ring::digest::{digest, SHA256};
use ring::hmac::{sign, Key, HMAC_SHA256};
use ring::rand::{SecureRandom, SystemRandom};

const MAX_ALEATORIO_BYTES: usize = 65_536;
const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn sha256_hex(datos: &[u8]) -> String {
    let hash = digest(&SHA256, datos);
    hex_codificar(hash.as_ref())
}

pub fn hmac_sha256_bytes(clave: &[u8], mensaje: &[u8]) -> Vec<u8> {
    let key = Key::new(HMAC_SHA256, clave);
    sign(&key, mensaje).as_ref().to_vec()
}

pub fn hmac_sha256_hex(clave: &[u8], mensaje: &[u8]) -> String {
    hex_codificar(&hmac_sha256_bytes(clave, mensaje))
}

pub fn hex_codificar(datos: &[u8]) -> String {
    let mut out = String::with_capacity(datos.len() * 2);
    for &b in datos {
        out.push(HEX_CHARS[(b >> 4) as usize] as char);
        out.push(HEX_CHARS[(b & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decodificar(texto: &str) -> Result<Vec<u8>, String> {
    let s = texto.trim().as_bytes();
    if !s.len().is_multiple_of(2) {
        return Err("hex_decodificar: longitud impar".to_string());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for par in s.as_chunks::<2>().0 {
        let hi = nibble_hex(par[0])?;
        let lo = nibble_hex(par[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn nibble_hex(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!(
            "hex_decodificar: carácter inválido '{}'",
            b as char
        )),
    }
}

pub fn base64_codificar(datos: &[u8]) -> String {
    codificar_b64(datos, B64_STD, true)
}

pub fn base64url_codificar(datos: &[u8]) -> String {
    codificar_b64(datos, B64_URL, false)
}

pub fn base64_decodificar(texto: &str) -> Result<Vec<u8>, String> {
    decodificar_b64(texto, false)
}

pub fn base64url_decodificar(texto: &str) -> Result<Vec<u8>, String> {
    decodificar_b64(texto, true)
}

fn codificar_b64(datos: &[u8], tabla: &[u8; 64], con_padding: bool) -> String {
    let mut out = String::with_capacity(datos.len().div_ceil(3) * 4);
    for bloque in datos.chunks(3) {
        match bloque {
            [b0, b1, b2] => {
                out.push(tabla[(b0 >> 2) as usize] as char);
                out.push(tabla[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
                out.push(tabla[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
                out.push(tabla[(b2 & 0x3f) as usize] as char);
            }
            [b0, b1] => {
                out.push(tabla[(b0 >> 2) as usize] as char);
                out.push(tabla[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
                out.push(tabla[((b1 & 0x0f) << 2) as usize] as char);
                if con_padding {
                    out.push('=');
                }
            }
            [b0] => {
                out.push(tabla[(b0 >> 2) as usize] as char);
                out.push(tabla[((b0 & 0x03) << 4) as usize] as char);
                if con_padding {
                    out.push_str("==");
                }
            }
            _ => {}
        }
    }
    out
}

fn decodificar_b64(texto: &str, url_safe: bool) -> Result<Vec<u8>, String> {
    let s = texto.trim();
    if s.is_empty() {
        return Ok(Vec::new());
    }
    if s.ends_with('=') && !s.len().is_multiple_of(4) {
        return Err("base64 inválido: relleno '=' inconsistente".to_string());
    }
    let sin_pad = s
        .strip_suffix("==")
        .or_else(|| s.strip_suffix('='))
        .unwrap_or(s);
    if sin_pad.contains('=') {
        return Err("base64 inválido: carácter '=' en posición inesperada".to_string());
    }
    if sin_pad.len() % 4 == 1 {
        return Err("base64 inválido: longitud incorrecta".to_string());
    }

    let mut vals = Vec::with_capacity(sin_pad.len());
    for b in sin_pad.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' if !url_safe => 62,
            b'/' if !url_safe => 63,
            b'-' if url_safe => 62,
            b'_' if url_safe => 63,
            _ => {
                return Err(format!("base64 inválido: carácter '{}'", b as char));
            }
        };
        vals.push(v);
    }

    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    for bloque in vals.chunks(4) {
        match bloque {
            [c0, c1, c2, c3] => {
                out.push((c0 << 2) | (c1 >> 4));
                out.push((c1 << 4) | (c2 >> 2));
                out.push((c2 << 6) | c3);
            }
            [c0, c1, c2] => {
                out.push((c0 << 2) | (c1 >> 4));
                out.push((c1 << 4) | (c2 >> 2));
            }
            [c0, c1] => {
                out.push((c0 << 2) | (c1 >> 4));
            }
            _ => {}
        }
    }
    Ok(out)
}

pub fn aleatorio_bytes(n: i64) -> Result<Vec<u8>, String> {
    if n < 0 || (n as usize) > MAX_ALEATORIO_BYTES {
        return Err(format!(
            "aleatorio_bytes espera un tamaño entre 0 y {}",
            MAX_ALEATORIO_BYTES
        ));
    }
    let mut buf = vec![0u8; n as usize];
    if !buf.is_empty() {
        SystemRandom::new()
            .fill(&mut buf)
            .map_err(|_| "error obteniendo entropía del sistema".to_string())?;
    }
    Ok(buf)
}

pub fn uuid_v4() -> Result<String, String> {
    let mut b = [0u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| "error generando UUID v4".to_string())?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3],
        b[4], b[5],
        b[6], b[7],
        b[8], b[9],
        b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

pub fn comparar_constante(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= std::hint::black_box(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectores_sha256_y_hmac_rfc4231() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(hmac_sha256_bytes(b"k", b"m").len(), 32);
    }

    #[test]
    fn vectores_base64_base64url_y_hex() {
        assert_eq!(base64_codificar(b""), "");
        assert_eq!(base64_codificar(b"f"), "Zg==");
        assert_eq!(base64_codificar(b"fo"), "Zm8=");
        assert_eq!(base64_codificar(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_decodificar("Zm9vYmFy").unwrap(), b"foobar");

        let raw = [0xfbu8, 0xff, 0xfe];
        let u = base64url_codificar(&raw);
        assert_eq!(u, "-__-");
        assert_eq!(base64url_decodificar(&u).unwrap(), raw);

        assert_eq!(hex_codificar(&raw), "fbfffe");
        assert_eq!(hex_decodificar("fbfffe").unwrap(), raw);
        assert!(hex_decodificar("abc").is_err());
        assert!(base64_decodificar("@@@").is_err());
    }

    #[test]
    fn entropia_uuid_y_tiempo_constante() {
        let a = aleatorio_bytes(32).unwrap();
        let b = aleatorio_bytes(32).unwrap();
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);

        let u = uuid_v4().unwrap();
        assert_eq!(u.len(), 36);
        assert_eq!(u.as_bytes()[14], b'4');
        assert!(matches!(u.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));

        assert!(comparar_constante(b"secreto", b"secreto"));
        assert!(!comparar_constante(b"secreto", b"secret0"));
        assert!(!comparar_constante(b"a", b"ab"));
    }
}
