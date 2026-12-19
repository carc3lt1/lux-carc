use super::salud::proceso_vivo;
use super::supervisor::ServicioSupervisado;
use super::*;
use crate::red::escapar_json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

pub(super) fn serializar_estado_json(rep: &ReporteEstadoSupervisor) -> String {
    let mut out = String::new();
    out.push_str("{\n");
    out.push_str(&format!("  \"supervisor_pid\": {},\n", rep.supervisor_pid));
    out.push_str(&format!(
        "  \"supervisor_activo\": {},\n",
        rep.supervisor_activo
    ));
    out.push_str(&format!(
        "  \"manifiesto\": {},\n",
        escapar_json(&rep.manifiesto)
    ));
    out.push_str(&format!("  \"actualizado_en\": {},\n", rep.actualizado_en));
    out.push_str("  \"servicios\": [\n");
    for (idx, s) in rep.servicios.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"nombre\": {},\n", escapar_json(&s.nombre)));
        match s.pid {
            Some(p) => out.push_str(&format!("      \"pid\": {},\n", p)),
            None => out.push_str("      \"pid\": null,\n"),
        }
        out.push_str(&format!("      \"estado\": {},\n", escapar_json(&s.estado)));
        out.push_str(&format!(
            "      \"politica_reinicio\": {},\n",
            escapar_json(&s.politica_reinicio)
        ));
        out.push_str(&format!("      \"reinicios\": {},\n", s.reinicios));
        match s.ultimo_codigo_salida {
            Some(c) => out.push_str(&format!("      \"ultimo_codigo_salida\": {},\n", c)),
            None => out.push_str("      \"ultimo_codigo_salida\": null,\n"),
        }
        match &s.ultimo_error {
            Some(err) => out.push_str(&format!("      \"ultimo_error\": {},\n", escapar_json(err))),
            None => out.push_str("      \"ultimo_error\": null,\n"),
        }
        out.push_str(&format!(
            "      \"salud_tipo\": {},\n",
            escapar_json(&s.salud_tipo)
        ));
        out.push_str(&format!(
            "      \"salud_estado\": {},\n",
            escapar_json(&s.salud_estado)
        ));
        match s.ultima_salud_ok {
            Some(t) => out.push_str(&format!("      \"ultima_salud_ok\": {},\n", t)),
            None => out.push_str("      \"ultima_salud_ok\": null,\n"),
        }
        match s.iniciado_en {
            Some(t) => out.push_str(&format!("      \"iniciado_en\": {},\n", t)),
            None => out.push_str("      \"iniciado_en\": null,\n"),
        }
        out.push_str(&format!(
            "      \"ruta_log\": {}\n",
            escapar_json(&s.ruta_log)
        ));
        if idx + 1 < rep.servicios.len() {
            out.push_str("    },\n");
        } else {
            out.push_str("    }\n");
        }
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

#[derive(Debug, Clone)]
pub(super) enum JsonVal {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(BTreeMap<String, JsonVal>),
}

impl JsonVal {
    fn as_obj(&self) -> Option<&BTreeMap<String, JsonVal>> {
        match self {
            JsonVal::Obj(m) => Some(m),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_i64(&self) -> Option<i64> {
        match self {
            JsonVal::Num(n) => Some(*n),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(a) => Some(a),
            _ => None,
        }
    }
}

pub(super) struct ParserJson<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ParserJson<'a> {
    fn nuevo(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn saltar_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parsear(&mut self) -> Result<JsonVal, String> {
        self.saltar_ws();
        let val = self.parsear_valor()?;
        self.saltar_ws();
        if self.pos < self.bytes.len() {
            return Err("Contenido inesperado al final de JSON".to_string());
        }
        Ok(val)
    }

    fn parsear_valor(&mut self) -> Result<JsonVal, String> {
        self.saltar_ws();
        let &b = self.bytes.get(self.pos).ok_or("Fin inesperado en JSON")?;
        match b {
            b'{' => self.parsear_obj(),
            b'[' => self.parsear_arr(),
            b'"' => Ok(JsonVal::Str(self.parsear_str()?)),
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(JsonVal::Bool(true))
                } else {
                    Err("Token JSON inválido".to_string())
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(JsonVal::Bool(false))
                } else {
                    Err("Token JSON inválido".to_string())
                }
            }
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(JsonVal::Null)
                } else {
                    Err("Token JSON inválido".to_string())
                }
            }
            b'-' | b'0'..=b'9' => self.parsear_num(),
            _ => Err(format!("Carácter JSON inesperado '{}'", b as char)),
        }
    }

    fn parsear_str(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("Se esperaba '\"'".to_string());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos).ok_or("Escape JSON incompleto")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'u' => {
                        if self.pos + 4 > self.bytes.len() {
                            return Err("Escape \\u incompleto en JSON".to_string());
                        }
                        let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                            .map_err(|_| "Escape \\u inválido".to_string())?;
                        let code = u32::from_str_radix(hex, 16)
                            .map_err(|_| "Escape \\u inválido".to_string())?;
                        self.pos += 4;
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    otro => return Err(format!("Escape JSON inválido '\\{}'", otro as char)),
                }
            } else {
                let resto = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "UTF-8 inválido en JSON".to_string())?;
                let ch = resto.chars().next().ok_or("Cadena JSON sin cerrar")?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("Cadena JSON sin cerrar".to_string())
    }

    fn parsear_num(&mut self) -> Result<JsonVal, String> {
        let inicio = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[inicio..self.pos])
            .map_err(|_| "Número JSON inválido".to_string())?;
        let n: i64 = s
            .parse()
            .map_err(|_| format!("Entero JSON inválido '{}'", s))?;
        Ok(JsonVal::Num(n))
    }

    fn parsear_arr(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut items = Vec::new();
        self.saltar_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonVal::Arr(items));
        }
        loop {
            items.push(self.parsear_valor()?);
            self.saltar_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err("Se esperaba ',' o ']' en arreglo JSON".to_string()),
            }
        }
    }

    fn parsear_obj(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        self.saltar_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonVal::Obj(map));
        }
        loop {
            self.saltar_ws();
            let clave = self.parsear_str()?;
            self.saltar_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("Se esperaba ':' en objeto JSON".to_string());
            }
            self.pos += 1;
            let val = self.parsear_valor()?;
            map.insert(clave, val);
            self.saltar_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(map));
                }
                _ => return Err("Se esperaba ',' o '}' en objeto JSON".to_string()),
            }
        }
    }
}

pub(super) fn deserializar_estado_json(contenido: &str) -> Result<ReporteEstadoSupervisor, String> {
    let raiz = ParserJson::nuevo(contenido).parsear()?;
    let obj = raiz.as_obj().ok_or("estado.json debe ser un objeto JSON")?;

    let supervisor_pid = obj
        .get("supervisor_pid")
        .and_then(|v| v.as_i64())
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let supervisor_activo = obj
        .get("supervisor_activo")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let manifiesto = obj
        .get("manifiesto")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let actualizado_en = obj
        .get("actualizado_en")
        .and_then(|v| v.as_i64())
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0);

    let arr = obj
        .get("servicios")
        .and_then(|v| v.as_arr())
        .ok_or("estado.json carece del arreglo 'servicios'")?;

    let mut servicios = Vec::with_capacity(arr.len());
    for item in arr {
        let m = item
            .as_obj()
            .ok_or("Elemento de 'servicios' en estado.json debe ser un objeto")?;
        let nombre = m
            .get("nombre")
            .and_then(|v| v.as_str())
            .ok_or("Falta 'nombre' en servicio de estado.json")?
            .to_string();
        let pid = m
            .get("pid")
            .and_then(|v| v.as_i64())
            .and_then(|n| u32::try_from(n).ok());
        let estado = m
            .get("estado")
            .and_then(|v| v.as_str())
            .unwrap_or("desconocido")
            .to_string();
        let politica_reinicio = m
            .get("politica_reinicio")
            .and_then(|v| v.as_str())
            .unwrap_or("en_fallo")
            .to_string();
        let reinicios = m
            .get("reinicios")
            .and_then(|v| v.as_i64())
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0);
        let ultimo_codigo_salida = m
            .get("ultimo_codigo_salida")
            .and_then(|v| v.as_i64())
            .and_then(|n| i32::try_from(n).ok());
        let ultimo_error = m
            .get("ultimo_error")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let salud_tipo = m
            .get("salud_tipo")
            .and_then(|v| v.as_str())
            .unwrap_or("ninguno")
            .to_string();
        let salud_estado = m
            .get("salud_estado")
            .and_then(|v| v.as_str())
            .unwrap_or("sin_configurar")
            .to_string();
        let ultima_salud_ok = m
            .get("ultima_salud_ok")
            .and_then(|v| v.as_i64())
            .and_then(|n| u64::try_from(n).ok());
        let iniciado_en = m
            .get("iniciado_en")
            .and_then(|v| v.as_i64())
            .and_then(|n| u64::try_from(n).ok());
        let ruta_log = m
            .get("ruta_log")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        servicios.push(InfoEstadoServicio {
            nombre,
            pid,
            estado,
            politica_reinicio,
            reinicios,
            ultimo_codigo_salida,
            ultimo_error,
            salud_tipo,
            salud_estado,
            ultima_salud_ok,
            iniciado_en,
            ruta_log,
        });
    }

    Ok(ReporteEstadoSupervisor {
        supervisor_pid,
        supervisor_activo,
        manifiesto,
        actualizado_en,
        servicios,
    })
}

pub(super) fn escribir_estado_atomico(
    dir_estado: &Path,
    ruta_manifiesto: &Path,
    supervisor_activo: bool,
    servicios: &[ServicioSupervisado],
) -> Result<(), String> {
    let rep = ReporteEstadoSupervisor {
        supervisor_pid: std::process::id(),
        supervisor_activo,
        manifiesto: ruta_manifiesto.display().to_string(),
        actualizado_en: ahora_unix_seg(),
        servicios: servicios.iter().map(|s| s.info_estado()).collect(),
    };
    let json = serializar_estado_json(&rep);
    escribir_atomico(&dir_estado.join("estado.json"), json.as_bytes())
}

pub(super) fn leer_pid_supervisor(dir_estado: &Path) -> Option<u32> {
    let ruta = dir_estado.join("supervisor.pid");
    let txt = fs::read_to_string(ruta).ok()?;
    txt.trim().parse::<u32>().ok()
}

/// Lee `estado.json` y verifica en vivo los PIDs del supervisor y de cada hijo.
pub fn leer_estado(dir_estado: &Path) -> Result<ReporteEstadoSupervisor, String> {
    let ruta_estado = dir_estado.join("estado.json");
    if !ruta_estado.is_file() {
        return Err(format!(
            "No existe '{}' (el supervisor no ha sido iniciado en este directorio)",
            ruta_estado.display()
        ));
    }
    let contenido = fs::read_to_string(&ruta_estado)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta_estado.display(), e))?;
    let mut rep = deserializar_estado_json(&contenido)?;

    let pid_archivo = leer_pid_supervisor(dir_estado);
    let sup_pid_real = pid_archivo.unwrap_or(rep.supervisor_pid);
    rep.supervisor_pid = sup_pid_real;
    rep.supervisor_activo = pid_archivo.is_some() && proceso_vivo(sup_pid_real);

    for srv in &mut rep.servicios {
        if let Some(p) = srv.pid {
            if !proceso_vivo(p)
                && matches!(
                    srv.estado.as_str(),
                    "activo" | "arrancando" | "esperando_dependencia"
                )
            {
                srv.estado = "caido".to_string();
                srv.pid = None;
            }
        } else if !rep.supervisor_activo
            && matches!(srv.estado.as_str(), "activo" | "esperando_dependencia")
        {
            srv.estado = "caido".to_string();
        }
    }

    Ok(rep)
}

/// Envía un comando atómico al buzón `control.cmd` del supervisor activo.
pub fn enviar_comando_control(dir_estado: &Path, comando: &str) -> Result<(), String> {
    let sup_pid = leer_pid_supervisor(dir_estado).ok_or_else(|| {
        format!(
            "No hay supervisor activo (falta '{}/supervisor.pid')",
            dir_estado.display()
        )
    })?;
    if !proceso_vivo(sup_pid) {
        return Err(format!(
            "El supervisor (PID {}) ya no está activo en '{}'",
            sup_pid,
            dir_estado.display()
        ));
    }

    let ruta_cmd = dir_estado.join("control.cmd");
    // Esperar brevemente si el supervisor aún no ha recogido el comando anterior
    let limite = Instant::now() + Duration::from_millis(250);
    while ruta_cmd.exists() && Instant::now() < limite {
        thread::sleep(Duration::from_millis(10));
    }

    let mut payload = if ruta_cmd.exists() {
        fs::read_to_string(&ruta_cmd).unwrap_or_default()
    } else {
        String::new()
    };
    if !payload.is_empty() && !payload.ends_with('\n') {
        payload.push('\n');
    }
    payload.push_str(comando.trim());
    payload.push('\n');

    escribir_atomico(&ruta_cmd, payload.as_bytes())
}

pub(super) fn recoger_comandos_control(dir_estado: &Path) -> Vec<String> {
    let ruta_cmd = dir_estado.join("control.cmd");
    if !ruta_cmd.exists() {
        return Vec::new();
    }
    let seq = CONTADOR_TMP.fetch_add(1, Ordering::Relaxed);
    let procesando = dir_estado.join(format!(".control.cmd.proc.{}.{}", std::process::id(), seq));
    if fs::rename(&ruta_cmd, &procesando).is_err() {
        return Vec::new();
    }
    let contenido = fs::read_to_string(&procesando).unwrap_or_default();
    let _ = fs::remove_file(&procesando);
    contenido
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

pub fn dir_estado_desde_raiz(raiz_proyecto: &Path, override_dir: Option<&Path>) -> PathBuf {
    match override_dir {
        Some(p) => p.to_path_buf(),
        None => raiz_proyecto.join(".lux").join("servicios"),
    }
}
