use crate::cripto;
use std::io::{Cursor, Read, Write};

pub const MAGIC_LXZ1: &[u8; 4] = b"LXZ1";
pub const CABECERA_LXZ1_LEN: usize = 48;
#[allow(dead_code)]
pub const NIVEL_ZSTD_DEFECTO: i32 = 3;
#[allow(dead_code)]
pub const NIVEL_ZSTD_MAX: i32 = 19;
pub const MAX_TAMANO_LXZ1: u64 = 128 * 1024 * 1024;
pub const FLAG_CON_DICCIONARIO: u8 = 0x01;
pub const FLAG_CON_SELLO: u8 = 0x02;
pub const MAGIC_TRAILER_SELLO_LXZ1: &[u8; 4] = b"LXS1";
pub const TAM_TRAILER_FIJO_LXZ1: usize = 8;
pub const MAX_SELLO_LXZ1_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TipoPayloadLxz {
    Wasm = 1,
    #[allow(dead_code)]
    AotCranelift = 2,
    #[allow(dead_code)]
    Generico = 3,
}

impl TipoPayloadLxz {
    fn desde_byte(b: u8) -> Result<Self, String> {
        match b {
            1 => Ok(Self::Wasm),
            2 => Ok(Self::AotCranelift),
            3 => Ok(Self::Generico),
            otro => Err(format!("Tipo de payload LXZ1 desconocido: {}", otro)),
        }
    }

    pub fn como_str(self) -> &'static str {
        match self {
            Self::Wasm => "wasm",
            Self::AotCranelift => "aot_cranelift",
            Self::Generico => "generico",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CabeceraLxz1 {
    pub tipo: TipoPayloadLxz,
    pub con_diccionario: bool,
    pub con_sello: bool,
    pub nivel: u8,
    pub tamano_original: u64,
    pub sha256: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EstadisticasCompresion {
    pub bytes_originales: usize,
    pub bytes_comprimidos: usize,
    pub ahorro_porcentaje: f64,
}

impl EstadisticasCompresion {
    pub fn calcular(bytes_originales: usize, bytes_comprimidos: usize) -> Self {
        let ahorro_porcentaje = if bytes_originales == 0 {
            0.0
        } else {
            (1.0 - (bytes_comprimidos as f64 / bytes_originales as f64)) * 100.0
        };
        Self {
            bytes_originales,
            bytes_comprimidos,
            ahorro_porcentaje,
        }
    }
}

fn sha256_bytes(datos: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, datos);
    let mut salida = [0u8; 32];
    salida.copy_from_slice(digest.as_ref());
    salida
}

fn normalizar_nivel(nivel: i32) -> i32 {
    nivel.clamp(1, NIVEL_ZSTD_MAX)
}

pub fn es_lxz1(datos: &[u8]) -> bool {
    datos.len() >= CABECERA_LXZ1_LEN && &datos[0..4] == MAGIC_LXZ1
}

pub fn leer_cabecera_lxz1(datos: &[u8]) -> Result<CabeceraLxz1, String> {
    if datos.len() < CABECERA_LXZ1_LEN {
        return Err("Contenedor LXZ1 truncado: menor a 48 bytes".to_string());
    }
    if &datos[0..4] != MAGIC_LXZ1 {
        return Err("Cabecera inválida: no comienza con mágico LXZ1".to_string());
    }
    let tipo = TipoPayloadLxz::desde_byte(datos[4])?;
    let flags = datos[5];
    let con_diccionario = (flags & FLAG_CON_DICCIONARIO) != 0;
    let con_sello = (flags & FLAG_CON_SELLO) != 0;
    let nivel = datos[6];

    let mut len_arr = [0u8; 8];
    len_arr.copy_from_slice(&datos[8..16]);
    let tamano_original = u64::from_le_bytes(len_arr);
    if tamano_original > MAX_TAMANO_LXZ1 {
        return Err(format!(
            "Tamaño declarado en LXZ1 ({} bytes) excede el límite seguro ({} bytes)",
            tamano_original, MAX_TAMANO_LXZ1
        ));
    }

    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(&datos[16..48]);

    Ok(CabeceraLxz1 {
        tipo,
        con_diccionario,
        con_sello,
        nivel,
        tamano_original,
        sha256,
    })
}

/// Separa un contenedor `LXZ1` en `(contenedor_sin_trailer, Some(payload_sello))` si `FLAG_CON_SELLO` está activo.
pub fn separar_sello_lxz1(contenedor: &[u8]) -> Result<(&[u8], Option<&[u8]>), String> {
    let cab = leer_cabecera_lxz1(contenedor)?;
    if !cab.con_sello {
        return Ok((contenedor, None));
    }
    let min_len = CABECERA_LXZ1_LEN + TAM_TRAILER_FIJO_LXZ1;
    if contenedor.len() < min_len {
        return Err("Contenedor LXZ1 sellado truncado: falta bloque de firma".to_string());
    }
    let total = contenedor.len();
    if &contenedor[total - 4..total] != MAGIC_TRAILER_SELLO_LXZ1 {
        return Err(
            "Contenedor LXZ1 sellado inválido: marcador final 'LXS1' ausente o alterado"
                .to_string(),
        );
    }
    let mut len_bytes = [0u8; 4];
    len_bytes.copy_from_slice(&contenedor[total - TAM_TRAILER_FIJO_LXZ1..total - 4]);
    let sello_len = u32::from_le_bytes(len_bytes) as usize;
    if sello_len == 0 || sello_len > MAX_SELLO_LXZ1_BYTES {
        return Err(format!(
            "Longitud de sello LXZ1 inválida: {} bytes",
            sello_len
        ));
    }
    let fin_sello = total - TAM_TRAILER_FIJO_LXZ1;
    let inicio_sello = fin_sello.checked_sub(sello_len).ok_or_else(|| {
        "Contenedor LXZ1 sellado truncado: longitud de sello excede el archivo".to_string()
    })?;
    if inicio_sello < CABECERA_LXZ1_LEN {
        return Err(
            "Contenedor LXZ1 sellado inválido: el sello invade la cabecera LXZ1".to_string(),
        );
    }
    Ok((
        &contenedor[..inicio_sello],
        Some(&contenedor[inicio_sello..fin_sello]),
    ))
}

fn escribir_cabecera(
    tipo: TipoPayloadLxz,
    con_diccionario: bool,
    nivel: i32,
    tamano_original: u64,
    sha256: &[u8; 32],
) -> [u8; CABECERA_LXZ1_LEN] {
    let mut cab = [0u8; CABECERA_LXZ1_LEN];
    cab[0..4].copy_from_slice(MAGIC_LXZ1);
    cab[4] = tipo as u8;
    cab[5] = if con_diccionario {
        FLAG_CON_DICCIONARIO
    } else {
        0
    };
    cab[6] = nivel as u8;
    cab[7] = 0;
    cab[8..16].copy_from_slice(&tamano_original.to_le_bytes());
    cab[16..48].copy_from_slice(sha256);
    cab
}

fn comprimir_interno(
    datos: &[u8],
    tipo: TipoPayloadLxz,
    nivel: i32,
    diccionario: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let tamano_u64 = datos.len() as u64;
    if tamano_u64 > MAX_TAMANO_LXZ1 {
        return Err(format!(
            "Payload demasiado grande para LXZ1 ({} bytes > {} bytes)",
            tamano_u64, MAX_TAMANO_LXZ1
        ));
    }
    let nivel_ok = normalizar_nivel(nivel);
    let sha = sha256_bytes(datos);
    let cab = escribir_cabecera(tipo, diccionario.is_some(), nivel_ok, tamano_u64, &sha);

    let mut salida = Vec::with_capacity(CABECERA_LXZ1_LEN + datos.len() / 2);
    salida.extend_from_slice(&cab);

    let mut encoder = match diccionario {
        Some(dict) => zstd::stream::write::Encoder::with_dictionary(salida, nivel_ok, dict)
            .map_err(|e| format!("Error inicializando compresor Zstd con diccionario: {}", e))?,
        None => zstd::stream::write::Encoder::new(salida, nivel_ok)
            .map_err(|e| format!("Error inicializando compresor Zstd: {}", e))?,
    };
    encoder
        .write_all(datos)
        .map_err(|e| format!("Error comprimiendo payload Zstd: {}", e))?;
    encoder
        .finish()
        .map_err(|e| format!("Error cerrando flujo Zstd: {}", e))
}

pub fn comprimir_lxz1(datos: &[u8], tipo: TipoPayloadLxz, nivel: i32) -> Result<Vec<u8>, String> {
    comprimir_interno(datos, tipo, nivel, None)
}

#[allow(dead_code)]
pub fn comprimir_lxz1_con_diccionario(
    datos: &[u8],
    tipo: TipoPayloadLxz,
    nivel: i32,
    diccionario: &[u8],
) -> Result<Vec<u8>, String> {
    comprimir_interno(datos, tipo, nivel, Some(diccionario))
}

pub fn descomprimir_lxz1_con_diccionario(
    contenedor: &[u8],
    diccionario: Option<&[u8]>,
) -> Result<(CabeceraLxz1, Vec<u8>), String> {
    let cab = leer_cabecera_lxz1(contenedor)?;
    if cab.con_diccionario && diccionario.is_none() {
        return Err(
            "El contenedor LXZ1 requiere un diccionario Zstd para descomprimirse".to_string(),
        );
    }

    let (base_lxz1, _) = separar_sello_lxz1(contenedor)?;
    let cuerpo = &base_lxz1[CABECERA_LXZ1_LEN..];
    let cursor = Cursor::new(cuerpo);
    let limite_lectura = cab
        .tamano_original
        .checked_add(1)
        .ok_or_else(|| "Desbordamiento verificando tamaño de salida LXZ1".to_string())?;
    let capacidad_inicial = usize::try_from(cab.tamano_original)
        .unwrap_or(0)
        .min(8 * 1024 * 1024);
    let mut salida = Vec::with_capacity(capacidad_inicial);

    match (cab.con_diccionario, diccionario) {
        (true, Some(dict)) => {
            let decoder = zstd::stream::read::Decoder::with_dictionary(cursor, dict)
                .map_err(|e| format!("Error abriendo decodificador Zstd con diccionario: {}", e))?;
            decoder
                .take(limite_lectura)
                .read_to_end(&mut salida)
                .map_err(|e| format!("Error descomprimiendo flujo Zstd: {}", e))?;
        }
        _ => {
            let decoder = zstd::stream::read::Decoder::with_buffer(cursor)
                .map_err(|e| format!("Error abriendo decodificador Zstd: {}", e))?;
            decoder
                .take(limite_lectura)
                .read_to_end(&mut salida)
                .map_err(|e| format!("Error descomprimiendo flujo Zstd: {}", e))?;
        }
    }

    if salida.len() as u64 != cab.tamano_original {
        return Err(format!(
            "Integridad LXZ1 comprometida: tamaño descomprimido ({}) difiere del declarado ({})",
            salida.len(),
            cab.tamano_original
        ));
    }

    let sha_real = sha256_bytes(&salida);
    if !cripto::comparar_constante(&sha_real, &cab.sha256) {
        return Err("Integridad LXZ1 comprometida: verificación SHA-256 fallida".to_string());
    }

    Ok((cab, salida))
}

pub fn descomprimir_lxz1(contenedor: &[u8]) -> Result<(CabeceraLxz1, Vec<u8>), String> {
    descomprimir_lxz1_con_diccionario(contenedor, None)
}

/// Si `datos` es un contenedor `LXZ1` de tipo `Wasm`, lo descomprime y valida su SHA-256.
/// Si ya es un módulo WebAssembly crudo (`\0asm`), lo devuelve intacto.
pub fn descomprimir_wasm_si_lxz1(datos: &[u8]) -> Result<Vec<u8>, String> {
    if es_lxz1(datos) {
        let (cab, wasm) = descomprimir_lxz1(datos)?;
        if cab.tipo != TipoPayloadLxz::Wasm {
            return Err(format!(
                "Se esperaba payload LXZ1 de tipo Wasm, pero contiene {:?}",
                cab.tipo
            ));
        }
        if wasm.len() < 8 || &wasm[0..4] != b"\0asm" {
            return Err(
                "El payload descomprimido de LXZ1 no es un módulo WebAssembly válido (\\0asm)"
                    .to_string(),
            );
        }
        return Ok(wasm);
    }
    if datos.len() < 8 || &datos[0..4] != b"\0asm" {
        return Err("Los datos no corresponden ni a LXZ1 ni a WebAssembly (\\0asm)".to_string());
    }
    Ok(datos.to_vec())
}

#[allow(dead_code)]
pub fn entrenar_diccionario_zstd(
    muestras: &[&[u8]],
    max_bytes_dict: usize,
) -> Result<Vec<u8>, String> {
    if muestras.is_empty() {
        return Err(
            "Se requiere al menos una muestra para entrenar el diccionario Zstd".to_string(),
        );
    }
    zstd::dict::from_samples(muestras, max_bytes_dict.max(256))
        .map_err(|e| format!("Error entrenando diccionario Zstd: {}", e))
}

pub const MAGIC_LXA1: &[u8; 4] = b"LXA1";
pub const CABECERA_LXA1_LEN: usize = 12;
const FLAG_LXA1_CONSUME_FUEL: u8 = 0x01;
const MAX_CAPS_LXA1: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SobreLxa1<'a> {
    pub caps: crate::ast::Capacidades,
    pub consume_fuel: bool,
    pub aot_bytes: &'a [u8],
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadatosAotLxz1 {
    pub cabecera: CabeceraLxz1,
    pub caps: crate::ast::Capacidades,
    pub consume_fuel: bool,
    pub aot_bytes: usize,
    pub tamano_descomprimido: usize,
}

#[allow(dead_code)]
pub fn envolver_lxa1(
    aot_bytes: &[u8],
    caps: &crate::ast::Capacidades,
    consume_fuel: bool,
) -> Result<Vec<u8>, String> {
    let permisos_str = caps.serializar_permisos();
    let permisos_bytes = permisos_str.as_bytes();
    if permisos_bytes.len() > MAX_CAPS_LXA1 {
        return Err("Metadatos de capacidades exceden el límite permitido en LXA1".to_string());
    }
    let caps_len = u32::try_from(permisos_bytes.len())
        .map_err(|_| "Longitud de capacidades excede u32 en LXA1".to_string())?;

    let mut salida = Vec::with_capacity(CABECERA_LXA1_LEN + permisos_bytes.len() + aot_bytes.len());
    salida.extend_from_slice(MAGIC_LXA1);
    salida.push(if consume_fuel {
        FLAG_LXA1_CONSUME_FUEL
    } else {
        0
    });
    salida.extend_from_slice(&[0u8; 3]);
    salida.extend_from_slice(&caps_len.to_le_bytes());
    salida.extend_from_slice(permisos_bytes);
    salida.extend_from_slice(aot_bytes);
    Ok(salida)
}

pub fn desenvolver_lxa1(datos: &[u8]) -> Result<Option<SobreLxa1<'_>>, String> {
    if datos.len() < CABECERA_LXA1_LEN || &datos[0..4] != MAGIC_LXA1 {
        return Ok(None);
    }
    let flags = datos[4];
    let consume_fuel = (flags & FLAG_LXA1_CONSUME_FUEL) != 0;
    let mut len_arr = [0u8; 4];
    len_arr.copy_from_slice(&datos[8..12]);
    let caps_len = u32::from_le_bytes(len_arr) as usize;
    if caps_len > MAX_CAPS_LXA1 {
        return Err(
            "Cabecera LXA1 inválida: metadatos de capacidades exceden el máximo".to_string(),
        );
    }
    let inicio_aot = CABECERA_LXA1_LEN
        .checked_add(caps_len)
        .ok_or_else(|| "Desbordamiento leyendo cabecera LXA1".to_string())?;
    if inicio_aot > datos.len() {
        return Err("Contenedor LXA1 truncado: permisos incompletos".to_string());
    }
    let permisos_str = std::str::from_utf8(&datos[CABECERA_LXA1_LEN..inicio_aot])
        .map_err(|_| "Cabecera LXA1 inválida: permisos UTF-8 corruptos".to_string())?;
    let caps = crate::ast::Capacidades::desde_permisos(Some(permisos_str));
    Ok(Some(SobreLxa1 {
        caps,
        consume_fuel,
        aot_bytes: &datos[inicio_aot..],
    }))
}

#[allow(dead_code)]
pub fn inspeccionar_aot_lxz1(contenedor: &[u8]) -> Result<MetadatosAotLxz1, String> {
    let (cabecera, datos) = descomprimir_lxz1(contenedor)?;
    if cabecera.tipo != TipoPayloadLxz::AotCranelift {
        return Err(format!(
            "Se esperaba artefacto LXZ1 de tipo AotCranelift, pero contiene {:?}",
            cabecera.tipo
        ));
    }
    match desenvolver_lxa1(&datos)? {
        Some(sobre) => Ok(MetadatosAotLxz1 {
            cabecera,
            caps: sobre.caps,
            consume_fuel: sobre.consume_fuel,
            aot_bytes: sobre.aot_bytes.len(),
            tamano_descomprimido: datos.len(),
        }),
        None => Err(
            "El artefacto Cranelift AOT no contiene metadatos de capacidades LXA1 verificables"
                .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compilar_fuente;

    #[test]
    fn test_lxz1_roundtrip_wasm_y_ratio_real() {
        let codigo = r#"
pide consola
funcion acumular(n: entero) -> entero {
    sea total = 0
    para i en 1..=n {
        total += i * 3 + 1
    }
    retorna total
}
sea r1 = acumular(50)
sea r2 = acumular(100)
muestra r1 + r2
"#;
        let (wasm, _) = compilar_fuente(codigo).expect("debe compilar Lux a WASM");
        let comprimido = comprimir_lxz1(&wasm, TipoPayloadLxz::Wasm, NIVEL_ZSTD_DEFECTO)
            .expect("debe comprimir con Zstd");
        let stats = EstadisticasCompresion::calcular(wasm.len(), comprimido.len());
        println!(
            "[Zstd nivel {}] WASM {} B -> LXZ1 {} B (ahorro {:.1}%)",
            NIVEL_ZSTD_DEFECTO,
            stats.bytes_originales,
            stats.bytes_comprimidos,
            stats.ahorro_porcentaje
        );

        assert!(es_lxz1(&comprimido));
        assert!(
            comprimido.len() < wasm.len(),
            "LXZ1 ({}) debe ser más pequeño que el WASM original ({})",
            comprimido.len(),
            wasm.len()
        );

        let (cab, recuperado) = descomprimir_lxz1(&comprimido).expect("debe descomprimir");
        assert_eq!(cab.tipo, TipoPayloadLxz::Wasm);
        assert!(!cab.con_diccionario);
        assert_eq!(cab.tamano_original as usize, wasm.len());
        assert_eq!(recuperado, wasm);

        // Transparente tanto para LXZ1 como para \0asm crudo
        assert_eq!(descomprimir_wasm_si_lxz1(&comprimido).unwrap(), wasm);
        assert_eq!(descomprimir_wasm_si_lxz1(&wasm).unwrap(), wasm);
    }

    #[test]
    fn test_lxz1_detecta_corrupcion_y_tamano_falso() {
        let (wasm, _) = compilar_fuente("pide consola\nmuestra \"hola\"\n").unwrap();
        let mut comp = comprimir_lxz1(&wasm, TipoPayloadLxz::Wasm, 6).unwrap();

        // Alterar 1 byte del SHA-256
        comp[20] ^= 0xFF;
        let err = descomprimir_lxz1(&comp).unwrap_err();
        assert!(err.contains("SHA-256"), "{}", err);
        comp[20] ^= 0xFF;

        // Declarar tamaño menor al real (simulación zip-bomb / discrepancia)
        let mut tam_falso = comp.clone();
        let menos = (wasm.len() as u64).saturating_sub(10);
        tam_falso[8..16].copy_from_slice(&menos.to_le_bytes());
        let err_tam = descomprimir_lxz1(&tam_falso).unwrap_err();
        assert!(err_tam.contains("tamaño descomprimido"), "{}", err_tam);

        // Declarar tamaño sobre el límite máximo seguro
        let mut tam_gigante = comp.clone();
        tam_gigante[8..16].copy_from_slice(&(MAX_TAMANO_LXZ1 + 1).to_le_bytes());
        let err_lim = descomprimir_lxz1(&tam_gigante).unwrap_err();
        assert!(err_lim.contains("límite seguro"), "{}", err_lim);
    }

    #[test]
    fn test_lxz1_diccionario_entrenado_en_wasm_lux() {
        let mut corpus: Vec<Vec<u8>> = Vec::new();
        for i in 0..14 {
            let fuente = format!(
                "pide consola\nfuncion calc_{i}(n: entero) -> entero {{ sea s = 0\npara k en 1..=10 {{ s += k * ({i} + 1) }}\nretorna s }}\nmuestra calc_{i}(5)\n"
            );
            let (wasm, _) = compilar_fuente(&fuente).expect("debe compilar muestra");
            corpus.push(wasm);
        }
        let refs: Vec<&[u8]> = corpus.iter().map(Vec::as_slice).collect();
        let dict = entrenar_diccionario_zstd(&refs, 4096).expect("debe entrenar diccionario");
        assert!(!dict.is_empty());

        let objetivo = &corpus[0];
        let sin_dict = comprimir_lxz1(objetivo, TipoPayloadLxz::Wasm, 9).unwrap();
        let con_dict =
            comprimir_lxz1_con_diccionario(objetivo, TipoPayloadLxz::Wasm, 9, &dict).unwrap();
        println!(
            "[Zstd+Dict nivel 9] WASM {} B -> sin dict {} B | con dict {} B",
            objetivo.len(),
            sin_dict.len(),
            con_dict.len()
        );

        let err_sin = descomprimir_lxz1(&con_dict).unwrap_err();
        assert!(err_sin.contains("diccionario"), "{}", err_sin);

        let (cab, dec) =
            descomprimir_lxz1_con_diccionario(&con_dict, Some(&dict)).expect("debe descomprimir");
        assert!(cab.con_diccionario);
        assert_eq!(dec, *objetivo);
    }
}
