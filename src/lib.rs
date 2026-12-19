//! Biblioteca del núcleo compilador puro de Lux (compatible con `wasm32-unknown-unknown`).
//!
//! Activa la feature `playground` con `--no-default-features` para compilar código `.lux`
//! a WebAssembly e inspeccionar sus capacidades sin dependencias del sistema operativo.

#![cfg_attr(feature = "playground", allow(dead_code))]

#[cfg(feature = "playground")]
pub mod ast;
#[cfg(feature = "playground")]
pub mod codegen;
#[cfg(feature = "playground")]
pub mod diagnostico;
#[cfg(feature = "playground")]
pub mod optimizador;
#[cfg(feature = "playground")]
pub mod parser;
#[cfg(feature = "playground")]
pub mod runtime;
#[cfg(feature = "playground")]
pub mod runtime_json;
#[cfg(feature = "playground")]
pub mod runtime_mapa;
#[cfg(feature = "playground")]
pub mod runtime_texto;
#[cfg(feature = "playground")]
pub mod verificador;

#[cfg(feature = "playground")]
#[allow(dead_code, clippy::needless_range_loop)]
pub mod espectro {
    pub mod comp;
    pub mod crc;
    pub mod fec;
    pub mod fft;
    pub mod fountain;
    pub mod modem;
    pub mod pulso;
    pub mod wav;

    use comp::{comprimir_lzss, descomprimir_lzss};
    use fountain::{CodificadorLT, DecodificadorLT, TipoCarga};
    use modem::{demodular_gotas_con_stats, modular_gota, PerfilBanda};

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

    pub fn emitir_a_pcm(
        payload: &[u8],
        tipo: TipoCarga,
        perfil: PerfilBanda,
        semilla_inicial: u16,
        factor_redundancia: f32,
    ) -> Vec<f32> {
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

        let mut pcm = vec![0.0_f32; (modem::SAMPLE_RATE as usize) / 10];
        for offset in 0..num_gotas {
            let semilla = semilla_inicial.wrapping_add(offset as u16);
            let gota = cod.generar_gota(semilla);
            pcm.extend_from_slice(&modular_gota(&gota, perfil));
        }
        pcm.resize(pcm.len() + (modem::SAMPLE_RATE as usize) / 10, 0.0);
        pcm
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
}

#[cfg(feature = "playground")]
#[derive(Debug, Clone)]
pub struct AuditoriaWasmPura {
    pub tamano: usize,
    pub permisos_lux: Option<String>,
    pub firma_lux: Option<String>,
    pub imports: Vec<String>,
    pub exports: Vec<String>,
}

#[cfg(feature = "playground")]
#[derive(Debug, Clone)]
pub struct CompilacionPura {
    pub wasm: Vec<u8>,
    pub capacidades: ast::Capacidades,
    pub auditoria: AuditoriaWasmPura,
}

#[cfg(feature = "playground")]
pub fn compilar_puro(codigo: &str) -> Result<CompilacionPura, String> {
    let programa = parser::parsear(codigo)
        .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(codigo), false))?;
    let capacidades = verificador::verificar(&programa)
        .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(codigo), false))?;
    let wasm = codegen::compilar(&programa, &capacidades)?;
    let auditoria = inspeccionar_wasm_puro(&wasm)?;
    Ok(CompilacionPura {
        wasm,
        capacidades,
        auditoria,
    })
}

#[cfg(feature = "playground")]
pub fn inspeccionar_wasm_puro(bytes: &[u8]) -> Result<AuditoriaWasmPura, String> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        return Err("El binario no es un módulo WebAssembly válido".to_string());
    }

    let mut pos = 8usize;
    let mut permisos_lux = None;
    let mut firma_lux = None;
    let mut imports = Vec::new();
    let mut exports = Vec::new();

    while pos < bytes.len() {
        let id = bytes[pos];
        pos += 1;
        let sec_len = leer_u32_leb(bytes, &mut pos)? as usize;
        let sec_fin = pos
            .checked_add(sec_len)
            .ok_or("Desbordamiento de sección WASM")?;
        if sec_fin > bytes.len() {
            return Err("Sección WASM truncada".to_string());
        }

        let mut sec_pos = pos;
        match id {
            0 => {
                let nombre = leer_cadena_wasm(bytes, &mut sec_pos)?;
                if nombre == "lux.permisos" {
                    permisos_lux =
                        Some(String::from_utf8_lossy(&bytes[sec_pos..sec_fin]).to_string());
                } else if nombre == "lux.firma" {
                    firma_lux = Some(String::from_utf8_lossy(&bytes[sec_pos..sec_fin]).to_string());
                }
            }
            2 => {
                let count = leer_u32_leb(bytes, &mut sec_pos)?;
                for _ in 0..count {
                    let modulo = leer_cadena_wasm(bytes, &mut sec_pos)?;
                    let campo = leer_cadena_wasm(bytes, &mut sec_pos)?;
                    let kind = *bytes.get(sec_pos).ok_or("Import WASM truncado")?;
                    sec_pos += 1;
                    match kind {
                        0x00 => {
                            let _ = leer_u32_leb(bytes, &mut sec_pos)?;
                        }
                        0x01 => {
                            sec_pos += 1;
                            saltar_limites(bytes, &mut sec_pos)?;
                        }
                        0x02 => saltar_limites(bytes, &mut sec_pos)?,
                        0x03 => sec_pos += 2,
                        otro => return Err(format!("Tipo de import desconocido: 0x{:02x}", otro)),
                    }
                    imports.push(format!("{}.{}", modulo, campo));
                }
            }
            7 => {
                let count = leer_u32_leb(bytes, &mut sec_pos)?;
                for _ in 0..count {
                    let nombre = leer_cadena_wasm(bytes, &mut sec_pos)?;
                    let kind = *bytes.get(sec_pos).ok_or("Export WASM truncado")?;
                    sec_pos += 1;
                    let _ = leer_u32_leb(bytes, &mut sec_pos)?;
                    let etiqueta = match kind {
                        0x00 => "funcion",
                        0x01 => "tabla",
                        0x02 => "memoria",
                        0x03 => "global",
                        _ => "otro",
                    };
                    exports.push(format!("{} ({})", nombre, etiqueta));
                }
            }
            _ => {}
        }
        pos = sec_fin;
    }

    Ok(AuditoriaWasmPura {
        tamano: bytes.len(),
        permisos_lux,
        firma_lux,
        imports,
        exports,
    })
}

#[cfg(feature = "playground")]
fn leer_u32_leb(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
    let mut res = 0u32;
    let mut shift = 0u32;
    for _ in 0..5 {
        let b = *bytes.get(*pos).ok_or("LEB128 truncado")?;
        *pos += 1;
        res |= u32::from(b & 0x7f) << shift;
        if (b & 0x80) == 0 {
            return Ok(res);
        }
        shift += 7;
    }
    Err("LEB128 inválido".to_string())
}

#[cfg(feature = "playground")]
fn leer_cadena_wasm(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = leer_u32_leb(bytes, pos)? as usize;
    let fin = pos.checked_add(len).ok_or("Cadena WASM desbordada")?;
    let slice = bytes.get(*pos..fin).ok_or("Cadena WASM truncada")?;
    *pos = fin;
    Ok(String::from_utf8_lossy(slice).to_string())
}

#[cfg(feature = "playground")]
fn saltar_limites(bytes: &[u8], pos: &mut usize) -> Result<(), String> {
    let flags = *bytes.get(*pos).ok_or("Límites WASM truncados")?;
    *pos += 1;
    let _ = leer_u32_leb(bytes, pos)?;
    if (flags & 0x01) != 0 {
        let _ = leer_u32_leb(bytes, pos)?;
    }
    Ok(())
}

#[cfg(all(test, feature = "playground"))]
mod tests_playground {
    use super::*;

    #[test]
    fn compila_programa_puro_con_cero_imports() {
        let res = compilar_puro("sea x = 21 * 2\n").expect("debe compilar en modo puro");
        assert!(res.wasm.starts_with(b"\0asm"));
        assert!(res.auditoria.imports.is_empty());
        assert_eq!(res.auditoria.tamano, res.wasm.len());
    }

    #[test]
    fn compila_programa_con_consola_y_audita_permisos() {
        let res = compilar_puro("pide consola\nmuestra \"hola web\"\n")
            .expect("debe compilar con consola");
        assert!(res
            .auditoria
            .permisos_lux
            .as_deref()
            .unwrap_or("")
            .contains("consola"));
        assert_eq!(res.auditoria.firma_lux.as_deref(), Some("CARC3LT"));
        assert!(res
            .auditoria
            .imports
            .iter()
            .any(|i| i == "wasi_snapshot_preview1.fd_write"));
    }
}
