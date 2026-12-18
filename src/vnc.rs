use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::kernel::aplicar_delta_memoria;
use crate::luxnet::{DireccionLuxNet, IdentidadLux, LibretaLux, TAM_CLAVE_PUB};
use crate::lxp::{CanalLxp, EstadoLxp, PeticionLxp};

pub const MAGIA_LVNC: &[u8; 4] = b"LVNC";
pub const VERSION_LVNC: u8 = 1;
pub const MIME_LVNC_INFO: &str = "application/vnd.lux.vnc-info";
pub const MIME_LMDF: &str = "application/vnd.lux.lmdf";

pub const ATTR_NEGRITA: u8 = 0x01;
pub const ATTR_INVERSO: u8 = 0x02;
pub const ATTR_SUBRAYADO: u8 = 0x04;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ModoLvnc {
    Celdas = 1,
    Rgba = 2,
}

impl ModoLvnc {
    pub fn desde_u8(v: u8) -> Result<Self, String> {
        match v {
            1 => Ok(Self::Celdas),
            2 => Ok(Self::Rgba),
            otro => Err(format!("Modo LVNC/1 desconocido: {}", otro)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CabeceraLvnc {
    pub version: u8,
    pub modo: ModoLvnc,
    pub ancho: u16,
    pub alto: u16,
    pub stride: u16,
}

impl CabeceraLvnc {
    pub fn celdas(ancho: u16, alto: u16) -> Self {
        Self {
            version: VERSION_LVNC,
            modo: ModoLvnc::Celdas,
            ancho,
            alto,
            stride: ancho.saturating_mul(4),
        }
    }

    #[allow(dead_code)]
    pub fn rgba(ancho: u16, alto: u16) -> Self {
        Self {
            version: VERSION_LVNC,
            modo: ModoLvnc::Rgba,
            ancho,
            alto,
            stride: ancho.saturating_mul(4),
        }
    }

    #[allow(dead_code)]
    pub fn serializar(&self) -> [u8; 12] {
        let mut out = [0u8; 12];
        out[0..4].copy_from_slice(MAGIA_LVNC);
        out[4] = self.version;
        out[5] = self.modo as u8;
        out[6..8].copy_from_slice(&self.ancho.to_le_bytes());
        out[8..10].copy_from_slice(&self.alto.to_le_bytes());
        out[10..12].copy_from_slice(&self.stride.to_le_bytes());
        out
    }

    pub fn deserializar(buf: &[u8]) -> Result<Self, String> {
        if let Ok(txt) = std::str::from_utf8(buf) {
            if let Some(resto) = txt.trim().strip_prefix("LVNC1:") {
                let mut partes = resto.split(':');
                let modo_str = partes.next().unwrap_or("").trim().to_ascii_uppercase();
                let dims = partes.next().unwrap_or("").trim();
                let (w_s, h_s) = dims
                    .split_once('x')
                    .or_else(|| dims.split_once('X'))
                    .ok_or_else(|| "Dimensiones LVNC1 inválidas (usa WxH)".to_string())?;
                let ancho: u16 = w_s
                    .parse()
                    .map_err(|_| "Ancho LVNC1 inválido".to_string())?;
                let alto: u16 = h_s.parse().map_err(|_| "Alto LVNC1 inválido".to_string())?;
                if ancho == 0 || alto == 0 {
                    return Err("Geometría LVNC inválida (ancho o alto igual a 0)".to_string());
                }
                let modo = match modo_str.as_str() {
                    "CELDAS" | "TUI" => ModoLvnc::Celdas,
                    "RGBA" | "PIXEL" => ModoLvnc::Rgba,
                    otro => return Err(format!("Modo LVNC1 textual desconocido: {}", otro)),
                };
                return Ok(Self {
                    version: VERSION_LVNC,
                    modo,
                    ancho,
                    alto,
                    stride: ancho.saturating_mul(4),
                });
            }
        }
        if buf.len() < 12 || &buf[0..4] != MAGIA_LVNC {
            return Err("Cabecera LVNC/1 inválida o truncada".to_string());
        }
        let version = buf[4];
        if version != VERSION_LVNC {
            return Err(format!("Versión LVNC no soportada: {}", version));
        }
        let modo = ModoLvnc::desde_u8(buf[5])?;
        let ancho = u16::from_le_bytes([buf[6], buf[7]]);
        let alto = u16::from_le_bytes([buf[8], buf[9]]);
        let stride = u16::from_le_bytes([buf[10], buf[11]]);
        if ancho == 0 || alto == 0 {
            return Err("Geometría LVNC inválida (ancho o alto igual a 0)".to_string());
        }
        Ok(Self {
            version,
            modo,
            ancho,
            alto,
            stride,
        })
    }
}

/// Renderiza un framebuffer de celdas (4 bytes/celda: [char, fg, bg, attr]) a secuencias ANSI.
/// Si `anterior` tiene el mismo tamaño, emite solo las celdas modificadas.
pub fn renderizar_celdas_ansi(ancho: u16, alto: u16, anterior: &[u8], actual: &[u8]) -> Vec<u8> {
    let total_celdas = (ancho as usize).saturating_mul(alto as usize);
    let tam_esperado = total_celdas.saturating_mul(4);
    if actual.len() < tam_esperado {
        return Vec::new();
    }

    let completo = anterior.len() != actual.len();
    let mut out = Vec::with_capacity(if completo { tam_esperado * 2 } else { 256 });

    if completo {
        out.extend_from_slice(b"\x1b[0m\x1b[2J\x1b[H");
    }

    let mut ultimo_fg: Option<u8> = None;
    let mut ultimo_bg: Option<u8> = None;
    let mut ultimo_attr: Option<u8> = None;
    let mut cursor_x: usize = usize::MAX;
    let mut cursor_y: usize = usize::MAX;

    for y in 0..(alto as usize) {
        for x in 0..(ancho as usize) {
            let idx = (y * (ancho as usize) + x) * 4;
            let celda = &actual[idx..idx + 4];
            if !completo && &anterior[idx..idx + 4] == celda {
                continue;
            }

            if cursor_y != y || cursor_x != x {
                let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
            }

            let ch = celda[0];
            let fg = celda[1];
            let bg = celda[2];
            let attr = celda[3];

            if ultimo_attr != Some(attr) {
                out.extend_from_slice(b"\x1b[0m");
                if (attr & ATTR_NEGRITA) != 0 {
                    out.extend_from_slice(b"\x1b[1m");
                }
                if (attr & ATTR_SUBRAYADO) != 0 {
                    out.extend_from_slice(b"\x1b[4m");
                }
                if (attr & ATTR_INVERSO) != 0 {
                    out.extend_from_slice(b"\x1b[7m");
                }
                ultimo_attr = Some(attr);
                ultimo_fg = None;
                ultimo_bg = None;
            }

            if ultimo_fg != Some(fg) {
                let _ = write!(out, "\x1b[38;5;{}m", fg);
                ultimo_fg = Some(fg);
            }
            if ultimo_bg != Some(bg) {
                let _ = write!(out, "\x1b[48;5;{}m", bg);
                ultimo_bg = Some(bg);
            }

            let byte_imprimible = if (0x20..=0x7e).contains(&ch) {
                ch
            } else {
                b' '
            };
            out.push(byte_imprimible);

            cursor_x = x + 1;
            cursor_y = y;
        }
    }

    if !out.is_empty() {
        out.extend_from_slice(b"\x1b[0m");
    }
    out
}

fn leer_pixel_rgba(buf: &[u8], ancho: usize, alto: usize, x: usize, y: usize) -> (u8, u8, u8) {
    if y >= alto {
        return (0, 0, 0);
    }
    let idx = (y * ancho + x) * 4;
    let r = buf[idx];
    let g = buf[idx + 1];
    let b = buf[idx + 2];
    let a = buf[idx + 3];
    match a {
        255 => (r, g, b),
        0 => (0, 0, 0),
        _ => (
            ((u16::from(r) * u16::from(a)) / 255) as u8,
            ((u16::from(g) * u16::from(a)) / 255) as u8,
            ((u16::from(b) * u16::from(a)) / 255) as u8,
        ),
    }
}

/// Renderiza un framebuffer RGBA (4 bytes/píxel) en TrueColor 24-bit usando medios bloques '▀'.
/// Cada celda de terminal representa 2 píxeles verticales (arriba=FG, abajo=BG).
pub fn renderizar_rgba_halfblock_ansi(
    ancho: u16,
    alto: u16,
    anterior: &[u8],
    actual: &[u8],
) -> Vec<u8> {
    let w = ancho as usize;
    let h = alto as usize;
    let tam_esperado = w.saturating_mul(h).saturating_mul(4);
    if tam_esperado == 0 || actual.len() < tam_esperado {
        return Vec::new();
    }

    let completo = anterior.len() != actual.len();
    let filas_term = h.div_ceil(2);
    let mut out = Vec::with_capacity(if completo { w * filas_term * 24 } else { 512 });

    if completo {
        out.extend_from_slice(b"\x1b[0m\x1b[2J\x1b[H");
    }

    let mut ultimo_fg: Option<(u8, u8, u8)> = None;
    let mut ultimo_bg: Option<(u8, u8, u8)> = None;
    let mut cursor_x: usize = usize::MAX;
    let mut cursor_y: usize = usize::MAX;

    for ty in 0..filas_term {
        let y_sup = ty * 2;
        let y_inf = y_sup + 1;
        for x in 0..w {
            let sup = leer_pixel_rgba(actual, w, h, x, y_sup);
            let inf = leer_pixel_rgba(actual, w, h, x, y_inf);
            if !completo {
                let sup_ant = leer_pixel_rgba(anterior, w, h, x, y_sup);
                let inf_ant = leer_pixel_rgba(anterior, w, h, x, y_inf);
                if sup == sup_ant && inf == inf_ant {
                    continue;
                }
            }

            if cursor_y != ty || cursor_x != x {
                let _ = write!(out, "\x1b[{};{}H", ty + 1, x + 1);
            }
            if ultimo_fg != Some(sup) {
                let _ = write!(out, "\x1b[38;2;{};{};{}m", sup.0, sup.1, sup.2);
                ultimo_fg = Some(sup);
            }
            if ultimo_bg != Some(inf) {
                let _ = write!(out, "\x1b[48;2;{};{};{}m", inf.0, inf.1, inf.2);
                ultimo_bg = Some(inf);
            }
            out.extend_from_slice("▀".as_bytes());
            cursor_x = x + 1;
            cursor_y = ty;
        }
    }

    if !out.is_empty() {
        out.extend_from_slice(b"\x1b[0m");
    }
    out
}

/// Decodifica bytes crudos de stdin en eventos LVNC (`TECLA:*`, `RATON:*`, `SALIR`).
pub fn decodificar_entrada_raw(bytes: &[u8]) -> Vec<String> {
    let mut eventos = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            // Ctrl+C o Ctrl+Q -> salir limpiamente del visor
            0x03 | 0x11 => {
                eventos.push("SALIR".to_string());
                i += 1;
            }
            b'\r' | b'\n' => {
                eventos.push("TECLA:ENTER".to_string());
                i += 1;
            }
            b'\t' => {
                eventos.push("TECLA:TAB".to_string());
                i += 1;
            }
            0x7f | 0x08 => {
                eventos.push("TECLA:BACKSPACE".to_string());
                i += 1;
            }
            0x1b => {
                if i + 2 < bytes.len() && bytes[i + 1] == b'[' {
                    // Ratón SGR: ESC [ < btn ; x ; y M/m
                    if bytes[i + 2] == b'<' {
                        let mut fin = i + 3;
                        while fin < bytes.len() && bytes[fin] != b'M' && bytes[fin] != b'm' {
                            fin += 1;
                        }
                        if fin < bytes.len() {
                            if let Ok(sec) = std::str::from_utf8(&bytes[i + 3..fin]) {
                                let partes: Vec<&str> = sec.split(';').collect();
                                if partes.len() == 3 {
                                    let tipo = if bytes[fin] == b'M' { "DOWN" } else { "UP" };
                                    eventos.push(format!(
                                        "RATON:{},{},{},{}",
                                        partes[1], partes[2], partes[0], tipo
                                    ));
                                }
                            }
                            i = fin + 1;
                            continue;
                        }
                    }
                    let tecla = match bytes[i + 2] {
                        b'A' => Some("TECLA:UP"),
                        b'B' => Some("TECLA:DOWN"),
                        b'C' => Some("TECLA:RIGHT"),
                        b'D' => Some("TECLA:LEFT"),
                        b'H' => Some("TECLA:HOME"),
                        b'F' => Some("TECLA:END"),
                        _ => None,
                    };
                    if let Some(t) = tecla {
                        eventos.push(t.to_string());
                        i += 3;
                        continue;
                    }
                }
                eventos.push("TECLA:ESC".to_string());
                i += 1;
            }
            b if (0x20..=0x7e).contains(&b) => {
                eventos.push(format!("TECLA:{}", b as char));
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    eventos
}

#[cfg(unix)]
struct ModoRawTerminal {
    fd: libc::c_int,
    original: libc::termios,
}

#[cfg(unix)]
impl ModoRawTerminal {
    fn activar() -> Result<Self, String> {
        let fd = libc::STDIN_FILENO;
        let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: original es un MaybeUninit<libc::termios> alineado y válido para escritura por tcgetattr.
        let rc = unsafe { libc::tcgetattr(fd, original.as_mut_ptr()) };
        if rc != 0 {
            return Err("No se pudo activar modo raw (¿stdin no es una terminal TTY?)".to_string());
        }
        // SAFETY: tcgetattr devolvió 0, garantizando que toda la estructura termios fue inicializada.
        let original = unsafe { original.assume_init() };
        let mut raw = original;
        raw.c_lflag &= !(libc::ECHO | libc::ICANON | libc::ISIG | libc::IEXTEN);
        raw.c_iflag &= !(libc::IXON | libc::ICRNL | libc::BRKINT | libc::INPCK | libc::ISTRIP);
        raw.c_oflag &= !libc::OPOST;
        raw.c_cc[libc::VMIN] = 0;
        raw.c_cc[libc::VTIME] = 1; // 100ms timeout para permitir salida limpia

        // SAFETY: &raw apunta a un libc::termios completamente inicializado y válido para STDIN_FILENO.
        if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &raw) } != 0 {
            return Err("Error aplicando configuración termios raw".to_string());
        }

        let mut stdout = io::stdout();
        let _ = stdout.write_all(b"\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let _ = stdout.flush();

        Ok(Self { fd, original })
    }
}

#[cfg(unix)]
impl Drop for ModoRawTerminal {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(b"\x1b[?1006l\x1b[?1002l\x1b[?1000l\x1b[?25h\x1b[0m\x1b[?1049l");
        let _ = stdout.flush();
        // SAFETY: self.original fue inicializado en activar() y self.fd es STDIN_FILENO.
        unsafe {
            let _ = libc::tcsetattr(self.fd, libc::TCSAFLUSH, &self.original);
        }
    }
}

fn ruta_lux_home_vnc() -> std::path::PathBuf {
    if let Some(custom) = std::env::var_os("LUX_HOME") {
        return std::path::PathBuf::from(custom);
    }
    if let Some(home) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(home).join(".lux");
    }
    std::path::PathBuf::from(".lux")
}

fn resolver_destino_vnc(destino: &str) -> Result<(String, Option<[u8; TAM_CLAVE_PUB]>), String> {
    let d = destino.trim();
    if d.is_empty() {
        return Err(
            "Debes indicar un destino VNC (ej: 127.0.0.1:9443, lux://nodo.lux/ o relay://ep/@id)"
                .to_string(),
        );
    }
    if let Some(idx) = d.find("/@") {
        if d.starts_with("relay://") {
            let ep = &d[..idx];
            let id_parte = &d[idx + 1..];
            let id_limpio = id_parte.split('/').next().unwrap_or(id_parte);
            let dir = DireccionLuxNet::parsear(&format!("lux://{}/", id_limpio))?;
            let res = dir.resolver(&LibretaLux::nueva())?;
            return Ok((ep.to_string(), Some(res.clave_publica)));
        }
    }
    if let Some(resto) = d.strip_prefix("lux://") {
        if let Some(sin_arroba) = resto.strip_prefix('@') {
            if let Some(idx) = sin_arroba.find('@') {
                let id_hex = &sin_arroba[..idx];
                let ep = sin_arroba[idx + 1..].trim_end_matches('/');
                let dir = DireccionLuxNet::parsear(&format!("lux://@{}/", id_hex))?;
                let res = dir.resolver(&LibretaLux::nueva())?;
                return Ok((ep.to_string(), Some(res.clave_publica)));
            }
        }
        let dir = DireccionLuxNet::parsear(d)?;
        let ruta_libreta = ruta_lux_home_vnc().join("libreta.luxdns");
        let libreta = if ruta_libreta.exists() {
            LibretaLux::cargar_de_archivo(&ruta_libreta)?
        } else {
            LibretaLux::nueva()
        };
        let res = dir.resolver(&libreta)?;
        let ep = res.endpoint.ok_or_else(|| {
            format!(
                "No se encontró endpoint para '{}'. Regístralo con 'lux libreta registrar'",
                d
            )
        })?;
        return Ok((ep, Some(res.clave_publica)));
    }
    Ok((d.to_string(), None))
}

pub fn ejecutar_visor_vnc(destino: &str) -> Result<(), String> {
    let (endpoint, pub_esperada) = resolver_destino_vnc(destino)?;
    let ruta_id = ruta_lux_home_vnc().join("identidad.key");
    let identidad = if ruta_id.exists() {
        IdentidadLux::cargar_de_archivo(&ruta_id)?
    } else {
        IdentidadLux::generar()?
    };

    let canal = CanalLxp::conectar(
        &endpoint,
        &identidad,
        pub_esperada.as_ref(),
        Duration::from_secs(10),
    )?;
    let (mut emisor, mut receptor) = canal.dividir()?;

    // Suscribirse al stream de pantalla en flujo 1
    emisor.enviar_peticion(&PeticionLxp::suscribir(1, "/pantalla"))?;

    #[cfg(unix)]
    let _raw_guard = ModoRawTerminal::activar()?;

    let detener = Arc::new(AtomicBool::new(false));
    let detener_in = Arc::clone(&detener);

    // Hilo de entrada: lee teclado/ratón en modo raw y los manda por ENVIAR /entrada
    let hilo_entrada = thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut buf = [0u8; 64];
        while !detener_in.load(Ordering::Relaxed) {
            match stdin.read(&mut buf) {
                Ok(0) => continue,
                Ok(n) => {
                    for ev in decodificar_entrada_raw(&buf[..n]) {
                        let es_salir = ev == "SALIR";
                        let _ = emisor.enviar_peticion(&PeticionLxp::enviar(
                            2,
                            "/entrada",
                            "text/plain",
                            ev.into_bytes(),
                        ));
                        if es_salir {
                            detener_in.store(true, Ordering::Relaxed);
                            emisor.cerrar();
                            return;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        emisor.cerrar();
    });

    let mut cabecera = CabeceraLvnc::celdas(80, 24);
    let mut fb_actual: Vec<u8> = Vec::new();
    let mut fb_anterior: Vec<u8> = Vec::new();
    let mut stdout = io::stdout();

    while !detener.load(Ordering::Relaxed) {
        match receptor.recibir_respuesta_timeout(100) {
            Ok(Some(resp)) => {
                if resp.estado == EstadoLxp::FinFlujo {
                    break;
                }
                if resp.tipo_contenido == MIME_LVNC_INFO {
                    if let Ok(cab) = CabeceraLvnc::deserializar(&resp.cuerpo) {
                        cabecera = cab;
                        fb_anterior.clear();
                    }
                    continue;
                }
                if resp.tipo_contenido == MIME_LMDF
                    && aplicar_delta_memoria(&mut fb_actual, &resp.cuerpo).is_ok()
                {
                    let ansi = match cabecera.modo {
                        ModoLvnc::Celdas => renderizar_celdas_ansi(
                            cabecera.ancho,
                            cabecera.alto,
                            &fb_anterior,
                            &fb_actual,
                        ),
                        ModoLvnc::Rgba => renderizar_rgba_halfblock_ansi(
                            cabecera.ancho,
                            cabecera.alto,
                            &fb_anterior,
                            &fb_actual,
                        ),
                    };
                    if !ansi.is_empty() {
                        let _ = stdout.write_all(&ansi);
                        let _ = stdout.flush();
                    }
                    fb_anterior.clear();
                    fb_anterior.extend_from_slice(&fb_actual);
                }
            }
            Ok(None) => continue,
            Err(_) => break,
        }
    }

    detener.store(true, Ordering::Relaxed);
    let _ = hilo_entrada.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Capacidades;
    use crate::kernel::{NucleoLux, PoliticaReinicio};
    use crate::lxp::RespuestaLxp;
    use std::net::TcpListener;

    #[test]
    fn test_v37_vnc_cabecera_roundtrip() {
        let cab = CabeceraLvnc::celdas(80, 24);
        let bytes = cab.serializar();
        assert_eq!(&bytes[0..4], b"LVNC");
        let rec = CabeceraLvnc::deserializar(&bytes).unwrap();
        assert_eq!(rec, cab);
        assert_eq!(rec.stride, 320);
    }

    #[test]
    fn test_v37_vnc_render_diferencial_ansi() {
        // Pantalla pequeña 4x2 (8 celdas = 32 bytes)
        let mut f1 = vec![0u8; 32];
        // Celda (0,0) = 'A', fg=15, bg=0, attr=negrita
        f1[0..4].copy_from_slice(&[b'A', 15, 0, ATTR_NEGRITA]);
        let ansi1 = renderizar_celdas_ansi(4, 2, &[], &f1);
        let s1 = String::from_utf8(ansi1).unwrap();
        assert!(s1.contains("\x1b[2J\x1b[H"));
        assert!(s1.contains("A"));

        // Cambiar solo celda (2,1) -> offset = (1*4 + 2)*4 = 24
        let mut f2 = f1.clone();
        f2[24..28].copy_from_slice(&[b'@', 10, 0, 0]);
        let ansi2 = renderizar_celdas_ansi(4, 2, &f1, &f2);
        let s2 = String::from_utf8(ansi2).unwrap();
        assert!(
            !s2.contains("\x1b[2J"),
            "El render diferencial no debe limpiar toda la pantalla"
        );
        assert!(
            s2.contains("\x1b[2;3H"),
            "Debe mover cursor a fila 2, col 3"
        );
        assert!(s2.contains("@"));
    }

    #[test]
    fn test_v37_vnc_decodificador_teclas_y_raton() {
        let evs = decodificar_entrada_raw(b"\x1b[A\x1b[C\x1b[<0;12;5M\r\x11");
        assert_eq!(
            evs,
            vec![
                "TECLA:UP",
                "TECLA:RIGHT",
                "RATON:12,5,0,DOWN",
                "TECLA:ENTER",
                "SALIR"
            ]
        );
    }

    #[test]
    fn test_v37_vnc_flujo_completo_lxp_lmdf() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let srv_id_bg = Arc::clone(&srv_id);
        let h_srv = thread::spawn(move || {
            let k = NucleoLux::por_defecto();
            let pid = k
                .registrar_proceso(
                    None,
                    "lux://proc/vnc",
                    Capacidades::default(),
                    0,
                    PoliticaReinicio::Nunca,
                )
                .unwrap();
            k.mem_crear(pid, "lux://mem/fb", 4 * 2 * 4).unwrap();
            k.mem_escribir(pid, "lux://mem/fb", 0, &[b'H', 15, 0, 0])
                .unwrap();
            k.mem_presentar(pid, "lux://mem/fb").unwrap();
            let d1 = k.mem_delta(pid, "lux://mem/fb", 0).unwrap();

            k.mem_escribir(pid, "lux://mem/fb", 16, &[b'X', 10, 0, ATTR_INVERSO])
                .unwrap();
            k.mem_presentar(pid, "lux://mem/fb").unwrap();
            let d2 = k.mem_delta(pid, "lux://mem/fb", 1).unwrap();

            let (stream, _) = listener.accept().unwrap();
            let canal =
                CanalLxp::aceptar(stream, &srv_id_bg, None, Duration::from_secs(3)).unwrap();
            let (mut tx, mut rx) = canal.dividir().unwrap();

            let sub = rx.recibir_peticion_timeout(2000).unwrap().unwrap();
            assert_eq!(sub.ruta, "/pantalla");

            tx.enviar_respuesta(&RespuestaLxp::evento(
                sub.id_flujo,
                MIME_LVNC_INFO,
                CabeceraLvnc::celdas(4, 2).serializar().to_vec(),
            ))
            .unwrap();
            tx.enviar_respuesta(&RespuestaLxp::evento(sub.id_flujo, MIME_LMDF, d1))
                .unwrap();
            tx.enviar_respuesta(&RespuestaLxp::evento(sub.id_flujo, MIME_LMDF, d2))
                .unwrap();

            let tecla = rx.recibir_peticion_timeout(2000).unwrap().unwrap();
            tx.enviar_respuesta(&RespuestaLxp::fin_flujo(sub.id_flujo))
                .unwrap();
            String::from_utf8(tecla.cuerpo).unwrap()
        });

        let canal_cli = CanalLxp::conectar(
            &addr,
            &cli_id,
            Some(srv_id.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();
        let (mut tx, mut rx) = canal_cli.dividir().unwrap();
        tx.enviar_peticion(&PeticionLxp::suscribir(1, "/pantalla"))
            .unwrap();

        let r_info = rx.recibir_respuesta_timeout(2000).unwrap().unwrap();
        let cab = CabeceraLvnc::deserializar(&r_info.cuerpo).unwrap();
        assert_eq!((cab.ancho, cab.alto), (4, 2));

        let r_f1 = rx.recibir_respuesta_timeout(2000).unwrap().unwrap();
        let mut fb = Vec::new();
        assert_eq!(aplicar_delta_memoria(&mut fb, &r_f1.cuerpo).unwrap(), 1);
        assert_eq!(fb[0], b'H');

        let r_f2 = rx.recibir_respuesta_timeout(2000).unwrap().unwrap();
        assert_eq!(aplicar_delta_memoria(&mut fb, &r_f2.cuerpo).unwrap(), 2);
        assert_eq!(fb[16], b'X');

        tx.enviar_peticion(&PeticionLxp::enviar(
            2,
            "/entrada",
            "text/plain",
            b"TECLA:RIGHT".to_vec(),
        ))
        .unwrap();
        let fin = rx.recibir_respuesta_timeout(2000).unwrap().unwrap();
        assert_eq!(fin.estado, EstadoLxp::FinFlujo);

        assert_eq!(h_srv.join().unwrap(), "TECLA:RIGHT");
    }

    #[test]
    fn test_v38_vnc_rgba_cabecera_binaria_y_texto() {
        let cab = CabeceraLvnc::rgba(64, 48);
        let bin = cab.serializar();
        assert_eq!(CabeceraLvnc::deserializar(&bin).unwrap(), cab);
        assert_eq!(
            CabeceraLvnc::deserializar(b"LVNC1:RGBA:64x48").unwrap(),
            cab
        );
        assert_eq!(
            CabeceraLvnc::deserializar(b"LVNC1:CELDAS:80x24").unwrap(),
            CabeceraLvnc::celdas(80, 24)
        );
    }

    #[test]
    fn test_v38_vnc_rgba_render_halfblock_diferencial() {
        // Lienzo 2x3 RGBA (altura impar -> 2 filas de terminal con '▀')
        let mut f1 = vec![0u8; 2 * 3 * 4];
        // Píxel (0,0) rojo opaco; píxel (0,1) azul 50% alpha
        f1[0..4].copy_from_slice(&[255, 0, 0, 255]);
        f1[8..12].copy_from_slice(&[0, 0, 200, 128]);
        // Píxel (1,2) verde opaco (fila impar inferior -> bg negro)
        f1[20..24].copy_from_slice(&[0, 255, 0, 255]);

        let ansi1 = renderizar_rgba_halfblock_ansi(2, 3, &[], &f1);
        let s1 = String::from_utf8(ansi1).unwrap();
        assert!(s1.contains("\x1b[2J\x1b[H"));
        assert!(s1.contains("\x1b[38;2;255;0;0m"));
        assert!(s1.contains("\x1b[48;2;0;0;100m"));
        assert!(s1.contains("▀"));

        // Delta de un solo píxel en (1,1) -> celda (col 2, fila 1)
        let mut f2 = f1.clone();
        f2[12..16].copy_from_slice(&[10, 20, 30, 255]);
        let ansi2 = renderizar_rgba_halfblock_ansi(2, 3, &f1, &f2);
        let s2 = String::from_utf8(ansi2).unwrap();
        assert!(!s2.contains("\x1b[2J"));
        assert!(s2.contains("\x1b[1;2H"));
        assert!(s2.contains("\x1b[48;2;10;20;30m"));
    }

    #[test]
    fn test_v38_vnc_rgba_flujo_completo_lxp_lmdf() {
        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let srv_id_bg = Arc::clone(&srv_id);
        let h_srv = thread::spawn(move || {
            let k = NucleoLux::por_defecto();
            let pid = k
                .registrar_proceso(
                    None,
                    "lux://proc/rgba_srv",
                    Capacidades::default(),
                    0,
                    PoliticaReinicio::Nunca,
                )
                .unwrap();
            k.mem_crear(pid, "lux://mem/rgba_fb", 4 * 4 * 4).unwrap();
            k.mem_escribir(pid, "lux://mem/rgba_fb", 0, &[255, 128, 0, 255])
                .unwrap();
            k.mem_presentar(pid, "lux://mem/rgba_fb").unwrap();
            let d1 = k.mem_delta(pid, "lux://mem/rgba_fb", 0).unwrap();

            let (stream, _) = listener.accept().unwrap();
            let canal =
                CanalLxp::aceptar(stream, &srv_id_bg, None, Duration::from_secs(3)).unwrap();
            let (mut tx, mut rx) = canal.dividir().unwrap();
            let sub = rx.recibir_peticion_timeout(2000).unwrap().unwrap();
            tx.enviar_respuesta(&RespuestaLxp::evento(
                sub.id_flujo,
                MIME_LVNC_INFO,
                b"LVNC1:RGBA:4x4".to_vec(),
            ))
            .unwrap();
            tx.enviar_respuesta(&RespuestaLxp::evento(sub.id_flujo, MIME_LMDF, d1))
                .unwrap();
            tx.enviar_respuesta(&RespuestaLxp::fin_flujo(sub.id_flujo))
                .unwrap();
        });

        let canal_cli = CanalLxp::conectar(
            &addr,
            &cli_id,
            Some(srv_id.clave_publica()),
            Duration::from_secs(3),
        )
        .unwrap();
        let (mut tx, mut rx) = canal_cli.dividir().unwrap();
        tx.enviar_peticion(&PeticionLxp::suscribir(1, "/pantalla"))
            .unwrap();

        let info = rx.recibir_respuesta_timeout(2000).unwrap().unwrap();
        let cab = CabeceraLvnc::deserializar(&info.cuerpo).unwrap();
        assert_eq!(cab, CabeceraLvnc::rgba(4, 4));

        let frame = rx.recibir_respuesta_timeout(2000).unwrap().unwrap();
        let mut fb = Vec::new();
        aplicar_delta_memoria(&mut fb, &frame.cuerpo).unwrap();
        let ansi = renderizar_rgba_halfblock_ansi(cab.ancho, cab.alto, &[], &fb);
        assert!(String::from_utf8(ansi)
            .unwrap()
            .contains("\x1b[38;2;255;128;0m"));

        h_srv.join().unwrap();
    }
}
