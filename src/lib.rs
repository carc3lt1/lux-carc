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
pub mod ebpf;
#[cfg(feature = "playground")]
pub mod kernel_c;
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

    use std::collections::HashSet;
    use std::f64::consts::PI;

    use comp::{comprimir_lzss, descomprimir_lzss};
    use fountain::{CodificadorLT, DecodificadorLT, TipoCarga};
    use modem::{demodular_gotas_con_stats, modular_gota, PerfilBanda, SAMPLE_RATE};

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

    #[derive(Debug, Clone)]
    pub struct ResultadoStreaming {
        pub perfil: PerfilBanda,
        pub tipo: TipoCarga,
        pub datos: Vec<u8>,
        pub gotas_usadas: usize,
        pub bloques_resueltos: usize,
        pub total_bloques: Option<usize>,
        pub nivel_pico: f32,
        pub segundos_audio: f32,
    }

    #[derive(Debug, Clone)]
    pub struct EstadoStreaming {
        pub perfil: Option<PerfilBanda>,
        pub bloques_resueltos: usize,
        pub total_bloques: Option<usize>,
        pub gotas_unicas: usize,
        pub nivel_pico: f32,
        pub chirps: usize,
        pub preambulos_ok: usize,
        pub segundos_audio: f32,
    }

    pub struct RemuestreadorLanczos {
        sr_in: u32,
        ratio: f64,
        cola: Vec<f32>,
        pos: f64,
    }

    impl RemuestreadorLanczos {
        pub fn nuevo(sr_in: u32) -> Self {
            let sr = if sr_in == 0 { SAMPLE_RATE } else { sr_in };
            Self {
                sr_in: sr,
                ratio: f64::from(sr) / f64::from(SAMPLE_RATE),
                cola: Vec::new(),
                pos: 0.0,
            }
        }

        pub fn alimentar(&mut self, entrada: &[f32], salida: &mut Vec<f32>) {
            if entrada.is_empty() {
                return;
            }
            if self.sr_in == SAMPLE_RATE {
                salida.extend_from_slice(entrada);
                return;
            }
            self.cola.extend_from_slice(entrada);
            const A: isize = 6;
            let len_i = self.cola.len() as isize;
            while (self.pos.floor() as isize) + A < len_i {
                let centro = self.pos.floor() as isize;
                let ini = (centro - (A - 1)).max(0) as usize;
                let fin = (centro + A).min(len_i - 1) as usize;
                let mut sum = 0.0_f64;
                let mut wsum = 0.0_f64;
                for (offset, &muestra) in self.cola[ini..=fin].iter().enumerate() {
                    let k = (ini + offset) as f64;
                    let x = self.pos - k;
                    let ax = x.abs();
                    let w = if ax < 1e-9 {
                        1.0
                    } else if ax >= A as f64 {
                        0.0
                    } else {
                        let px = PI * x;
                        let pa = px / (A as f64);
                        (px.sin() / px) * (pa.sin() / pa)
                    };
                    sum += f64::from(muestra) * w;
                    wsum += w;
                }
                salida.push(if wsum.abs() > 1e-9 {
                    (sum / wsum) as f32
                } else {
                    0.0
                });
                self.pos += self.ratio;
            }
            let seguro = (self.pos.floor() as isize - A).max(0) as usize;
            if seguro > 0 && seguro <= self.cola.len() {
                self.cola.drain(0..seguro);
                self.pos -= seguro as f64;
            }
        }
    }

    pub struct ReceptorStreaming {
        sr_in: u32,
        remuestreador: RemuestreadorLanczos,
        perfil_fijo: Option<PerfilBanda>,
        perfil_bloqueado: Option<PerfilBanda>,
        ventana: Vec<f32>,
        muestras_nuevas: usize,
        total_muestras_48k: usize,
        muestras_sin_avance: usize,
        semillas_vistas: HashSet<(u8, u32, u16)>,
        dec: DecodificadorLT,
        nivel_pico: f32,
        chirps: usize,
        preambulos_ok: usize,
        resultado: Option<ResultadoStreaming>,
    }

    impl ReceptorStreaming {
        pub fn nuevo(sr_in: u32, perfil: Option<PerfilBanda>) -> Self {
            Self {
                sr_in,
                remuestreador: RemuestreadorLanczos::nuevo(sr_in),
                perfil_fijo: perfil,
                perfil_bloqueado: perfil,
                ventana: Vec::with_capacity(224_000),
                muestras_nuevas: 0,
                total_muestras_48k: 0,
                muestras_sin_avance: 0,
                semillas_vistas: HashSet::new(),
                dec: DecodificadorLT::nuevo(),
                nivel_pico: 0.0,
                chirps: 0,
                preambulos_ok: 0,
                resultado: None,
            }
        }

        pub fn reiniciar(&mut self) {
            *self = Self::nuevo(self.sr_in, self.perfil_fijo);
        }

        pub fn perfil_activo(&self) -> Option<PerfilBanda> {
            self.perfil_fijo.or(self.perfil_bloqueado)
        }

        pub fn segundos_procesados(&self) -> f32 {
            (self.total_muestras_48k as f32) / (SAMPLE_RATE as f32)
        }

        pub fn estado(&self) -> EstadoStreaming {
            EstadoStreaming {
                perfil: self.perfil_activo(),
                bloques_resueltos: self.dec.rango(),
                total_bloques: self.dec.total_bloques(),
                gotas_unicas: self.semillas_vistas.len(),
                nivel_pico: self.nivel_pico,
                chirps: self.chirps,
                preambulos_ok: self.preambulos_ok,
                segundos_audio: self.segundos_procesados(),
            }
        }

        pub fn tomar_resultado(&mut self) -> Option<ResultadoStreaming> {
            self.resultado.take()
        }

        fn parametros_ventana(&self) -> (usize, usize) {
            match self.perfil_activo() {
                Some(PerfilBanda::UltraDqpsk) | Some(PerfilBanda::UltraDbpsk) => (24_000, 96_000),
                _ => (32_000, 192_000),
            }
        }

        fn procesar_ventana(&mut self) {
            if self.resultado.is_some() || self.ventana.is_empty() {
                return;
            }

            let mut pico = 0.0_f32;
            for &s in &self.ventana {
                let a = s.abs();
                if a > pico {
                    pico = a;
                }
            }
            self.nivel_pico = pico;

            // Si una transferencia parcial queda estancada > 8 s sin nuevas gotas, reinicia el acumulador
            let limite_estancado = (SAMPLE_RATE as usize) * 8;
            if self.dec.rango() > 0 && self.muestras_sin_avance >= limite_estancado {
                self.dec = DecodificadorLT::nuevo();
                self.semillas_vistas.clear();
                self.perfil_bloqueado = self.perfil_fijo;
                self.muestras_sin_avance = 0;
            }

            // Ahorrar CPU en silencio cuando aún no hay bloques parciales
            if pico < 0.008 && self.dec.rango() == 0 {
                self.chirps = 0;
                self.preambulos_ok = 0;
                let (_, max_ventana) = self.parametros_ventana();
                if self.ventana.len() > max_ventana {
                    let exceso = self.ventana.len() - max_ventana;
                    self.ventana.drain(0..exceso);
                }
                return;
            }

            let perfiles: &[PerfilBanda] = match self.perfil_activo() {
                Some(PerfilBanda::UltraDqpsk) => &[PerfilBanda::UltraDqpsk],
                Some(PerfilBanda::UltraDbpsk) => &[PerfilBanda::UltraDbpsk],
                Some(PerfilBanda::AudibleMfsk) => &[PerfilBanda::AudibleMfsk],
                Some(PerfilBanda::UltraLargo) => &[PerfilBanda::UltraLargo],
                Some(PerfilBanda::PiezoMfsk) => &[PerfilBanda::PiezoMfsk],
                None => &[
                    PerfilBanda::UltraDqpsk,
                    PerfilBanda::UltraDbpsk,
                    PerfilBanda::AudibleMfsk,
                    PerfilBanda::UltraLargo,
                    PerfilBanda::PiezoMfsk,
                ],
            };

            let mut mejor_chirps = 0usize;
            let mut mejor_preambulos = 0usize;

            for &p in perfiles {
                let res = demodular_gotas_con_stats(&self.ventana, p);
                if (res.preambulos_ok, res.chirps_detectados) > (mejor_preambulos, mejor_chirps) {
                    mejor_preambulos = res.preambulos_ok;
                    mejor_chirps = res.chirps_detectados;
                }
                if res.gotas.is_empty() {
                    continue;
                }
                self.perfil_bloqueado = Some(p);
                self.chirps = res.chirps_detectados;
                self.preambulos_ok = res.preambulos_ok;

                for g in res.gotas {
                    let clave = (g.tipo as u8, g.tam_payload, g.semilla);
                    if !self.semillas_vistas.insert(clave) {
                        continue;
                    }
                    self.muestras_sin_avance = 0;
                    if self.dec.insertar_gota(g) {
                        if let Some((tipo, comprimido, crudo)) = self.dec.extraer_payload() {
                            let final_datos = if comprimido {
                                match descomprimir_lzss(&crudo) {
                                    Some(d) => d,
                                    None => continue,
                                }
                            } else {
                                crudo
                            };
                            self.resultado = Some(ResultadoStreaming {
                                perfil: p,
                                tipo,
                                datos: final_datos,
                                gotas_usadas: self.dec.gotas_aceptadas,
                                bloques_resueltos: self.dec.rango(),
                                total_bloques: self.dec.total_bloques(),
                                nivel_pico: res.nivel_pico,
                                segundos_audio: self.segundos_procesados(),
                            });
                            return;
                        }
                    }
                }
                break;
            }

            if self.dec.rango() == 0 {
                self.chirps = mejor_chirps;
                self.preambulos_ok = mejor_preambulos;
            }

            let (_, max_ventana) = self.parametros_ventana();
            if self.ventana.len() > max_ventana {
                let exceso = self.ventana.len() - max_ventana;
                self.ventana.drain(0..exceso);
            }
        }

        pub fn alimentar(&mut self, pcm_in: &[f32]) -> bool {
            if self.resultado.is_some() {
                return true;
            }
            let antes = self.ventana.len();
            self.remuestreador.alimentar(pcm_in, &mut self.ventana);
            let agregadas = self.ventana.len() - antes;
            self.muestras_nuevas += agregadas;
            self.total_muestras_48k += agregadas;
            self.muestras_sin_avance += agregadas;

            let (paso, _) = self.parametros_ventana();
            if self.muestras_nuevas >= paso {
                self.muestras_nuevas = 0;
                self.procesar_ventana();
            }
            self.resultado.is_some()
        }
    }

    pub fn emitir_a_pcm(
        payload: &[u8],
        tipo: TipoCarga,
        perfil: PerfilBanda,
        semilla_inicial: u16,
        factor_redundancia: f32,
    ) -> Vec<f32> {
        let comp = comprimir_lzss(payload);
        let (a_enviar, comprimido) = if tipo != TipoCarga::PaseNfc && comp.len() < payload.len() {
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
