#![allow(dead_code)]

use crate::ast::Capacidades;
use ring::digest::{digest, SHA256};
use std::fs;
use std::path::Path;

const MAGIA_LUXREC: &[u8; 8] = b"LUXREC01";
pub const MAX_SNAPSHOTS_CAJA_NEGRA: usize = 256;
pub const SENAL_DETENER_REBOBINADO: &str = "__LUX_REBOBINAR_DETENIDO__";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotMemoria {
    pub paso: u32,
    pub heap_ptr: u32,
    pub paginas_wasm: u32,
    pub sha256_hex: String,
    pub datos_activos: Vec<u8>,
}

impl SnapshotMemoria {
    pub fn capturar(paso: u32, memoria: &[u8], heap_ptr: u32) -> Self {
        let paginas_wasm = (memoria.len() / 65536) as u32;
        let limite = (heap_ptr as usize).min(memoria.len());
        let datos_activos = memoria[..limite].to_vec();
        let d = digest(&SHA256, &datos_activos);
        let mut sha256_hex = String::with_capacity(64);
        for b in d.as_ref() {
            sha256_hex.push_str(&format!("{:02x}", b));
        }
        Self {
            paso,
            heap_ptr,
            paginas_wasm,
            sha256_hex,
            datos_activos,
        }
    }

    pub fn verificar_integridad(&self) -> bool {
        let d = digest(&SHA256, &self.datos_activos);
        let mut hex = String::with_capacity(64);
        for b in d.as_ref() {
            hex.push_str(&format!("{:02x}", b));
        }
        hex == self.sha256_hex
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResultadoEvento {
    Vacio,
    Entero(i64),
    Texto(String),
    Bytes(Vec<u8>),
    Mapa(Vec<(String, String)>),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventoCajaNegra {
    pub paso: u32,
    pub op: String,
    pub detalle: String,
    pub resultado: ResultadoEvento,
    pub heap_ptr: u32,
}

#[derive(Debug, Clone)]
pub struct GrabacionCajaNegra {
    pub programa: String,
    pub wasm_bytes: Vec<u8>,
    pub caps: Capacidades,
    pub args: Vec<String>,
    pub eventos: Vec<EventoCajaNegra>,
    pub snapshots: Vec<SnapshotMemoria>,
    pub salida_consola: Vec<u8>,
    pub error_final: Option<String>,
}

impl GrabacionCajaNegra {
    pub fn nueva(
        programa: impl Into<String>,
        wasm_bytes: Vec<u8>,
        caps: Capacidades,
        args: Vec<String>,
    ) -> Self {
        Self {
            programa: programa.into(),
            wasm_bytes,
            caps,
            args,
            eventos: Vec::new(),
            snapshots: Vec::new(),
            salida_consola: Vec::new(),
            error_final: None,
        }
    }

    pub fn registrar(
        &mut self,
        op: &str,
        detalle: String,
        resultado: ResultadoEvento,
        heap_ptr: u32,
        memoria_para_snapshot: Option<&[u8]>,
    ) -> u32 {
        let paso = self.eventos.len() as u32;
        self.eventos.push(EventoCajaNegra {
            paso,
            op: op.to_string(),
            detalle,
            resultado,
            heap_ptr,
        });
        if let Some(mem) = memoria_para_snapshot {
            if self.snapshots.len() < MAX_SNAPSHOTS_CAJA_NEGRA {
                self.snapshots
                    .push(SnapshotMemoria::capturar(paso, mem, heap_ptr));
            }
        }
        paso
    }

    pub fn guardar_archivo(&self, ruta: &Path) -> Result<(), String> {
        let bytes = self.serializar();
        fs::write(ruta, bytes)
            .map_err(|e| format!("Error guardando grabación '{}': {}", ruta.display(), e))
    }

    pub fn cargar_archivo(ruta: &Path) -> Result<Self, String> {
        let bytes = fs::read(ruta)
            .map_err(|e| format!("Error leyendo grabación '{}': {}", ruta.display(), e))?;
        Self::deserializar(&bytes)
    }

    pub fn serializar(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIA_LUXREC);
        w_str(&mut out, &self.programa);
        w_bytes(&mut out, &self.wasm_bytes);
        w_caps(&mut out, &self.caps);
        w_vec_str(&mut out, &self.args);

        w_u32(&mut out, self.eventos.len() as u32);
        for ev in &self.eventos {
            w_u32(&mut out, ev.paso);
            w_str(&mut out, &ev.op);
            w_str(&mut out, &ev.detalle);
            w_u32(&mut out, ev.heap_ptr);
            match &ev.resultado {
                ResultadoEvento::Vacio => out.push(0),
                ResultadoEvento::Entero(n) => {
                    out.push(1);
                    out.extend_from_slice(&n.to_le_bytes());
                }
                ResultadoEvento::Texto(s) => {
                    out.push(2);
                    w_str(&mut out, s);
                }
                ResultadoEvento::Bytes(b) => {
                    out.push(3);
                    w_bytes(&mut out, b);
                }
                ResultadoEvento::Mapa(pares) => {
                    out.push(4);
                    w_u32(&mut out, pares.len() as u32);
                    for (k, v) in pares {
                        w_str(&mut out, k);
                        w_str(&mut out, v);
                    }
                }
                ResultadoEvento::Error(msg) => {
                    out.push(5);
                    w_str(&mut out, msg);
                }
            }
        }

        w_u32(&mut out, self.snapshots.len() as u32);
        for snap in &self.snapshots {
            w_u32(&mut out, snap.paso);
            w_u32(&mut out, snap.heap_ptr);
            w_u32(&mut out, snap.paginas_wasm);
            w_str(&mut out, &snap.sha256_hex);
            w_bytes(&mut out, &snap.datos_activos);
        }

        w_bytes(&mut out, &self.salida_consola);
        match &self.error_final {
            None => out.push(0),
            Some(err) => {
                out.push(1);
                w_str(&mut out, err);
            }
        }
        out
    }

    pub fn deserializar(data: &[u8]) -> Result<Self, String> {
        if data.len() < MAGIA_LUXREC.len() || &data[..8] != MAGIA_LUXREC {
            return Err("Archivo .luxrec inválido o versión no soportada".to_string());
        }
        let mut c = CursorBytes { data, pos: 8 };
        let programa = c.r_str()?;
        let wasm_bytes = c.r_bytes()?;
        let caps = c.r_caps()?;
        let args = c.r_vec_str()?;

        let num_ev = c.r_u32()? as usize;
        let mut eventos = Vec::with_capacity(num_ev);
        for _ in 0..num_ev {
            let paso = c.r_u32()?;
            let op = c.r_str()?;
            let detalle = c.r_str()?;
            let heap_ptr = c.r_u32()?;
            let tag = c.r_u8()?;
            let resultado = match tag {
                0 => ResultadoEvento::Vacio,
                1 => ResultadoEvento::Entero(c.r_i64()?),
                2 => ResultadoEvento::Texto(c.r_str()?),
                3 => ResultadoEvento::Bytes(c.r_bytes()?),
                4 => {
                    let n = c.r_u32()? as usize;
                    let mut pares = Vec::with_capacity(n);
                    for _ in 0..n {
                        pares.push((c.r_str()?, c.r_str()?));
                    }
                    ResultadoEvento::Mapa(pares)
                }
                5 => ResultadoEvento::Error(c.r_str()?),
                _ => return Err(format!("Tipo de resultado desconocido en .luxrec: {}", tag)),
            };
            eventos.push(EventoCajaNegra {
                paso,
                op,
                detalle,
                resultado,
                heap_ptr,
            });
        }

        let num_snap = c.r_u32()? as usize;
        let mut snapshots = Vec::with_capacity(num_snap);
        for _ in 0..num_snap {
            let paso = c.r_u32()?;
            let heap_ptr = c.r_u32()?;
            let paginas_wasm = c.r_u32()?;
            let sha256_hex = c.r_str()?;
            let datos_activos = c.r_bytes()?;
            let snap = SnapshotMemoria {
                paso,
                heap_ptr,
                paginas_wasm,
                sha256_hex,
                datos_activos,
            };
            if !snap.verificar_integridad() {
                return Err(format!(
                    "Snapshot del paso {} corrupto (falló verificación SHA-256)",
                    paso
                ));
            }
            snapshots.push(snap);
        }

        let salida_consola = c.r_bytes()?;
        let error_final = match c.r_u8()? {
            0 => None,
            1 => Some(c.r_str()?),
            t => return Err(format!("Marcador error_final inválido en .luxrec: {}", t)),
        };

        Ok(Self {
            programa,
            wasm_bytes,
            caps,
            args,
            eventos,
            snapshots,
            salida_consola,
            error_final,
        })
    }

    pub fn formatear_linea_tiempo(&self) -> String {
        let mut out = String::new();
        out.push_str("=== Caja Negra WASM (Lux Time-Travel) ===\n");
        out.push_str(&format!("Programa  : {}\n", self.programa));
        out.push_str(&format!("WASM      : {} bytes\n", self.wasm_bytes.len()));
        out.push_str(&format!(
            "Permisos  : {}\n",
            self.caps.serializar_permisos()
        ));
        out.push_str(&format!(
            "Eventos   : {} | Snapshots: {}\n",
            self.eventos.len(),
            self.snapshots.len()
        ));
        if let Some(err) = &self.error_final {
            out.push_str(&format!("Estado    : FALLO -> {}\n", err));
        } else {
            out.push_str("Estado    : OK (terminó sin errores no capturados)\n");
        }
        out.push_str("\nLínea de tiempo:\n");
        for ev in &self.eventos {
            let res_str = match &ev.resultado {
                ResultadoEvento::Vacio => "()".to_string(),
                ResultadoEvento::Entero(n) => format!("{}", n),
                ResultadoEvento::Texto(s) => truncar(s, 48),
                ResultadoEvento::Bytes(b) => format!("bytes[{}]", b.len()),
                ResultadoEvento::Mapa(p) => {
                    let ruta = p.iter().find(|(k, _)| k == "ruta").map(|(_, v)| v.as_str());
                    let metodo = p
                        .iter()
                        .find(|(k, _)| k == "metodo")
                        .map(|(_, v)| v.as_str());
                    match (metodo, ruta) {
                        (Some(m), Some(r)) => format!("{} {} ({} campos)", m, r, p.len()),
                        _ => format!("mapa[{} campos]", p.len()),
                    }
                }
                ResultadoEvento::Error(e) => format!("ERROR: {}", truncar(e, 48)),
            };
            let det = if ev.detalle.is_empty() {
                String::new()
            } else {
                format!(" [{}]", truncar(&ev.detalle, 36))
            };
            out.push_str(&format!(
                "  #{:04} {:<18}{} -> {}  (heap={}B)\n",
                ev.paso, ev.op, det, res_str, ev.heap_ptr
            ));
        }
        out
    }
}

pub struct ReproductorCajaNegra {
    pub eventos: Vec<EventoCajaNegra>,
    pub cursor: usize,
    pub detener_en_paso: Option<usize>,
    pub detenido_en_corte: bool,
}

impl ReproductorCajaNegra {
    pub fn nuevo(eventos: Vec<EventoCajaNegra>, detener_en_paso: Option<usize>) -> Self {
        Self {
            eventos,
            cursor: 0,
            detener_en_paso,
            detenido_en_corte: false,
        }
    }

    pub fn siguiente(&mut self, op_esperada: &str) -> Result<ResultadoEvento, String> {
        if let Some(limite) = self.detener_en_paso {
            if self.cursor >= limite {
                self.detenido_en_corte = true;
                return Err(SENAL_DETENER_REBOBINADO.to_string());
            }
        }
        let Some(ev) = self.eventos.get(self.cursor) else {
            self.detenido_en_corte = true;
            return Err(SENAL_DETENER_REBOBINADO.to_string());
        };
        if ev.op != op_esperada {
            return Err(format!(
                "divergencia de determinismo en paso #{}: se esperaba '{}' pero el código ejecutó '{}'",
                ev.paso, ev.op, op_esperada
            ));
        }
        self.cursor += 1;
        Ok(ev.resultado.clone())
    }
}

#[allow(clippy::large_enum_variant)]
pub enum ModoCajaNegra {
    Inactivo,
    Grabar(GrabacionCajaNegra),
    Reproducir(ReproductorCajaNegra),
}

fn truncar(s: &str, max: usize) -> String {
    let limpia = s.replace('\n', "\\n").replace('\r', "");
    if limpia.chars().count() <= max {
        limpia
    } else {
        let mut t: String = limpia.chars().take(max.saturating_sub(3)).collect();
        t.push_str("...");
        t
    }
}

fn w_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn w_bytes(out: &mut Vec<u8>, b: &[u8]) {
    w_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

fn w_str(out: &mut Vec<u8>, s: &str) {
    w_bytes(out, s.as_bytes());
}

fn w_vec_str(out: &mut Vec<u8>, v: &[String]) {
    w_u32(out, v.len() as u32);
    for s in v {
        w_str(out, s);
    }
}

fn w_bool(out: &mut Vec<u8>, b: bool) {
    out.push(if b { 1 } else { 0 });
}

fn w_caps(out: &mut Vec<u8>, c: &Capacidades) {
    w_bool(out, c.consola);
    w_bool(out, c.teclado);
    w_bool(out, c.archivos);
    w_bool(out, c.archivos_libre);
    w_vec_str(out, &c.rutas_archivos);
    w_bool(out, c.sistema);
    w_bool(out, c.sistema_libre);
    w_vec_str(out, &c.comandos_sistema);
    w_bool(out, c.entorno);
    w_bool(out, c.entorno_libre);
    w_vec_str(out, &c.vars_entorno);
    w_bool(out, c.tiempo);
    w_bool(out, c.cronos);
    w_bool(out, c.cripto);
    w_bool(out, c.red);
    w_bool(out, c.red_libre);
    w_vec_str(out, &c.destinos_red);
    w_bool(out, c.base_datos);
    w_bool(out, c.base_datos_libre);
    w_vec_str(out, &c.rutas_base_datos);
    w_bool(out, c.estado);
    w_bool(out, c.kernel);
    w_bool(out, c.kernel_libre);
    w_vec_str(out, &c.rutas_kernel);
    w_bool(out, c.luxnet);
    w_bool(out, c.luxnet_libre);
    w_vec_str(out, &c.destinos_luxnet);
    w_bool(out, c.puente);
    w_bool(out, c.puente_libre);
    w_vec_str(out, &c.runtimes_puente);
    w_bool(out, c.docker);
    w_bool(out, c.docker_libre);
    w_vec_str(out, &c.imagenes_docker);
}

struct CursorBytes<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> CursorBytes<'a> {
    fn r_u8(&mut self) -> Result<u8, String> {
        if self.pos >= self.data.len() {
            return Err("EOF inesperado leyendo .luxrec".to_string());
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn r_bool(&mut self) -> Result<bool, String> {
        Ok(self.r_u8()? != 0)
    }

    fn r_u32(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.data.len() {
            return Err("EOF inesperado leyendo u32 en .luxrec".to_string());
        }
        let v = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(v)
    }

    fn r_i64(&mut self) -> Result<i64, String> {
        if self.pos + 8 > self.data.len() {
            return Err("EOF inesperado leyendo i64 en .luxrec".to_string());
        }
        let v = i64::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
            self.data[self.pos + 4],
            self.data[self.pos + 5],
            self.data[self.pos + 6],
            self.data[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(v)
    }

    fn r_bytes(&mut self) -> Result<Vec<u8>, String> {
        let len = self.r_u32()? as usize;
        if self.pos + len > self.data.len() {
            return Err("EOF inesperado leyendo bloque binario en .luxrec".to_string());
        }
        let out = self.data[self.pos..self.pos + len].to_vec();
        self.pos += len;
        Ok(out)
    }

    fn r_str(&mut self) -> Result<String, String> {
        let b = self.r_bytes()?;
        String::from_utf8(b).map_err(|_| "Cadena UTF-8 inválida en .luxrec".to_string())
    }

    fn r_vec_str(&mut self) -> Result<Vec<String>, String> {
        let n = self.r_u32()? as usize;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.r_str()?);
        }
        Ok(out)
    }

    fn r_caps(&mut self) -> Result<Capacidades, String> {
        Ok(Capacidades {
            consola: self.r_bool()?,
            teclado: self.r_bool()?,
            archivos: self.r_bool()?,
            archivos_libre: self.r_bool()?,
            rutas_archivos: self.r_vec_str()?,
            sistema: self.r_bool()?,
            sistema_libre: self.r_bool()?,
            comandos_sistema: self.r_vec_str()?,
            entorno: self.r_bool()?,
            entorno_libre: self.r_bool()?,
            vars_entorno: self.r_vec_str()?,
            tiempo: self.r_bool()?,
            cronos: self.r_bool()?,
            cripto: self.r_bool()?,
            red: self.r_bool()?,
            red_libre: self.r_bool()?,
            destinos_red: self.r_vec_str()?,
            base_datos: self.r_bool()?,
            base_datos_libre: self.r_bool()?,
            rutas_base_datos: self.r_vec_str()?,
            estado: self.r_bool()?,
            kernel: self.r_bool()?,
            kernel_libre: self.r_bool()?,
            rutas_kernel: self.r_vec_str()?,
            luxnet: self.r_bool()?,
            luxnet_libre: self.r_bool()?,
            destinos_luxnet: self.r_vec_str()?,
            puente: self.r_bool()?,
            puente_libre: self.r_bool()?,
            runtimes_puente: self.r_vec_str()?,
            docker: self.r_bool()?,
            docker_libre: self.r_bool()?,
            imagenes_docker: self.r_vec_str()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_luxrec_y_verificacion_sha256() {
        let mut caps = Capacidades {
            consola: true,
            cripto: true,
            ..Default::default()
        };
        caps.agregar_base_datos(Some(":memory:"));

        let mut rec = GrabacionCajaNegra::nueva(
            "api.lux",
            vec![0x00, 0x61, 0x73, 0x6d],
            caps,
            vec!["--prod".to_string()],
        );
        let mem_falsa = vec![0x42u8; 65536];
        rec.registrar(
            "uuid_v4",
            String::new(),
            ResultadoEvento::Texto("550e8400-e29b-41d4-a716-446655440000".to_string()),
            1024,
            Some(&mem_falsa),
        );
        rec.registrar(
            "http_aceptar",
            "srv=1".to_string(),
            ResultadoEvento::Mapa(vec![
                ("metodo".to_string(), "POST".to_string()),
                ("ruta".to_string(), "/login".to_string()),
            ]),
            2048,
            Some(&mem_falsa),
        );
        rec.salida_consola = b"OK\n".to_vec();
        rec.error_final = Some("fallo simulado".to_string());

        let bin = rec.serializar();
        let rec2 = GrabacionCajaNegra::deserializar(&bin).expect("deserializar .luxrec");
        assert_eq!(rec2.programa, "api.lux");
        assert_eq!(rec2.eventos.len(), 2);
        assert_eq!(rec2.snapshots.len(), 2);
        assert!(rec2.snapshots[0].verificar_integridad());
        assert_eq!(rec2.error_final.as_deref(), Some("fallo simulado"));
        assert!(rec2.formatear_linea_tiempo().contains("POST /login"));
    }
}
