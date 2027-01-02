use crate::luxnet::{self, IdentidadLux, TAM_CLAVE_PUB, TAM_FIRMA};
use ring::digest;
use std::borrow::Cow;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use wasm_encoder::{CustomSection, Section};

pub const SECCION_SELLO: &str = "lux.sello";
pub const SECCION_NOTARIO: &str = "lux.notario";
pub const MAGIC_SELLO: &[u8] = b"LUXS\x01";
pub const ALG_ED25519_SHA256: u8 = 0x01;
pub const DOMINIO_SELLO: &[u8] = b"LUX-SELLO-V1\0";
pub const DOMINIO_SELLO_LXZ1: &[u8] = b"LUX-SELLO-LXZ1-V1\0";
pub const DOMINIO_NOTARIO: &[u8] = b"LUX-NOTARIO-V1\0";
pub const AUTOR_POR_DEFECTO: &str = "CARC3LT";
#[allow(dead_code)]
pub const CLAVE_OFICIAL_CARC3LT: &str =
    "@f9733c1a7443e00547ed7b3ba73fcdb972142c527e1300f96c2a58da78ab7f6b";
pub const CLAVE_OFICIAL_NOTARIO: &str =
    "@ba0370ad83ba1c1cea9793f891ba8caecf7e107145822c38edfde1bd4c7a624a";
pub const MAX_AUTOR_BYTES: usize = 128;

const WASM_CABECERA: &[u8; 8] = b"\0asm\x01\0\0\0";
const SECCION_PERMISOS: &str = "lux.permisos";
const SECCION_FIRMA: &str = "lux.firma";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelloVerificado {
    pub autor: String,
    pub clave_publica: [u8; TAM_CLAVE_PUB],
    pub id_firmante: String,
    pub timestamp_unix: u64,
    pub sha256_contenido: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EstadoSello {
    SinSello,
    Valido(SelloVerificado),
}

struct WasmAnalizado<'a> {
    contenido_sin_sello: Vec<u8>,
    contenido_sin_notario_ni_sello: Vec<u8>,
    payload_sello: Option<&'a [u8]>,
    payload_notario: Option<&'a [u8]>,
    payload_permisos: Option<&'a [u8]>,
}

fn validar_autor(autor: &str) -> Result<&[u8], String> {
    if autor.trim().is_empty() {
        return Err("El autor del sello no puede estar vacío".to_string());
    }
    let bytes = autor.as_bytes();
    if bytes.len() > MAX_AUTOR_BYTES {
        return Err(format!(
            "El autor del sello excede el máximo de {} bytes UTF-8 (recibidos: {})",
            MAX_AUTOR_BYTES,
            bytes.len()
        ));
    }
    Ok(bytes)
}

fn leer_u32_leb_acotado(bytes: &[u8], pos: &mut usize, limite: usize) -> Result<u32, String> {
    let mut res: u32 = 0;
    let mut shift: u32 = 0;
    for paso in 0..5 {
        if *pos >= limite {
            return Err("WASM truncado al leer entero LEB128".to_string());
        }
        let b = bytes[*pos];
        *pos += 1;
        let bits = (b & 0x7f) as u32;
        if paso == 4 && (b & 0x80 != 0 || bits > 0x0f) {
            return Err("Entero LEB128 u32 con desbordamiento".to_string());
        }
        res |= bits << shift;
        if b & 0x80 == 0 {
            return Ok(res);
        }
        shift += 7;
    }
    Err("Entero LEB128 u32 excede 5 bytes".to_string())
}

fn parsear_wasm_estricto(bytes: &[u8]) -> Result<WasmAnalizado<'_>, String> {
    if bytes.len() < WASM_CABECERA.len() || &bytes[..8] != WASM_CABECERA {
        return Err("Cabecera WASM inválida (se esperaba \\0asm\\x01\\0\\0\\0)".to_string());
    }

    let mut contenido_sin_sello = Vec::with_capacity(bytes.len());
    contenido_sin_sello.extend_from_slice(&bytes[..8]);
    let mut contenido_sin_notario_ni_sello = Vec::with_capacity(bytes.len());
    contenido_sin_notario_ni_sello.extend_from_slice(&bytes[..8]);

    let mut pos = 8usize;
    let mut payload_sello: Option<&[u8]> = None;
    let mut payload_notario: Option<&[u8]> = None;
    let mut payload_permisos: Option<&[u8]> = None;
    let mut vio_sello = false;
    let mut vio_notario = false;
    let mut vio_permisos = false;
    let mut vio_firma = false;
    let mut vio_estandar = [false; 13];

    while pos < bytes.len() {
        let sec_inicio = pos;
        let id = bytes[pos];
        pos += 1;
        if id > 12 {
            return Err(format!("ID de sección WASM inválido: 0x{:02x}", id));
        }

        let sec_len = leer_u32_leb_acotado(bytes, &mut pos, bytes.len())? as usize;
        let payload_inicio = pos;
        let sec_fin = payload_inicio
            .checked_add(sec_len)
            .ok_or_else(|| "Desbordamiento de tamaño en sección WASM".to_string())?;
        if sec_fin > bytes.len() {
            return Err("Sección WASM truncada o bytes sobrantes al final".to_string());
        }

        if id == 0 {
            let mut p = payload_inicio;
            let name_len = leer_u32_leb_acotado(bytes, &mut p, sec_fin)? as usize;
            let name_fin = p
                .checked_add(name_len)
                .ok_or_else(|| "Desbordamiento en nombre de sección custom WASM".to_string())?;
            if name_fin > sec_fin {
                return Err("Nombre de sección custom WASM truncado".to_string());
            }
            let nombre = std::str::from_utf8(&bytes[p..name_fin])
                .map_err(|_| "Nombre de sección custom WASM no es UTF-8 válido".to_string())?;

            match nombre {
                SECCION_SELLO => {
                    if vio_sello {
                        return Err(format!(
                            "Sección custom '{}' duplicada en el módulo WASM",
                            SECCION_SELLO
                        ));
                    }
                    vio_sello = true;
                    payload_sello = Some(&bytes[name_fin..sec_fin]);
                }
                SECCION_NOTARIO => {
                    if vio_notario {
                        return Err(format!(
                            "Sección custom '{}' duplicada en el módulo WASM",
                            SECCION_NOTARIO
                        ));
                    }
                    vio_notario = true;
                    payload_notario = Some(&bytes[name_fin..sec_fin]);
                    contenido_sin_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                }
                SECCION_PERMISOS => {
                    if vio_permisos {
                        return Err(format!(
                            "Sección custom '{}' duplicada en el módulo WASM",
                            SECCION_PERMISOS
                        ));
                    }
                    vio_permisos = true;
                    payload_permisos = Some(&bytes[name_fin..sec_fin]);
                    contenido_sin_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                    contenido_sin_notario_ni_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                }
                SECCION_FIRMA => {
                    if vio_firma {
                        return Err(format!(
                            "Sección custom '{}' duplicada en el módulo WASM",
                            SECCION_FIRMA
                        ));
                    }
                    vio_firma = true;
                    contenido_sin_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                    contenido_sin_notario_ni_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                }
                _ => {
                    contenido_sin_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                    contenido_sin_notario_ni_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
                }
            }
        } else {
            if vio_estandar[id as usize] {
                return Err(format!("Sección WASM estándar duplicada (id={})", id));
            }
            vio_estandar[id as usize] = true;
            contenido_sin_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
            contenido_sin_notario_ni_sello.extend_from_slice(&bytes[sec_inicio..sec_fin]);
        }

        pos = sec_fin;
    }

    Ok(WasmAnalizado {
        contenido_sin_sello,
        contenido_sin_notario_ni_sello,
        payload_sello,
        payload_notario,
        payload_permisos,
    })
}

pub(crate) fn extraer_permisos_wasm(wasm: &[u8]) -> Result<String, String> {
    let analizado = parsear_wasm_estricto(wasm)?;
    match analizado.payload_permisos {
        Some(raw) => std::str::from_utf8(raw)
            .map(|s| s.to_string())
            .map_err(|_| {
                "La sección 'lux.permisos' del binario WASM no es UTF-8 válido".to_string()
            }),
        None => Ok(String::new()),
    }
}

fn calcular_sha256(datos: &[u8]) -> [u8; 32] {
    let d = digest::digest(&digest::SHA256, datos);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

fn construir_mensaje_sello_con_dominio(
    dominio: &[u8],
    alg: u8,
    timestamp_unix: u64,
    clave_publica: &[u8; TAM_CLAVE_PUB],
    autor_bytes: &[u8],
    sha256: &[u8; 32],
) -> Vec<u8> {
    let autor_len = autor_bytes.len() as u16;
    let mut msg =
        Vec::with_capacity(dominio.len() + 1 + 8 + TAM_CLAVE_PUB + 2 + autor_bytes.len() + 32);
    msg.extend_from_slice(dominio);
    msg.push(alg);
    msg.extend_from_slice(&timestamp_unix.to_le_bytes());
    msg.extend_from_slice(clave_publica);
    msg.extend_from_slice(&autor_len.to_le_bytes());
    msg.extend_from_slice(autor_bytes);
    msg.extend_from_slice(sha256);
    msg
}

fn construir_payload_sello(
    dominio: &[u8],
    contenido_a_hashear: &[u8],
    identidad: &IdentidadLux,
    autor_bytes: &[u8],
) -> Vec<u8> {
    let sha256 = calcular_sha256(contenido_a_hashear);
    let timestamp_unix = timestamp_actual_unix();
    let clave_pub = identidad.clave_publica();
    let msg = construir_mensaje_sello_con_dominio(
        dominio,
        ALG_ED25519_SHA256,
        timestamp_unix,
        clave_pub,
        autor_bytes,
        &sha256,
    );
    let firma = identidad.firmar(&msg);

    let autor_len = autor_bytes.len() as u16;
    let mut payload = Vec::with_capacity(
        MAGIC_SELLO.len() + 1 + 8 + TAM_CLAVE_PUB + 2 + autor_bytes.len() + TAM_FIRMA,
    );
    payload.extend_from_slice(MAGIC_SELLO);
    payload.push(ALG_ED25519_SHA256);
    payload.extend_from_slice(&timestamp_unix.to_le_bytes());
    payload.extend_from_slice(clave_pub);
    payload.extend_from_slice(&autor_len.to_le_bytes());
    payload.extend_from_slice(autor_bytes);
    payload.extend_from_slice(&firma);
    payload
}

fn verificar_payload_sello(
    payload: &[u8],
    dominio: &[u8],
    etiqueta: &str,
    contenido_a_hashear: &[u8],
    clave_esperada: Option<&[u8; TAM_CLAVE_PUB]>,
) -> Result<EstadoSello, String> {
    let cabecera_min = MAGIC_SELLO.len() + 1 + 8 + TAM_CLAVE_PUB + 2;
    if payload.len() < cabecera_min + 1 + TAM_FIRMA {
        return Err(format!("Payload de sello '{}' truncado", etiqueta));
    }

    if &payload[..MAGIC_SELLO.len()] != MAGIC_SELLO {
        return Err(format!("Magic o versión inválida en sello '{}'", etiqueta));
    }
    let mut cursor = MAGIC_SELLO.len();

    let alg = payload[cursor];
    cursor += 1;
    if alg != ALG_ED25519_SHA256 {
        return Err(format!(
            "Algoritmo de firma no soportado en '{}': 0x{:02x}",
            etiqueta, alg
        ));
    }

    let mut ts_bytes = [0u8; 8];
    ts_bytes.copy_from_slice(&payload[cursor..cursor + 8]);
    let timestamp_unix = u64::from_le_bytes(ts_bytes);
    cursor += 8;

    let mut clave_publica = [0u8; TAM_CLAVE_PUB];
    clave_publica.copy_from_slice(&payload[cursor..cursor + TAM_CLAVE_PUB]);
    cursor += TAM_CLAVE_PUB;

    let mut autor_len_bytes = [0u8; 2];
    autor_len_bytes.copy_from_slice(&payload[cursor..cursor + 2]);
    let autor_len = u16::from_le_bytes(autor_len_bytes) as usize;
    cursor += 2;

    if autor_len == 0 || autor_len > MAX_AUTOR_BYTES {
        return Err(format!(
            "Longitud de autor inválida en '{}': {}",
            etiqueta, autor_len
        ));
    }

    let esperado_total = cursor
        .checked_add(autor_len)
        .and_then(|n| n.checked_add(TAM_FIRMA))
        .ok_or_else(|| format!("Desbordamiento leyendo payload de '{}'", etiqueta))?;

    if payload.len() < esperado_total {
        return Err(format!("Payload de sello '{}' truncado", etiqueta));
    }
    if payload.len() > esperado_total {
        return Err(format!("Bytes sobrantes en el payload de '{}'", etiqueta));
    }

    let autor_slice = &payload[cursor..cursor + autor_len];
    let autor = std::str::from_utf8(autor_slice)
        .map_err(|_| format!("Campo autor en '{}' no es UTF-8 válido", etiqueta))?;
    let _ = validar_autor(autor)?;
    cursor += autor_len;

    let mut firma = [0u8; TAM_FIRMA];
    firma.copy_from_slice(&payload[cursor..cursor + TAM_FIRMA]);

    if let Some(esperada) = clave_esperada {
        if &clave_publica != esperada {
            return Err(format!(
                "Firmante no confiable: el sello pertenece a @{}, pero se esperaba @{}",
                luxnet::a_hex(&clave_publica),
                luxnet::a_hex(esperada)
            ));
        }
    }

    let sha256_contenido = calcular_sha256(contenido_a_hashear);
    let msg = construir_mensaje_sello_con_dominio(
        dominio,
        alg,
        timestamp_unix,
        &clave_publica,
        autor_slice,
        &sha256_contenido,
    );

    IdentidadLux::verificar_firma(&clave_publica, &msg, &firma).map_err(|_| {
        format!(
            "Firma Ed25519 inválida en '{}': el binario fue alterado o el sello es corrupto",
            etiqueta
        )
    })?;

    Ok(EstadoSello::Valido(SelloVerificado {
        autor: autor.to_string(),
        clave_publica,
        id_firmante: format!("@{}", luxnet::a_hex(&clave_publica)),
        timestamp_unix,
        sha256_contenido,
    }))
}

fn timestamp_actual_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn firmar_wasm(wasm: &[u8], identidad: &IdentidadLux, autor: &str) -> Result<Vec<u8>, String> {
    let autor_bytes = validar_autor(autor)?;
    let analizado = parsear_wasm_estricto(wasm)?;
    let payload = construir_payload_sello(
        DOMINIO_SELLO,
        &analizado.contenido_sin_sello,
        identidad,
        autor_bytes,
    );

    let mut salida = analizado.contenido_sin_sello;
    let seccion = CustomSection {
        name: Cow::Borrowed(SECCION_SELLO),
        data: Cow::Borrowed(&payload),
    };
    seccion.append_to(&mut salida);
    Ok(salida)
}

pub fn verificar_wasm(
    wasm: &[u8],
    clave_esperada: Option<&[u8; TAM_CLAVE_PUB]>,
) -> Result<EstadoSello, String> {
    let analizado = parsear_wasm_estricto(wasm)?;
    let Some(payload) = analizado.payload_sello else {
        return Ok(EstadoSello::SinSello);
    };
    verificar_payload_sello(
        payload,
        DOMINIO_SELLO,
        SECCION_SELLO,
        &analizado.contenido_sin_sello,
        clave_esperada,
    )
}

/// Firma un contenedor `LXZ1` (WASM, Cranelift AOT o genérico) con Ed25519 + SHA-256.
/// Si el contenedor ya tenía un sello LXZ1 previo, lo reemplaza de forma idempotente.
pub fn firmar_lxz1(lxz: &[u8], identidad: &IdentidadLux, autor: &str) -> Result<Vec<u8>, String> {
    let autor_bytes = validar_autor(autor)?;
    let (base_lxz1, _) = crate::compresion::separar_sello_lxz1(lxz)?;
    let mut canonico = base_lxz1.to_vec();
    canonico[5] &= !crate::compresion::FLAG_CON_SELLO;

    let payload = construir_payload_sello(DOMINIO_SELLO_LXZ1, &canonico, identidad, autor_bytes);
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| "Payload de sello LXZ1 excede u32".to_string())?;
    if payload.len() > crate::compresion::MAX_SELLO_LXZ1_BYTES {
        return Err("Payload de sello LXZ1 excede el máximo permitido".to_string());
    }

    let mut salida = canonico;
    salida[5] |= crate::compresion::FLAG_CON_SELLO;
    salida.extend_from_slice(&payload);
    salida.extend_from_slice(&payload_len.to_le_bytes());
    salida.extend_from_slice(crate::compresion::MAGIC_TRAILER_SELLO_LXZ1);
    Ok(salida)
}

/// Verifica el sello Ed25519 + SHA-256 de un contenedor `LXZ1` antes de descomprimir su payload.
pub fn verificar_lxz1(
    lxz: &[u8],
    clave_esperada: Option<&[u8; TAM_CLAVE_PUB]>,
) -> Result<EstadoSello, String> {
    let (base_lxz1, opt_payload) = crate::compresion::separar_sello_lxz1(lxz)?;
    let Some(payload) = opt_payload else {
        return Ok(EstadoSello::SinSello);
    };
    let mut canonico = base_lxz1.to_vec();
    canonico[5] &= !crate::compresion::FLAG_CON_SELLO;
    verificar_payload_sello(
        payload,
        DOMINIO_SELLO_LXZ1,
        "LXZ1/lux.sello",
        &canonico,
        clave_esperada,
    )
}

/// Aplica el sello criptográfico de notario (`lux.notario`) sobre un módulo WASM base.
/// Permite que posteriormente un autor aplique `lux.sello` sin invalidar `lux.notario`.
#[allow(dead_code)]
pub fn notariar_wasm(
    wasm: &[u8],
    identidad: &IdentidadLux,
    etiqueta_compilador: &str,
) -> Result<Vec<u8>, String> {
    let etiqueta_bytes = validar_autor(etiqueta_compilador)?;
    let analizado = parsear_wasm_estricto(wasm)?;
    let payload = construir_payload_sello(
        DOMINIO_NOTARIO,
        &analizado.contenido_sin_notario_ni_sello,
        identidad,
        etiqueta_bytes,
    );

    let mut salida = analizado.contenido_sin_notario_ni_sello;
    let seccion = CustomSection {
        name: Cow::Borrowed(SECCION_NOTARIO),
        data: Cow::Borrowed(&payload),
    };
    seccion.append_to(&mut salida);
    Ok(salida)
}

/// Verifica el sello criptográfico del compilador oficial (`lux.notario`) en un módulo WASM.
pub fn verificar_notario_wasm(
    wasm: &[u8],
    clave_esperada: Option<&[u8; TAM_CLAVE_PUB]>,
) -> Result<EstadoSello, String> {
    let analizado = parsear_wasm_estricto(wasm)?;
    let Some(payload) = analizado.payload_notario else {
        return Ok(EstadoSello::SinSello);
    };
    verificar_payload_sello(
        payload,
        DOMINIO_NOTARIO,
        SECCION_NOTARIO,
        &analizado.contenido_sin_notario_ni_sello,
        clave_esperada,
    )
}

fn intentar_hex_clave_publica(texto: &str) -> Option<Result<[u8; TAM_CLAVE_PUB], String>> {
    let t = texto.trim();
    let hex = t.strip_prefix('@').unwrap_or(t);
    if hex.len() == TAM_CLAVE_PUB * 2 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(luxnet::desde_hex_fijo::<TAM_CLAVE_PUB>(hex))
    } else {
        None
    }
}

pub fn parsear_clave_publica(spec: &str) -> Result<[u8; TAM_CLAVE_PUB], String> {
    let s = spec.trim();
    if s.is_empty() {
        return Err("La especificación de clave pública está vacía".to_string());
    }

    if let Some(res) = intentar_hex_clave_publica(s) {
        return res;
    }

    let ruta = Path::new(s);
    if ruta.exists() {
        let bytes = fs::read(ruta)
            .map_err(|e| format!("No se pudo leer clave pública desde '{}': {}", s, e))?;
        if let Ok(texto) = std::str::from_utf8(&bytes) {
            if let Some(res) = intentar_hex_clave_publica(texto) {
                return res;
            }
        }
        if let Ok(id) = IdentidadLux::desde_pkcs8(&bytes) {
            return Ok(*id.clave_publica());
        }
        return Err(format!(
            "El archivo '{}' no contiene una clave pública @<64_hex>/<64_hex> ni una identidad PKCS#8 válida",
            s
        ));
    }

    Err(format!(
        "Clave pública inválida o archivo inexistente: '{}' (usa @<64_hex>, <64_hex> o ruta a .pub/identidad)",
        s
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_sello_lxz1_wasm_y_aot_roundtrip_manipulacion_y_refirma() {
        let id1 = IdentidadLux::generar().expect("generar identidad 1");
        let id2 = IdentidadLux::generar().expect("generar identidad 2");

        // 1. Contenedor LXZ1 de tipo AotCranelift envuelto en LXA1
        let caps = crate::ast::Capacidades {
            consola: true,
            ..Default::default()
        };
        let aot_falso = vec![0x7F, b'E', b'L', b'F', 0x02, 0x01, 0x01, 0x00, 0x90, 0xC3];
        let lxa1 = crate::compresion::envolver_lxa1(&aot_falso, &caps, true).unwrap();
        let lxz_aot = crate::compresion::comprimir_lxz1(
            &lxa1,
            crate::compresion::TipoPayloadLxz::AotCranelift,
            3,
        )
        .unwrap();

        // Sin sello -> SinSello
        assert_eq!(
            verificar_lxz1(&lxz_aot, None).unwrap(),
            EstadoSello::SinSello
        );

        // Firmar y verificar
        let firmado = firmar_lxz1(&lxz_aot, &id1, "CARC3LT").unwrap();
        match verificar_lxz1(&firmado, Some(id1.clave_publica())).unwrap() {
            EstadoSello::Valido(info) => {
                assert_eq!(info.autor, "CARC3LT");
                assert_eq!(info.clave_publica, *id1.clave_publica());
            }
            EstadoSello::SinSello => panic!("se esperaba sello válido"),
        }

        // Descompresión transparente del LXZ1 firmado
        let (cab, dec) = crate::compresion::descomprimir_lxz1(&firmado).unwrap();
        assert!(cab.con_sello);
        assert_eq!(dec, lxa1);

        // Clave pública incorrecta debe fallar
        assert!(verificar_lxz1(&firmado, Some(id2.clave_publica())).is_err());

        // Alterar cabecera (nivel Zstd en byte 6)
        let mut alt_cab = firmado.clone();
        alt_cab[6] ^= 0x01;
        assert!(verificar_lxz1(&alt_cab, None).is_err());

        // Alterar payload comprimido
        let mut alt_body = firmado.clone();
        alt_body[crate::compresion::CABECERA_LXZ1_LEN] ^= 0xFF;
        assert!(verificar_lxz1(&alt_body, None).is_err());

        // Alterar autor dentro del sello
        let mut alt_autor = firmado.clone();
        let pos_autor = buscar_subslice(&alt_autor, b"CARC3LT").expect("autor presente");
        alt_autor[pos_autor] = b'X';
        assert!(verificar_lxz1(&alt_autor, None).is_err());

        // Bytes sobrantes tras LXS1 deben rechazarse
        let mut con_basura = firmado.clone();
        con_basura.push(0x00);
        assert!(verificar_lxz1(&con_basura, None).is_err());

        // Re-firma idempotente con segunda identidad
        let refirmado = firmar_lxz1(&firmado, &id2, "CARC3LT-V2").unwrap();
        match verificar_lxz1(&refirmado, Some(id2.clave_publica())).unwrap() {
            EstadoSello::Valido(info) => assert_eq!(info.autor, "CARC3LT-V2"),
            EstadoSello::SinSello => panic!("se esperaba sello re-firmado válido"),
        }
        assert!(verificar_lxz1(&refirmado, Some(id1.clave_publica())).is_err());

        // 2. Separación de dominio: un payload firmado para WASM no puede reutilizarse en LXZ1
        let (wasm, _) = crate::compilar_fuente("pide consola\nmuestra 1\n").unwrap();
        let lxz_wasm =
            crate::compresion::comprimir_lxz1(&wasm, crate::compresion::TipoPayloadLxz::Wasm, 3)
                .unwrap();
        let payload_dominio_wasm =
            construir_payload_sello(DOMINIO_SELLO, &lxz_wasm, &id1, b"CARC3LT");
        let mut replay = lxz_wasm.clone();
        replay[5] |= crate::compresion::FLAG_CON_SELLO;
        replay.extend_from_slice(&payload_dominio_wasm);
        replay.extend_from_slice(&(payload_dominio_wasm.len() as u32).to_le_bytes());
        replay.extend_from_slice(crate::compresion::MAGIC_TRAILER_SELLO_LXZ1);
        assert!(
            verificar_lxz1(&replay, None).is_err(),
            "la separación de dominio debe rechazar replay entre WASM y LXZ1"
        );
    }

    #[test]
    fn test_notario_wasm_y_coexistencia_con_sello_autor() {
        let id_notario = IdentidadLux::generar().expect("identidad notario");
        let id_autor = IdentidadLux::generar().expect("identidad autor");
        let (wasm_base, _) = crate::compilar_fuente("pide consola\nmuestra 42\n").unwrap();

        assert_eq!(
            verificar_notario_wasm(&wasm_base, None).unwrap(),
            EstadoSello::SinSello
        );

        // 1. Notariar compilación
        let notariado = notariar_wasm(&wasm_base, &id_notario, "Lux-Oficial/5.7.0").unwrap();
        match verificar_notario_wasm(&notariado, Some(id_notario.clave_publica())).unwrap() {
            EstadoSello::Valido(info) => {
                assert_eq!(info.autor, "Lux-Oficial/5.7.0");
                assert_eq!(info.clave_publica, *id_notario.clave_publica());
            }
            EstadoSello::SinSello => panic!("se esperaba sello de notario válido"),
        }
        assert!(verificar_notario_wasm(&notariado, Some(id_autor.clave_publica())).is_err());

        // 2. Firmar después con clave de autor: ambos sellos deben validar en paralelo
        let doble = firmar_wasm(&notariado, &id_autor, "CARC3LT").unwrap();
        match verificar_notario_wasm(&doble, Some(id_notario.clave_publica())).unwrap() {
            EstadoSello::Valido(info) => assert_eq!(info.autor, "Lux-Oficial/5.7.0"),
            EstadoSello::SinSello => panic!("lux.notario debe seguir válido tras firmar_wasm"),
        }
        match verificar_wasm(&doble, Some(id_autor.clave_publica())).unwrap() {
            EstadoSello::Valido(info) => assert_eq!(info.autor, "CARC3LT"),
            EstadoSello::SinSello => panic!("lux.sello debe ser válido"),
        }

        // 3. Alterar lux.firma invalida ambos sellos
        let mut alterado = doble.clone();
        let pos_firma = buscar_subslice(&alterado, b"CARC3LT").expect("lux.firma presente");
        alterado[pos_firma] = b'X';
        assert!(verificar_notario_wasm(&alterado, None).is_err());
        assert!(verificar_wasm(&alterado, None).is_err());

        // 4. Separación de dominio: un payload de lux.sello no valida como lux.notario
        let payload_sello_puro =
            construir_payload_sello(DOMINIO_SELLO, &wasm_base, &id_notario, b"Lux-Oficial/5.7.0");
        let mut replay = wasm_base.clone();
        CustomSection {
            name: Cow::Borrowed(SECCION_NOTARIO),
            data: Cow::Borrowed(&payload_sello_puro),
        }
        .append_to(&mut replay);
        assert!(verificar_notario_wasm(&replay, None).is_err());
    }

    fn buscar_subslice(pajar: &[u8], aguja: &[u8]) -> Option<usize> {
        pajar.windows(aguja.len()).position(|w| w == aguja)
    }

    fn encontrar_payload_seccion(
        wasm: &[u8],
        id_objetivo: u8,
        nombre_custom: Option<&str>,
    ) -> (usize, usize) {
        let mut pos = 8usize;
        while pos < wasm.len() {
            let id = wasm[pos];
            pos += 1;
            let len = leer_u32_leb_acotado(wasm, &mut pos, wasm.len()).unwrap() as usize;
            let inicio = pos;
            let fin = inicio + len;
            if id == id_objetivo {
                if let Some(esperado) = nombre_custom {
                    let mut p = inicio;
                    let nlen = leer_u32_leb_acotado(wasm, &mut p, fin).unwrap() as usize;
                    let nfin = p + nlen;
                    let nombre = std::str::from_utf8(&wasm[p..nfin]).unwrap();
                    if nombre == esperado {
                        return (nfin, fin);
                    }
                } else {
                    return (inicio, fin);
                }
            }
            pos = fin;
        }
        panic!(
            "No se encontró la sección solicitada (id={}, custom={:?})",
            id_objetivo, nombre_custom
        );
    }

    fn extraer_seccion_cruda(wasm: &[u8], nombre_custom: &str) -> Vec<u8> {
        let mut pos = 8usize;
        while pos < wasm.len() {
            let sec_inicio = pos;
            let id = wasm[pos];
            pos += 1;
            let len = leer_u32_leb_acotado(wasm, &mut pos, wasm.len()).unwrap() as usize;
            let fin = pos + len;
            if id == 0 {
                let mut p = pos;
                let nlen = leer_u32_leb_acotado(wasm, &mut p, fin).unwrap() as usize;
                let nombre = std::str::from_utf8(&wasm[p..p + nlen]).unwrap();
                if nombre == nombre_custom {
                    return wasm[sec_inicio..fin].to_vec();
                }
            }
            pos = fin;
        }
        panic!("No se encontró la sección custom '{}'", nombre_custom);
    }

    fn contar_secciones_custom(wasm: &[u8], nombre_custom: &str) -> usize {
        let mut pos = 8usize;
        let mut cuenta = 0usize;
        while pos < wasm.len() {
            let id = wasm[pos];
            pos += 1;
            let len = leer_u32_leb_acotado(wasm, &mut pos, wasm.len()).unwrap() as usize;
            let fin = pos + len;
            if id == 0 {
                let mut p = pos;
                let nlen = leer_u32_leb_acotado(wasm, &mut p, fin).unwrap() as usize;
                let nombre = std::str::from_utf8(&wasm[p..p + nlen]).unwrap();
                if nombre == nombre_custom {
                    cuenta += 1;
                }
            }
            pos = fin;
        }
        cuenta
    }

    fn compilar_programa_ejemplo() -> Vec<u8> {
        let codigo = r#"
            pide consola
            funcion calcular(x: entero) -> entero {
                retorna x * 2 + 1
            }
            muestra "res=" + a_texto(calcular(20))
        "#;
        let (wasm, _) = crate::compilar_fuente(codigo).expect("debe compilar programa de prueba");
        wasm
    }

    #[test]
    fn firma_y_verificacion_ed25519_completa() {
        let wasm = compilar_programa_ejemplo();
        assert_eq!(
            verificar_wasm(&wasm, None).expect("sin sello debe parsear"),
            EstadoSello::SinSello
        );

        let id1 = IdentidadLux::generar().expect("id1");
        let id2 = IdentidadLux::generar().expect("id2");

        let firmado = firmar_wasm(&wasm, &id1, AUTOR_POR_DEFECTO).expect("debe firmar");
        let sha_original = calcular_sha256(&wasm);

        match verificar_wasm(&firmado, None).expect("verificación sin clave esperada") {
            EstadoSello::Valido(info) => {
                assert_eq!(info.autor, AUTOR_POR_DEFECTO);
                assert_eq!(&info.clave_publica, id1.clave_publica());
                assert_eq!(info.id_firmante, id1.id());
                assert_eq!(info.sha256_contenido, sha_original);
            }
            EstadoSello::SinSello => panic!("debería tener sello válido"),
        }

        assert!(verificar_wasm(&firmado, Some(id1.clave_publica())).is_ok());

        let err = verificar_wasm(&firmado, Some(id2.clave_publica()))
            .expect_err("debe rechazar clave esperada distinta");
        assert!(
            err.contains("Firmante no confiable"),
            "error inesperado: {}",
            err
        );
    }

    #[test]
    fn valida_restricciones_autor_y_refirma_sin_duplicados() {
        let wasm = compilar_programa_ejemplo();
        let id1 = IdentidadLux::generar().expect("id1");
        let id2 = IdentidadLux::generar().expect("id2");

        assert!(firmar_wasm(&wasm, &id1, "").is_err());
        assert!(firmar_wasm(&wasm, &id1, "   ").is_err());
        let muy_largo = "a".repeat(MAX_AUTOR_BYTES + 1);
        assert!(firmar_wasm(&wasm, &id1, &muy_largo).is_err());

        let exacto = "b".repeat(MAX_AUTOR_BYTES);
        let firmado1 = firmar_wasm(&wasm, &id1, &exacto).expect("autor de 128 bytes válido");
        assert_eq!(contar_secciones_custom(&firmado1, SECCION_SELLO), 1);

        let firmado2 = firmar_wasm(&firmado1, &id2, "SegundoAutor").expect("re-firma");
        assert_eq!(
            contar_secciones_custom(&firmado2, SECCION_SELLO),
            1,
            "re-firmar no debe duplicar lux.sello"
        );

        match verificar_wasm(&firmado2, Some(id2.clave_publica())).expect("sello2 válido") {
            EstadoSello::Valido(info) => {
                assert_eq!(info.autor, "SegundoAutor");
                assert_eq!(info.id_firmante, id2.id());
                assert_eq!(info.sha256_contenido, calcular_sha256(&wasm));
            }
            EstadoSello::SinSello => panic!("faltó sello tras re-firma"),
        }
        assert!(verificar_wasm(&firmado2, Some(id1.clave_publica())).is_err());
    }

    #[test]
    fn bateria_ofensiva_rechaza_toda_manipulacion() {
        let wasm = compilar_programa_ejemplo();
        let id = IdentidadLux::generar().expect("id");
        let firmado = firmar_wasm(&wasm, &id, "CARC3LT").expect("debe firmar");

        // 1. Alterar 1 bit en la sección de código del .wasm
        {
            let mut mutado = firmado.clone();
            let (ini, fin) = encontrar_payload_seccion(&mutado, 10, None);
            assert!(fin > ini + 2);
            mutado[ini + 2] ^= 0x01;
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "1. debió fallar al alterar 1 bit en Code"
            );
        }

        // 2. Alterar el contenido de lux.permisos
        {
            let mut mutado = firmado.clone();
            let (ini, fin) = encontrar_payload_seccion(&mutado, 0, Some(SECCION_PERMISOS));
            assert!(fin > ini);
            mutado[ini] ^= 0x01;
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "2. debió fallar al alterar lux.permisos"
            );
        }

        // 3. Alterar lux.firma (CARC3LT)
        {
            let mut mutado = firmado.clone();
            let (ini, fin) = encontrar_payload_seccion(&mutado, 0, Some(SECCION_FIRMA));
            assert!(fin > ini);
            mutado[ini] = b'X';
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "3. debió fallar al alterar lux.firma"
            );
        }

        // 4. Alterar el campo autor dentro de lux.sello
        {
            let mut mutado = firmado.clone();
            let off_magic = buscar_subslice(&mutado, MAGIC_SELLO).expect("magic lux.sello");
            let off_autor = off_magic + MAGIC_SELLO.len() + 1 + 8 + TAM_CLAVE_PUB + 2;
            mutado[off_autor] ^= 0x01;
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "4. debió fallar al alterar autor en lux.sello"
            );
        }

        // 5. Alterar el timestamp dentro de lux.sello
        {
            let mut mutado = firmado.clone();
            let off_magic = buscar_subslice(&mutado, MAGIC_SELLO).expect("magic lux.sello");
            let off_ts = off_magic + MAGIC_SELLO.len() + 1;
            mutado[off_ts] ^= 0x01;
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "5. debió fallar al alterar timestamp en lux.sello"
            );
        }

        // 6. Añadir una custom section extra al final tras firmar
        {
            let mut mutado = firmado.clone();
            CustomSection {
                name: Cow::Borrowed("lux.extra"),
                data: Cow::Borrowed(b"inyectado"),
            }
            .append_to(&mut mutado);
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "6. debió fallar al añadir custom section extra"
            );
        }

        // 7. Añadir bytes basura al final del archivo
        {
            let mut mutado = firmado.clone();
            mutado.extend_from_slice(b"\xde\xad\xbe\xef");
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "7a. debió fallar con bytes basura al final"
            );
            let mut mutado_uno = firmado.clone();
            mutado_uno.push(0x00);
            assert!(
                verificar_wasm(&mutado_uno, None).is_err(),
                "7b. debió fallar con 1 byte sobrante al final"
            );
        }

        // 8. Inyectar una segunda sección lux.sello duplicada
        {
            let mut mutado = firmado.clone();
            let sec_sello = extraer_seccion_cruda(&firmado, SECCION_SELLO);
            mutado.extend_from_slice(&sec_sello);
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "8. debió fallar con lux.sello duplicada"
            );
        }

        // 9. Inyectar una segunda sección lux.permisos duplicada
        {
            let mut mutado = firmado.clone();
            CustomSection {
                name: Cow::Borrowed(SECCION_PERMISOS),
                data: Cow::Borrowed(b"consola"),
            }
            .append_to(&mut mutado);
            assert!(
                verificar_wasm(&mutado, None).is_err(),
                "9. debió fallar con lux.permisos duplicada"
            );
        }

        // 10. Truncar el payload de lux.sello (tanto archivo truncado como sección recodificada)
        {
            let mut mutado_archivo = firmado.clone();
            mutado_archivo.truncate(mutado_archivo.len() - 10);
            assert!(
                verificar_wasm(&mutado_archivo, None).is_err(),
                "10a. debió fallar al truncar archivo en lux.sello"
            );

            let (ini, fin) = encontrar_payload_seccion(&firmado, 0, Some(SECCION_SELLO));
            let payload_truncado = &firmado[ini..fin - 8];
            let mut mutado_sec = wasm.clone();
            CustomSection {
                name: Cow::Borrowed(SECCION_SELLO),
                data: Cow::Borrowed(payload_truncado),
            }
            .append_to(&mut mutado_sec);
            assert!(
                verificar_wasm(&mutado_sec, None).is_err(),
                "10b. debió fallar al truncar el payload de lux.sello"
            );
        }
    }

    #[test]
    fn parsear_clave_publica_acepta_todos_los_formatos() {
        let id = IdentidadLux::generar().expect("id");
        let esperada = *id.clave_publica();
        let hex_puro = luxnet::a_hex(&esperada);
        let con_arroba = format!("@{}", hex_puro);

        assert_eq!(parsear_clave_publica(&con_arroba).unwrap(), esperada);
        assert_eq!(parsear_clave_publica(&hex_puro).unwrap(), esperada);
        assert_eq!(
            parsear_clave_publica(&hex_puro.to_ascii_uppercase()).unwrap(),
            esperada
        );

        let dir = env::temp_dir().join(format!("lux_sello_pub_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("crear dir temporal");

        let pub_arroba = dir.join("clave_arroba.pub");
        fs::write(&pub_arroba, format!("{}\n", con_arroba)).expect("escribir .pub con @");
        assert_eq!(
            parsear_clave_publica(pub_arroba.to_str().unwrap()).unwrap(),
            esperada
        );

        let pub_hex = dir.join("clave_hex.pub");
        fs::write(&pub_hex, format!("  {}  \r\n", hex_puro)).expect("escribir .pub hex");
        assert_eq!(
            parsear_clave_publica(pub_hex.to_str().unwrap()).unwrap(),
            esperada
        );

        let pkcs8_ruta = dir.join("identidad.key");
        id.guardar_en_archivo(&pkcs8_ruta).expect("guardar pkcs8");
        assert_eq!(
            parsear_clave_publica(pkcs8_ruta.to_str().unwrap()).unwrap(),
            esperada
        );

        let basura = dir.join("invalida.pub");
        fs::write(&basura, b"no-es-clave").expect("escribir basura");
        assert!(parsear_clave_publica(basura.to_str().unwrap()).is_err());
        assert!(parsear_clave_publica("").is_err());
        assert!(parsear_clave_publica("@abcd").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
