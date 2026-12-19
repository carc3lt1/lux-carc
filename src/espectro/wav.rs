use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use crate::espectro::modem::SAMPLE_RATE;

/// Límite máximo de archivo WAV en entrada (64 MiB).
pub const MAX_WAV_BYTES: usize = 64 * 1024 * 1024;
const MIN_SAMPLE_RATE: u32 = 8_000;
const MAX_SAMPLE_RATE: u32 = 192_000;
const MAX_CANALES: u16 = 8;
/// Máximo 10 minutos a 48 kHz tras remuestreo (~115 MiB en f32).
const MAX_MUESTRAS_SALIDA: usize = (SAMPLE_RATE as usize) * 600;

#[derive(Debug, Clone)]
pub struct AudioWav {
    pub pcm: Vec<f32>,
    pub sample_rate_original: u32,
    pub canales_originales: u16,
    pub bits_originales: u16,
}

pub fn escribir_wav(ruta: &Path, pcm: &[f32]) -> io::Result<()> {
    let mut archivo = File::create(ruta)?;
    let num_muestras = u32::try_from(pcm.len()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Audio WAV excede límite RIFF de 32 bits",
        )
    })?;
    let tam_datos = num_muestras.checked_mul(2).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Tamaño de datos WAV excede 4 GiB",
        )
    })?;
    let tam_riff = 36u32.checked_add(tam_datos).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "Tamaño RIFF WAV excede 4 GiB")
    })?;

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

fn remuestrear_sinc(entrada: &[f32], sr_origen: u32, sr_destino: u32) -> io::Result<Vec<f32>> {
    if sr_origen == 0 || sr_destino == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Frecuencia de muestreo WAV inválida (0 Hz)",
        ));
    }
    if sr_origen == sr_destino || entrada.len() < 2 {
        if entrada.len() > MAX_MUESTRAS_SALIDA {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Audio WAV excede la duración máxima permitida",
            ));
        }
        return Ok(entrada.to_vec());
    }
    const RADIO: isize = 6;
    let ratio = (sr_origen as f64) / (sr_destino as f64);
    let cutoff = (1.0 / ratio).min(1.0);
    let nueva_len_f = ((entrada.len() as f64) / ratio).floor();
    if !nueva_len_f.is_finite() || nueva_len_f < 0.0 || nueva_len_f > (MAX_MUESTRAS_SALIDA as f64) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Audio WAV excede la duración máxima tras remuestreo",
        ));
    }
    let nueva_len = (nueva_len_f as usize).max(1);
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
    Ok(salida)
}

pub fn parsear_wav_bytes(bytes: &[u8]) -> io::Result<AudioWav> {
    if bytes.len() > MAX_WAV_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Archivo WAV excede el límite máximo de {} MiB",
                MAX_WAV_BYTES / (1024 * 1024)
            ),
        ));
    }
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
    while i.checked_add(8).is_some_and(|fin| fin <= bytes.len()) {
        let id = &bytes[i..i + 4];
        let tam =
            u32::from_le_bytes([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]) as usize;
        let inicio_cuerpo = i + 8;
        let fin_cuerpo = inicio_cuerpo.saturating_add(tam).min(bytes.len());

        if id == b"fmt " && fin_cuerpo >= inicio_cuerpo.saturating_add(16) {
            formato = u16::from_le_bytes([bytes[inicio_cuerpo], bytes[inicio_cuerpo + 1]]);
            canales = u16::from_le_bytes([bytes[inicio_cuerpo + 2], bytes[inicio_cuerpo + 3]]);
            sample_rate = u32::from_le_bytes([
                bytes[inicio_cuerpo + 4],
                bytes[inicio_cuerpo + 5],
                bytes[inicio_cuerpo + 6],
                bytes[inicio_cuerpo + 7],
            ]);
            bits_por_muestra =
                u16::from_le_bytes([bytes[inicio_cuerpo + 14], bytes[inicio_cuerpo + 15]]);
            if formato == 0xFFFE && fin_cuerpo >= inicio_cuerpo.saturating_add(26) {
                formato =
                    u16::from_le_bytes([bytes[inicio_cuerpo + 24], bytes[inicio_cuerpo + 25]]);
            }
        } else if id == b"data" {
            datos_rango = Some((inicio_cuerpo, fin_cuerpo));
        }

        let pad = tam & 1;
        match inicio_cuerpo
            .checked_add(tam)
            .and_then(|v| v.checked_add(pad))
        {
            Some(siguiente) if siguiente > i => i = siguiente,
            _ => break,
        }
    }

    let (ini, fin) = datos_rango.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "No se encontro el bloque 'data'",
        )
    })?;
    if canales == 0 || canales > MAX_CANALES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Número de canales WAV inválido ({}, permitido 1..={})",
                canales, MAX_CANALES
            ),
        ));
    }
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Frecuencia de muestreo WAV fuera de rango ({} Hz; permitido {}..={} Hz)",
                sample_rate, MIN_SAMPLE_RATE, MAX_SAMPLE_RATE
            ),
        ));
    }

    let crudo = &bytes[ini..fin];
    let bytes_muestra = (bits_por_muestra / 8) as usize;
    let frame_bytes = bytes_muestra.saturating_mul(canales as usize);
    if frame_bytes == 0 || !matches!((formato, bits_por_muestra), (1, 16) | (3, 32)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Formato WAV no soportado (fmt={}, {} bits); usa PCM 16-bit o float 32-bit",
                formato, bits_por_muestra
            ),
        ));
    }

    let num_frames = crudo.len() / frame_bytes;
    if num_frames > MAX_MUESTRAS_SALIDA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Audio WAV excede el máximo de muestras permitido",
        ));
    }

    let mut mono = Vec::with_capacity(num_frames);
    for frame in crudo.chunks_exact(frame_bytes) {
        let mut suma = 0.0_f32;
        for c in 0..(canales as usize) {
            let off = c * bytes_muestra;
            let val = match (formato, bits_por_muestra) {
                (1, 16) => {
                    let s = i16::from_le_bytes([frame[off], frame[off + 1]]);
                    (s as f32) / 32768.0
                }
                (3, 32) => {
                    let v = f32::from_le_bytes([
                        frame[off],
                        frame[off + 1],
                        frame[off + 2],
                        frame[off + 3],
                    ]);
                    if v.is_finite() {
                        v
                    } else {
                        0.0
                    }
                }
                _ => unreachable!(),
            };
            suma += val;
        }
        mono.push(suma / (canales as f32));
    }

    let pcm = remuestrear_sinc(&mono, sample_rate, SAMPLE_RATE)?;
    Ok(AudioWav {
        pcm,
        sample_rate_original: sample_rate,
        canales_originales: canales,
        bits_originales: bits_por_muestra,
    })
}

pub fn leer_wav_detallado(ruta: &Path) -> io::Result<AudioWav> {
    let archivo = File::open(ruta)?;
    let mut bytes = Vec::new();
    archivo
        .take((MAX_WAV_BYTES as u64) + 1)
        .read_to_end(&mut bytes)?;
    parsear_wav_bytes(&bytes)
}

pub fn leer_wav(ruta: &Path) -> io::Result<Vec<f32>> {
    Ok(leer_wav_detallado(ruta)?.pcm)
}
