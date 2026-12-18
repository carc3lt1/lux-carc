use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use crate::espectro::modem::SAMPLE_RATE;

#[derive(Debug, Clone)]
pub struct AudioWav {
    pub pcm: Vec<f32>,
    pub sample_rate_original: u32,
    pub canales_originales: u16,
    pub bits_originales: u16,
}

pub fn escribir_wav(ruta: &Path, pcm: &[f32]) -> io::Result<()> {
    let mut archivo = File::create(ruta)?;
    let num_muestras = pcm.len() as u32;
    let tam_datos = num_muestras * 2;
    let tam_riff = 36 + tam_datos;

    archivo.write_all(b"RIFF")?;
    archivo.write_all(&tam_riff.to_le_bytes())?;
    archivo.write_all(b"WAVE")?;

    archivo.write_all(b"fmt ")?;
    archivo.write_all(&16u32.to_le_bytes())?;
    archivo.write_all(&1u16.to_le_bytes())?;
    archivo.write_all(&1u16.to_le_bytes())?;
    archivo.write_all(&SAMPLE_RATE.to_le_bytes())?;
    archivo.write_all(&(SAMPLE_RATE * 2).to_le_bytes())?;
    archivo.write_all(&2u16.to_le_bytes())?;
    archivo.write_all(&16u16.to_le_bytes())?;

    archivo.write_all(b"data")?;
    archivo.write_all(&tam_datos.to_le_bytes())?;

    let mut buffer = Vec::with_capacity(tam_datos as usize);
    for &muestra in pcm {
        let q = (muestra.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        buffer.extend_from_slice(&q.to_le_bytes());
    }
    archivo.write_all(&buffer)?;
    Ok(())
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

fn remuestrear_sinc(entrada: &[f32], sr_origen: u32, sr_destino: u32) -> Vec<f32> {
    if sr_origen == sr_destino || entrada.len() < 2 {
        return entrada.to_vec();
    }
    const RADIO: isize = 6;
    let ratio = (sr_origen as f64) / (sr_destino as f64);
    let cutoff = (1.0 / ratio).min(1.0);
    let nueva_len = (((entrada.len() as f64) / ratio).floor() as usize).max(1);
    let n_in = entrada.len() as isize;
    let mut salida = Vec::with_capacity(nueva_len);

    for i in 0..nueva_len {
        let pos = (i as f64) * ratio;
        let centro = pos.floor() as isize;
        let mut acum = 0.0_f64;
        let mut suma_pesos = 0.0_f64;
        for k in (centro - RADIO + 1)..=(centro + RADIO) {
            if k >= 0 && k < n_in {
                let dx = pos - (k as f64);
                let w = cutoff * sinc(dx * cutoff) * sinc(dx / (RADIO as f64));
                acum += (entrada[k as usize] as f64) * w;
                suma_pesos += w;
            }
        }
        let val = if suma_pesos.abs() > 1e-9 {
            (acum / suma_pesos) as f32
        } else {
            0.0
        };
        salida.push(val);
    }
    salida
}

pub fn leer_wav_detallado(ruta: &Path) -> io::Result<AudioWav> {
    let mut archivo = File::open(ruta)?;
    let mut bytes = Vec::new();
    archivo.read_to_end(&mut bytes)?;

    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Encabezado WAV invalido (si grabaste en .m4a/.ogg/.mp3, convierte primero con ffmpeg)",
        ));
    }

    let mut formato: u16 = 1;
    let mut canales: u16 = 1;
    let mut sample_rate: u32 = SAMPLE_RATE;
    let mut bits_por_muestra: u16 = 16;
    let mut datos_rango: Option<(usize, usize)> = None;

    let mut i = 12usize;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let tam = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().unwrap()) as usize;
        let inicio_cuerpo = i + 8;
        let fin_cuerpo = (inicio_cuerpo + tam).min(bytes.len());

        if id == b"fmt " && fin_cuerpo >= inicio_cuerpo + 16 {
            formato = u16::from_le_bytes([bytes[inicio_cuerpo], bytes[inicio_cuerpo + 1]]);
            canales = u16::from_le_bytes([bytes[inicio_cuerpo + 2], bytes[inicio_cuerpo + 3]]);
            sample_rate = u32::from_le_bytes(
                bytes[inicio_cuerpo + 4..inicio_cuerpo + 8].try_into().unwrap(),
            );
            bits_por_muestra = u16::from_le_bytes([
                bytes[inicio_cuerpo + 14],
                bytes[inicio_cuerpo + 15],
            ]);
            if formato == 0xFFFE && fin_cuerpo >= inicio_cuerpo + 26 {
                formato = u16::from_le_bytes([
                    bytes[inicio_cuerpo + 24],
                    bytes[inicio_cuerpo + 25],
                ]);
            }
        } else if id == b"data" {
            datos_rango = Some((inicio_cuerpo, fin_cuerpo));
        }
        i = inicio_cuerpo + tam + (tam % 2);
    }

    let (ini, fin) = datos_rango.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "No se encontro el bloque 'data'")
    })?;
    if canales == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "WAV con 0 canales"));
    }

    let crudo = &bytes[ini..fin];
    let bytes_muestra = (bits_por_muestra / 8) as usize;
    let frame_bytes = bytes_muestra * (canales as usize);
    if frame_bytes == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Tamano de muestra WAV no soportado",
        ));
    }

    let mut mono = Vec::with_capacity(crudo.len() / frame_bytes);
    for frame in crudo.chunks_exact(frame_bytes) {
        let mut suma = 0.0_f32;
        for c in 0..(canales as usize) {
            let off = c * bytes_muestra;
            let val = match (formato, bits_por_muestra) {
                (1, 16) => {
                    let s = i16::from_le_bytes([frame[off], frame[off + 1]]);
                    (s as f32) / 32768.0
                }
                (3, 32) => f32::from_le_bytes([
                    frame[off],
                    frame[off + 1],
                    frame[off + 2],
                    frame[off + 3],
                ]),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "Formato WAV no soportado (fmt={}, {} bits); usa PCM 16-bit",
                            formato, bits_por_muestra
                        ),
                    ));
                }
            };
            suma += val;
        }
        mono.push(suma / (canales as f32));
    }

    let pcm = remuestrear_sinc(&mono, sample_rate, SAMPLE_RATE);
    Ok(AudioWav {
        pcm,
        sample_rate_original: sample_rate,
        canales_originales: canales,
        bits_originales: bits_por_muestra,
    })
}

pub fn leer_wav(ruta: &Path) -> io::Result<Vec<f32>> {
    Ok(leer_wav_detallado(ruta)?.pcm)
}
