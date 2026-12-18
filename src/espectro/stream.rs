use std::collections::HashSet;
use std::f64::consts::PI;

use crate::espectro::comp::descomprimir_lzss;
use crate::espectro::fountain::{DecodificadorLT, TipoCarga};
use crate::espectro::modem::{demodular_gotas_con_stats, PerfilBanda, SAMPLE_RATE};

#[derive(Debug, Clone)]
pub struct ProgresoStreaming {
    pub perfil: PerfilBanda,
    pub bloques_resueltos: usize,
    pub total_bloques: Option<usize>,
    pub gotas_unicas: usize,
    pub segundos_audio: f32,
}

#[derive(Debug, Clone)]
pub struct ResultadoStreaming {
    pub perfil: PerfilBanda,
    pub tipo: TipoCarga,
    pub datos: Vec<u8>,
    pub gotas_usadas: usize,
    pub segundos_audio: f32,
}

/// Remuestreador continuo Lanczos-6 (respuesta plana hasta >18 kHz desde 44.1 kHz).
pub struct RemuestreadorLanczos {
    sr_in: u32,
    ratio: f64,
    buf: Vec<f32>,
    pos: f64,
}

impl RemuestreadorLanczos {
    pub fn nuevo(sr_in: u32) -> Self {
        let sr_in = if sr_in == 0 { SAMPLE_RATE } else { sr_in };
        let mut buf = Vec::new();
        let pos = if sr_in != SAMPLE_RATE {
            buf.resize(6, 0.0);
            6.0
        } else {
            0.0
        };
        Self {
            sr_in,
            ratio: (sr_in as f64) / (SAMPLE_RATE as f64),
            buf,
            pos,
        }
    }

    #[inline]
    fn sinc(x: f64) -> f64 {
        if x.abs() < 1e-9 {
            1.0
        } else {
            let px = PI * x;
            px.sin() / px
        }
    }

    pub fn alimentar(&mut self, entrada: &[f32], salida: &mut Vec<f32>) {
        if self.sr_in == SAMPLE_RATE {
            salida.extend_from_slice(entrada);
            return;
        }
        self.buf.extend_from_slice(entrada);
        const A: isize = 6;
        let a_f = A as f64;

        while self.pos + a_f < (self.buf.len() as f64) {
            let centro = self.pos.floor() as isize;
            let mut acc = 0.0_f64;
            let mut wsum = 0.0_f64;
            for k in (centro - A + 1)..=(centro + A) {
                if k >= 0 && (k as usize) < self.buf.len() {
                    let d = self.pos - (k as f64);
                    let w = Self::sinc(d) * Self::sinc(d / a_f);
                    acc += (self.buf[k as usize] as f64) * w;
                    wsum += w;
                }
            }
            salida.push(if wsum.abs() > 1e-9 {
                (acc / wsum) as f32
            } else {
                0.0
            });
            self.pos += self.ratio;
        }

        if self.pos > 4096.0 {
            let drop = (self.pos.floor() as usize).saturating_sub((A as usize) + 1);
            if drop > 0 {
                self.buf.drain(0..drop);
                self.pos -= drop as f64;
            }
        }
    }

    pub fn vaciar(&mut self, salida: &mut Vec<f32>) {
        if self.sr_in != SAMPLE_RATE {
            let cola = [0.0_f32; 8];
            self.alimentar(&cola, salida);
        }
    }
}

pub struct ReceptorStreaming {
    remuestreador: RemuestreadorLanczos,
    perfil_fijo: Option<PerfilBanda>,
    perfil_bloqueado: Option<PerfilBanda>,
    ventana: Vec<f32>,
    muestras_nuevas: usize,
    total_muestras_48k: usize,
    semillas_vistas: HashSet<(u8, u32, u16)>,
    dec: DecodificadorLT,
    resultado: Option<ResultadoStreaming>,
}

impl ReceptorStreaming {
    pub fn nuevo(sr_in: u32, perfil: Option<PerfilBanda>) -> Self {
        Self {
            remuestreador: RemuestreadorLanczos::nuevo(sr_in),
            perfil_fijo: perfil,
            perfil_bloqueado: perfil,
            ventana: Vec::with_capacity(224_000),
            muestras_nuevas: 0,
            total_muestras_48k: 0,
            semillas_vistas: HashSet::new(),
            dec: DecodificadorLT::nuevo(),
            resultado: None,
        }
    }

    pub fn resultado(&self) -> Option<&ResultadoStreaming> {
        self.resultado.as_ref()
    }

    pub fn segundos_procesados(&self) -> f32 {
        (self.total_muestras_48k as f32) / (SAMPLE_RATE as f32)
    }

    pub fn bloques_resueltos(&self) -> (usize, Option<usize>) {
        (self.dec.rango(), self.dec.total_bloques())
    }

    pub fn perfil_activo(&self) -> Option<PerfilBanda> {
        self.perfil_fijo.or(self.perfil_bloqueado)
    }

    fn parametros_ventana(&self) -> (usize, usize) {
        match self.perfil_activo() {
            Some(PerfilBanda::UltraDqpsk) | Some(PerfilBanda::UltraDbpsk) => (24_000, 96_000),
            _ => (32_000, 192_000),
        }
    }

    fn procesar_ventana<F>(&mut self, al_progreso: &mut F)
    where
        F: FnMut(&ProgresoStreaming),
    {
        if self.resultado.is_some() || self.ventana.is_empty() {
            return;
        }

        let perfiles: Vec<PerfilBanda> = match self.perfil_activo() {
            Some(p) => vec![p],
            None => vec![
                PerfilBanda::UltraDqpsk,
                PerfilBanda::UltraDbpsk,
                PerfilBanda::AudibleMfsk,
                PerfilBanda::UltraLargo,
                PerfilBanda::PiezoMfsk,
            ],
        };

        for p in perfiles {
            let res = demodular_gotas_con_stats(&self.ventana, p);
            if res.gotas.is_empty() {
                continue;
            }
            self.perfil_bloqueado = Some(p);
            let mut hubo_avance = false;

            for g in res.gotas {
                let clave = (g.tipo as u8, g.tam_payload, g.semilla);
                if !self.semillas_vistas.insert(clave) {
                    continue;
                }
                let listo = self.dec.insertar_gota(g);
                hubo_avance = true;
                if listo {
                    if let Some((tipo, comprimido, crudo)) = self.dec.extraer_payload() {
                        let final_datos = if comprimido {
                            match descomprimir_lzss(&crudo) {
                                Some(d) => d,
                                None => continue,
                            }
                        } else {
                            crudo
                        };
                        let seg = self.segundos_procesados();
                        al_progreso(&ProgresoStreaming {
                            perfil: p,
                            bloques_resueltos: self.dec.rango(),
                            total_bloques: self.dec.total_bloques(),
                            gotas_unicas: self.semillas_vistas.len(),
                            segundos_audio: seg,
                        });
                        self.resultado = Some(ResultadoStreaming {
                            perfil: p,
                            tipo,
                            datos: final_datos,
                            gotas_usadas: self.dec.gotas_aceptadas,
                            segundos_audio: seg,
                        });
                        return;
                    }
                }
            }

            if hubo_avance {
                al_progreso(&ProgresoStreaming {
                    perfil: p,
                    bloques_resueltos: self.dec.rango(),
                    total_bloques: self.dec.total_bloques(),
                    gotas_unicas: self.semillas_vistas.len(),
                    segundos_audio: self.segundos_procesados(),
                });
            }
            break;
        }

        let (_, max_ventana) = self.parametros_ventana();
        if self.ventana.len() > max_ventana {
            let exceso = self.ventana.len() - max_ventana;
            self.ventana.drain(0..exceso);
        }
    }

    /// Alimenta muestras mono en [-1.0, 1.0]. Devuelve true en cuanto el paquete esta completo.
    pub fn alimentar<F>(&mut self, pcm_in: &[f32], mut al_progreso: F) -> bool
    where
        F: FnMut(&ProgresoStreaming),
    {
        if self.resultado.is_some() {
            return true;
        }
        let antes = self.ventana.len();
        self.remuestreador.alimentar(pcm_in, &mut self.ventana);
        let agregadas = self.ventana.len() - antes;
        self.muestras_nuevas += agregadas;
        self.total_muestras_48k += agregadas;

        let (paso, _) = self.parametros_ventana();
        if self.muestras_nuevas >= paso {
            self.muestras_nuevas = 0;
            self.procesar_ventana(&mut al_progreso);
        }
        self.resultado.is_some()
    }

    pub fn finalizar<F>(&mut self, mut al_progreso: F) -> Option<ResultadoStreaming>
    where
        F: FnMut(&ProgresoStreaming),
    {
        if self.resultado.is_none() {
            let antes = self.ventana.len();
            self.remuestreador.vaciar(&mut self.ventana);
            self.total_muestras_48k += self.ventana.len() - antes;
            self.procesar_ventana(&mut al_progreso);
        }
        self.resultado.clone()
    }
}
