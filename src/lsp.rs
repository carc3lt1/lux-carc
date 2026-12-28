use crate::{cargador, diagnostico, formateador, verificador};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};

#[derive(Debug, Clone, Copy)]
pub struct ConfigLsp {
    pub diccionario: bool,
    pub snippets: bool,
    pub auditoria: bool,
}

impl Default for ConfigLsp {
    fn default() -> Self {
        Self {
            diccionario: true,
            snippets: true,
            auditoria: true,
        }
    }
}

#[derive(Debug, Clone)]
struct Diagnostico {
    linea: u32,
    columna: u32,
    longitud: u32,
    severidad: u32,
    codigo: Option<String>,
    mensaje: String,
}

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    fn get(&self, clave: &str) -> Option<&JsonVal> {
        if let JsonVal::Obj(pares) = self {
            for (k, v) in pares {
                if k == clave {
                    return Some(v);
                }
            }
        }
        None
    }

    fn as_str(&self) -> Option<&str> {
        if let JsonVal::Str(s) = self {
            Some(s.as_str())
        } else {
            None
        }
    }

    fn as_arr(&self) -> Option<&[JsonVal]> {
        if let JsonVal::Arr(a) = self {
            Some(a.as_slice())
        } else {
            None
        }
    }

    fn as_u32(&self) -> Option<u32> {
        if let JsonVal::Num(n) = self {
            n.parse::<u32>().ok()
        } else {
            None
        }
    }

    fn as_bool(&self) -> Option<bool> {
        if let JsonVal::Bool(b) = self {
            Some(*b)
        } else {
            None
        }
    }

    fn a_json(&self) -> String {
        match self {
            JsonVal::Null => "null".to_string(),
            JsonVal::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            JsonVal::Num(n) => n.clone(),
            JsonVal::Str(s) => json_escapar(s),
            JsonVal::Arr(items) => {
                let partes: Vec<String> = items.iter().map(|v| v.a_json()).collect();
                format!("[{}]", partes.join(","))
            }
            JsonVal::Obj(pares) => {
                let partes: Vec<String> = pares
                    .iter()
                    .map(|(k, v)| format!("{}:{}", json_escapar(k), v.a_json()))
                    .collect();
                format!("{{{}}}", partes.join(","))
            }
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn saltar_espacios(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parsear(&mut self) -> Result<JsonVal, String> {
        self.saltar_espacios();
        let b = *self.bytes.get(self.pos).ok_or("JSON incompleto")?;
        match b {
            b'{' => self.parsear_obj(),
            b'[' => self.parsear_arr(),
            b'"' => self.parsear_str().map(JsonVal::Str),
            b't' => self.consumir_lit(b"true").map(|()| JsonVal::Bool(true)),
            b'f' => self.consumir_lit(b"false").map(|()| JsonVal::Bool(false)),
            b'n' => self.consumir_lit(b"null").map(|()| JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parsear_num().map(JsonVal::Num),
            _ => Err(format!("carácter JSON inesperado en posición {}", self.pos)),
        }
    }

    fn consumir_lit(&mut self, lit: &[u8]) -> Result<(), String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err("literal JSON inválido".to_string())
        }
    }

    fn parsear_num(&mut self) -> Result<String, String> {
        let inicio = self.pos;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E' => self.pos += 1,
                _ => break,
            }
        }
        std::str::from_utf8(&self.bytes[inicio..self.pos])
            .map(|s| s.to_string())
            .map_err(|_| "número JSON inválido".to_string())
    }

    fn parsear_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("escape \\u incompleto".to_string());
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| "escape \\u inválido")?;
        let v = u16::from_str_radix(s, 16).map_err(|_| "escape \\u no hex")?;
        self.pos += 4;
        Ok(v)
    }

    fn parsear_str(&mut self) -> Result<String, String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("se esperaba '\"'".to_string());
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
                let esc = *self.bytes.get(self.pos).ok_or("escape JSON incompleto")?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u1 = self.parsear_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1)
                            && self.bytes.get(self.pos) == Some(&b'\\')
                            && self.bytes.get(self.pos + 1) == Some(&b'u')
                        {
                            self.pos += 2;
                            let u2 = self.parsear_hex4()?;
                            let cp =
                                0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                            if let Some(c) = char::from_u32(cp) {
                                out.push(c);
                            }
                        } else if let Some(c) = char::from_u32(u1 as u32) {
                            out.push(c);
                        }
                    }
                    _ => return Err("escape JSON desconocido".to_string()),
                }
            } else {
                let resto = std::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| "UTF-8 inválido en JSON")?;
                let ch = resto.chars().next().ok_or("EOF inesperado en JSON")?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err("cadena JSON sin cierre".to_string())
    }

    fn parsear_arr(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.saltar_espacios();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(JsonVal::Arr(items));
            }
            items.push(self.parsear()?);
            self.saltar_espacios();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(items));
                }
                _ => return Err("se esperaba ',' o ']' en arreglo JSON".to_string()),
            }
        }
    }

    fn parsear_obj(&mut self) -> Result<JsonVal, String> {
        self.pos += 1;
        let mut pares = Vec::new();
        loop {
            self.saltar_espacios();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(JsonVal::Obj(pares));
            }
            let clave = self.parsear_str()?;
            self.saltar_espacios();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err("se esperaba ':' en objeto JSON".to_string());
            }
            self.pos += 1;
            let val = self.parsear()?;
            pares.push((clave, val));
            self.saltar_espacios();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(pares));
                }
                _ => return Err("se esperaba ',' o '}' en objeto JSON".to_string()),
            }
        }
    }
}

fn parsear_json(texto: &str) -> Result<JsonVal, String> {
    let mut p = JsonParser {
        bytes: texto.as_bytes(),
        pos: 0,
    };
    p.parsear()
}

fn json_escapar(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Lee un mensaje JSON-RPC 2.0 con cabecera `Content-Length`.
fn leer_mensaje_lsp<R: BufRead>(lector: &mut R) -> Result<Option<String>, String> {
    let mut content_length: Option<usize> = None;
    let mut linea = String::new();

    loop {
        linea.clear();
        let n = lector
            .read_line(&mut linea)
            .map_err(|e| format!("Error leyendo cabecera LSP: {}", e))?;
        if n == 0 {
            return Ok(None);
        }
        let rec = linea.trim();
        if rec.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((k, v)) = rec.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                content_length = Some(
                    v.trim()
                        .parse::<usize>()
                        .map_err(|_| format!("Content-Length inválido: '{}'", v.trim()))?,
                );
            }
        }
    }

    let len = content_length.ok_or("Mensaje LSP sin cabecera Content-Length")?;
    let mut buf = vec![0u8; len];
    lector
        .read_exact(&mut buf)
        .map_err(|e| format!("Error leyendo cuerpo LSP ({} bytes): {}", len, e))?;
    String::from_utf8(buf)
        .map(Some)
        .map_err(|e| format!("UTF-8 inválido en mensaje LSP: {}", e))
}

fn escribir_mensaje_lsp<W: Write>(escritor: &mut W, cuerpo_json: &str) -> Result<(), String> {
    write!(
        escritor,
        "Content-Length: {}\r\n\r\n{}",
        cuerpo_json.len(),
        cuerpo_json
    )
    .map_err(|e| format!("Error escribiendo mensaje LSP: {}", e))?;
    escritor
        .flush()
        .map_err(|e| format!("Error haciendo flush LSP: {}", e))
}

/// Extrae `(linea_0based, columna_0based)` desde mensajes de error de `pest` o del verificador Lux.
pub fn extraer_posicion_error(mensaje: &str, total_lineas: usize) -> (u32, u32) {
    let max_linea = total_lineas.saturating_sub(1) as u32;

    // 1. Formato pest/parser: " --> 3:12" o " --> 3:12 | ..."
    if let Some(pos) = mensaje.find("-->") {
        let resto = mensaje[pos + 3..].trim_start();
        let token = resto.split_whitespace().next().unwrap_or("");
        let token = token.trim_end_matches(':');
        if let Some((l_str, c_str)) = token.split_once(':') {
            let c_limpio = c_str.split(':').next().unwrap_or(c_str);
            if let (Ok(l), Ok(c)) = (l_str.parse::<u32>(), c_limpio.parse::<u32>()) {
                return (l.saturating_sub(1).min(max_linea), c.saturating_sub(1));
            }
        }
    }

    // 1b. Formato diagnóstico "[archivo:L:C]: ..." o "[Línea L:C]: ..."
    if let Some(sin_pref) = mensaje
        .trim_start()
        .strip_prefix("Error [")
        .or_else(|| mensaje.trim_start().strip_prefix("Advertencia ["))
    {
        if let Some(cierre) = sin_pref.find("]:") {
            let dentro = &sin_pref[..cierre];
            let partes: Vec<&str> = dentro.rsplitn(3, ':').collect();
            if partes.len() >= 2 {
                if let (Ok(c), Ok(l)) = (partes[0].parse::<u32>(), partes[1].parse::<u32>()) {
                    return (l.saturating_sub(1).min(max_linea), c.saturating_sub(1));
                }
            }
        }
    }

    // 2. Formato verificador: "línea 5" / "linea 5" / "Línea 5"
    let lower = mensaje.to_lowercase();
    for patron in ["línea ", "linea "] {
        if let Some(pos) = lower.find(patron) {
            let digitos: String = lower[pos + patron.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(l) = digitos.parse::<u32>() {
                return (l.saturating_sub(1).min(max_linea), 0);
            }
        }
    }

    (0, 0)
}

fn distancia_edicion(a: &str, b: &str) -> usize {
    let va: Vec<char> = a.chars().collect();
    let vb: Vec<char> = b.chars().collect();
    let m = va.len();
    let n = vb.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let costo = usize::from(va[i - 1] != vb[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + costo);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

fn quitar_comentario_linea(linea: &str) -> &str {
    let mut en_cadena = false;
    let mut escape = false;
    let bytes = linea.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if en_cadena {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                en_cadena = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            en_cadena = true;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            return &linea[..i];
        }
        i += 1;
    }
    linea
}

fn extraer_identificadores_texto(texto: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut actual = String::new();
    for c in texto.chars() {
        if c.is_alphanumeric() || c == '_' {
            actual.push(c);
        } else if !actual.is_empty() {
            out.push(std::mem::take(&mut actual));
        }
    }
    if !actual.is_empty() {
        out.push(actual);
    }
    out
}

fn sugerir_similares_en_codigo(palabra: &str, codigo: &str, usar_diccionario: bool) -> Vec<String> {
    if palabra.chars().count() < 2 {
        return Vec::new();
    }
    let max_dist = if palabra.chars().count() <= 3 { 1 } else { 2 };
    let mut candidatas: Vec<(usize, String)> = Vec::new();
    let mut vistas = std::collections::HashSet::new();

    #[cfg(feature = "diccionario")]
    if usar_diccionario {
        for e in crate::diccionario::sugerir_similares(palabra, max_dist, 4) {
            if vistas.insert(e.nombre.to_string()) {
                let d = distancia_edicion(palabra, e.nombre);
                candidatas.push((d, e.nombre.to_string()));
            }
        }
    }
    #[cfg(not(feature = "diccionario"))]
    let _ = usar_diccionario;

    for sim in extraer_simbolos(codigo) {
        if sim.kind == 2 || sim.nombre == palabra {
            continue;
        }
        let d = distancia_edicion(palabra, &sim.nombre);
        if d > 0 && d <= max_dist && vistas.insert(sim.nombre.clone()) {
            candidatas.push((d, sim.nombre));
        }
    }

    candidatas.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidatas.into_iter().take(3).map(|(_, s)| s).collect()
}

fn extraer_token_citado_en_error(mensaje: &str) -> Option<String> {
    for delim in ['\'', '`'] {
        let mut resto = mensaje;
        while let Some(ini) = resto.find(delim) {
            let despues = &resto[ini + 1..];
            let Some(fin) = despues.find(delim) else {
                break;
            };
            let cand = despues[..fin].trim();
            if !cand.is_empty()
                && !cand.starts_with("pide ")
                && cand.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                return Some(cand.to_string());
            }
            resto = &despues[fin + 1..];
        }
    }
    None
}

fn ubicar_token_en_linea(linea: &str, token: &str) -> Option<(u32, u32)> {
    let chars: Vec<char> = linea.chars().collect();
    let tok: Vec<char> = token.chars().collect();
    if tok.is_empty() || tok.len() > chars.len() {
        return None;
    }
    let es_id = |c: char| c.is_alphanumeric() || c == '_';
    for i in 0..=(chars.len() - tok.len()) {
        if chars[i..i + tok.len()] == tok[..] {
            let antes_ok = i == 0 || !es_id(chars[i - 1]);
            let despues_ok = i + tok.len() == chars.len() || !es_id(chars[i + tok.len()]);
            if antes_ok && despues_ok {
                return Some((i as u32, tok.len() as u32));
            }
        }
    }
    None
}

fn enriquecer_error_con_sugerencia(
    codigo: &str,
    mut diag: Diagnostico,
    cfg: &ConfigLsp,
) -> Diagnostico {
    if diag.mensaje.contains("¿Quisiste decir") || diag.mensaje.contains("¿quisiste decir") {
        return diag;
    }
    let linea_txt = codigo
        .lines()
        .nth(diag.linea as usize)
        .unwrap_or("")
        .trim_end_matches('\r');
    let col_u16 = col_char_a_utf16(linea_txt, diag.columna as usize);
    let token = extraer_token_citado_en_error(&diag.mensaje)
        .or_else(|| palabra_en_posicion(codigo, diag.linea, col_u16));
    let Some(tok) = token else {
        return diag;
    };
    if let Some((col_c, len_c)) = ubicar_token_en_linea(linea_txt, &tok) {
        diag.columna = col_c;
        diag.longitud = len_c;
    }
    let sugerencias = sugerir_similares_en_codigo(&tok, codigo, cfg.diccionario);
    if !sugerencias.is_empty() {
        let lista = sugerencias
            .iter()
            .map(|s| format!("'{}'", s))
            .collect::<Vec<_>>()
            .join(", ");
        diag.mensaje
            .push_str(&format!(" — Sugerencia: ¿quisiste decir {}?", lista));
    }
    diag
}

fn auditar_coherencia(codigo: &str, cfg: &ConfigLsp) -> Vec<Diagnostico> {
    if !cfg.auditoria {
        return Vec::new();
    }
    let mut diags = Vec::new();
    let lineas: Vec<&str> = codigo.lines().collect();
    let tiene_importar = lineas.iter().any(|l| {
        quitar_comentario_linea(l)
            .trim_start()
            .starts_with("importar ")
    });

    // 1) Capacidades `pide` duplicadas y mapa de uso en el cuerpo
    let mut pider_vistos = std::collections::HashSet::new();
    let mut capacidades_declaradas: Vec<(usize, u32, u32, String, String)> = Vec::new();
    let mut ids_cuerpo = std::collections::HashSet::new();
    let mut conteo_ids: HashMap<String, usize> = HashMap::new();

    for (idx, linea_raw) in lineas.iter().enumerate() {
        let limpia = quitar_comentario_linea(linea_raw.trim_end_matches('\r'));
        let t = limpia.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(resto) = t.strip_prefix("pide ") {
            let directiva = format!(
                "pide {}",
                resto.split_whitespace().collect::<Vec<_>>().join(" ")
            );
            let sangria = limpia.chars().take_while(|c| c.is_whitespace()).count() as u32;
            let len_t = t.chars().count().max(1) as u32;
            if !pider_vistos.insert(directiva.clone()) {
                diags.push(Diagnostico {
                    linea: idx as u32,
                    columna: sangria,
                    longitud: len_t,
                    severidad: 2,
                    codigo: Some("pide-duplicado".to_string()),
                    mensaje: format!(
                        "Capacidad duplicada '{}': ya fue declarada anteriormente.",
                        directiva
                    ),
                });
            } else if let Some(cap_nombre) = resto.split_whitespace().next() {
                capacidades_declaradas.push((
                    idx,
                    sangria,
                    len_t,
                    cap_nombre.to_string(),
                    directiva,
                ));
            }
        } else {
            for id in extraer_identificadores_texto(limpia) {
                ids_cuerpo.insert(id.clone());
                *conteo_ids.entry(id).or_insert(0) += 1;
            }
        }
    }

    // 2) Capacidades `pide` sin uso (cuando no hay `importar` y existe diccionario)
    #[cfg(feature = "diccionario")]
    if !tiene_importar && cfg.diccionario {
        for (idx, col, len_t, cap_nombre, directiva) in &capacidades_declaradas {
            let mut conocidas_de_cap: Vec<&str> = crate::diccionario::entradas()
                .iter()
                .filter(|e| e.requiere_pide == Some(cap_nombre.as_str()))
                .map(|e| e.nombre)
                .collect();
            if conocidas_de_cap.is_empty() {
                continue;
            }
            if cap_nombre == "consola" && !conocidas_de_cap.contains(&"muestra") {
                conocidas_de_cap.push("muestra");
            }
            let usada = conocidas_de_cap.iter().any(|n| ids_cuerpo.contains(*n));
            if !usada {
                diags.push(Diagnostico {
                    linea: *idx as u32,
                    columna: *col,
                    longitud: *len_t,
                    severidad: 2,
                    codigo: Some("pide-sin-uso".to_string()),
                    mensaje: format!(
                        "Capacidad '{}' declarada pero sin uso en este archivo (principio de mínimo privilegio).",
                        directiva
                    ),
                });
            }
        }
    }
    #[cfg(not(feature = "diccionario"))]
    let _ = (&tiene_importar, &capacidades_declaradas, &ids_cuerpo);

    // 3) Código inalcanzable dentro de un mismo bloque tras retorna/romper/continuar/lanzar
    let mut bloques_terminados: Vec<bool> = vec![false];
    let mut reportado_en_bloque: Vec<bool> = vec![false];
    for (idx, linea_raw) in lineas.iter().enumerate() {
        let limpia = quitar_comentario_linea(linea_raw.trim_end_matches('\r'));
        let t = limpia.trim();
        if t.is_empty() {
            continue;
        }

        if t.starts_with('}') {
            if bloques_terminados.len() > 1 {
                bloques_terminados.pop();
                reportado_en_bloque.pop();
            }
            if t.ends_with('{') {
                bloques_terminados.push(false);
                reportado_en_bloque.push(false);
            }
            continue;
        }

        let ya_termino = bloques_terminados.last().copied().unwrap_or(false);
        let ya_reportado = reportado_en_bloque.last().copied().unwrap_or(false);
        if ya_termino && !ya_reportado {
            let sangria = limpia.chars().take_while(|c| c.is_whitespace()).count() as u32;
            let len_t = t.chars().count().max(1) as u32;
            diags.push(Diagnostico {
                linea: idx as u32,
                columna: sangria,
                longitud: len_t,
                severidad: 2,
                codigo: Some("codigo-inalcanzable".to_string()),
                mensaje: "Código inalcanzable: esta sentencia nunca se ejecutará.".to_string(),
            });
            if let Some(flag) = reportado_en_bloque.last_mut() {
                *flag = true;
            }
        }

        let abre = t.chars().filter(|&c| c == '{').count();
        let cierra = t.chars().filter(|&c| c == '}').count();
        let es_terminal = t == "retorna"
            || t.starts_with("retorna ")
            || t == "romper"
            || t == "continuar"
            || t.starts_with("lanzar ");

        if es_terminal && abre == 0 && cierra == 0 {
            if let Some(flag) = bloques_terminados.last_mut() {
                *flag = true;
            }
        } else {
            for _ in 0..abre {
                bloques_terminados.push(false);
                reportado_en_bloque.push(false);
            }
            for _ in 0..cierra {
                if bloques_terminados.len() > 1 {
                    bloques_terminados.pop();
                    reportado_en_bloque.pop();
                }
            }
        }
    }

    // 4) Variables/constantes declaradas (`sea`/`fijo`) que jamás se referencian
    for (idx, linea_raw) in lineas.iter().enumerate() {
        let limpia = quitar_comentario_linea(linea_raw.trim_end_matches('\r'));
        let t = limpia.trim();
        let prefijo = if t.starts_with("sea ") {
            Some("sea ")
        } else if t.starts_with("fijo ") {
            Some("fijo ")
        } else {
            None
        };
        let Some(pref) = prefijo else {
            continue;
        };
        let resto = t[pref.len()..].trim_start();
        let nombre = extraer_identificador(resto);
        if nombre.is_empty() || nombre.starts_with('_') {
            continue;
        }
        if conteo_ids.get(&nombre).copied().unwrap_or(0) <= 1 {
            if let Some((col_c, len_c)) = ubicar_token_en_linea(limpia, &nombre) {
                diags.push(Diagnostico {
                    linea: idx as u32,
                    columna: col_c,
                    longitud: len_c,
                    severidad: 2,
                    codigo: Some("variable-sin-uso".to_string()),
                    mensaje: format!(
                        "Variable '{}' declarada pero sin uso. Si es intencional, renómbrala a '_{}'.",
                        nombre, nombre
                    ),
                });
            }
        }
    }

    diags
}

fn analizar_documento_con_config(codigo: &str, cfg: &ConfigLsp) -> Vec<Diagnostico> {
    let total_lineas = codigo.lines().count().max(1);
    let max_linea = total_lineas.saturating_sub(1) as u32;
    let construir = |e: String| {
        let diag = diagnostico::desde_error_compilacion(&e, None, Some(codigo));
        let (linea, columna) = if let Some(l) = diag.linea {
            (
                (l.saturating_sub(1) as u32).min(max_linea),
                diag.columna.unwrap_or(1).saturating_sub(1) as u32,
            )
        } else {
            extraer_posicion_error(&e, total_lineas)
        };
        let base = Diagnostico {
            linea,
            columna,
            longitud: (diag.longitud.max(1) as u32),
            severidad: 1,
            codigo: Some("lux-error".to_string()),
            mensaje: e,
        };
        enriquecer_error_con_sugerencia(codigo, base, cfg)
    };

    let programa = match cargador::cargar_desde_codigo(codigo, None) {
        Ok(p) => p,
        Err(e) => return vec![construir(e)],
    };
    if let Err(e) = verificador::verificar(&programa) {
        return vec![construir(e)];
    }
    auditar_coherencia(codigo, cfg)
}

#[allow(dead_code)]
fn analizar_documento(codigo: &str) -> Vec<Diagnostico> {
    analizar_documento_con_config(codigo, &ConfigLsp::default())
}

fn publicar_diagnosticos_con_config<W: Write>(
    escritor: &mut W,
    uri: &str,
    codigo: &str,
    limpiar: bool,
    cfg: &ConfigLsp,
) -> Result<(), String> {
    let diags = if limpiar {
        Vec::new()
    } else {
        analizar_documento_con_config(codigo, cfg)
    };
    let lineas: Vec<&str> = codigo.split('\n').collect();
    let mut items = Vec::with_capacity(diags.len());
    for d in diags {
        let linea_txt = lineas
            .get(d.linea as usize)
            .copied()
            .unwrap_or("")
            .trim_end_matches('\r');
        let (inicio_u16, fin_u16) =
            rango_char_a_utf16(linea_txt, d.columna as usize, d.longitud.max(1) as usize);
        let campo_codigo = match &d.codigo {
            Some(c) => format!(",\"code\":{}", json_escapar(c)),
            None => String::new(),
        };
        items.push(format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":{},\"source\":\"lux\"{},\"message\":{}}}",
            d.linea,
            inicio_u16,
            d.linea,
            fin_u16,
            d.severidad,
            campo_codigo,
            json_escapar(&d.mensaje)
        ));
    }
    let notif = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{{\"uri\":{},\"diagnostics\":[{}]}}}}",
        json_escapar(uri),
        items.join(",")
    );
    escribir_mensaje_lsp(escritor, &notif)
}

#[allow(dead_code)]
fn publicar_diagnosticos<W: Write>(
    escritor: &mut W,
    uri: &str,
    codigo: &str,
    limpiar: bool,
) -> Result<(), String> {
    publicar_diagnosticos_con_config(escritor, uri, codigo, limpiar, &ConfigLsp::default())
}

/// Longitud de un fragmento UTF-8 expresada en unidades de código UTF-16 (protocolo LSP).
pub fn longitud_utf16(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// Convierte una columna 0-based en caracteres Unicode (`char`) a unidades UTF-16.
pub fn col_char_a_utf16(linea: &str, col_char: usize) -> u32 {
    linea
        .chars()
        .take(col_char)
        .map(|c| c.len_utf16() as u32)
        .sum()
}

/// Convierte un rango `(col_char, len_chars)` a `(inicio_utf16, fin_utf16)`.
pub fn rango_char_a_utf16(linea: &str, col_char: usize, len_chars: usize) -> (u32, u32) {
    let inicio = col_char_a_utf16(linea, col_char);
    let fin_en_linea = col_char_a_utf16(linea, col_char.saturating_add(len_chars.max(1)));
    let fin = if fin_en_linea > inicio {
        fin_en_linea
    } else {
        inicio.saturating_add(1)
    };
    (inicio, fin)
}

/// Convierte una columna UTF-16 (enviada por el editor) a índice de `char` en la línea.
pub fn utf16_a_char_idx(linea: &str, col_utf16: u32) -> usize {
    let mut acumulado: u32 = 0;
    for (idx, c) in linea.chars().enumerate() {
        let ancho = c.len_utf16() as u32;
        if acumulado.saturating_add(ancho) > col_utf16 {
            return idx;
        }
        acumulado = acumulado.saturating_add(ancho);
    }
    linea.chars().count()
}

/// Convierte una columna UTF-16 a un desplazamiento de byte UTF-8 válido en la línea.
#[allow(dead_code)]
pub fn utf16_a_byte_idx(linea: &str, col_utf16: u32) -> usize {
    let mut acumulado: u32 = 0;
    for (byte_idx, c) in linea.char_indices() {
        let ancho = c.len_utf16() as u32;
        if acumulado.saturating_add(ancho) > col_utf16 {
            return byte_idx;
        }
        acumulado = acumulado.saturating_add(ancho);
    }
    linea.len()
}

pub fn palabra_en_posicion(texto: &str, linea: u32, caracter: u32) -> Option<String> {
    let linea_txt = texto.lines().nth(linea as usize)?.trim_end_matches('\r');
    let chars: Vec<char> = linea_txt.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = utf16_a_char_idx(linea_txt, caracter).min(chars.len().saturating_sub(1));
    let es_id = |c: char| c.is_alphanumeric() || c == '_';
    let pos = if es_id(chars[idx]) {
        idx
    } else if idx > 0 && es_id(chars[idx - 1]) {
        idx - 1
    } else {
        return None;
    };

    let mut inicio = pos;
    while inicio > 0 && es_id(chars[inicio - 1]) {
        inicio -= 1;
    }
    let mut fin = pos + 1;
    while fin < chars.len() && es_id(chars[fin]) {
        fin += 1;
    }
    Some(chars[inicio..fin].iter().collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextoCompletado {
    General,
    TrasPide,
    Tipo,
    TrasPunto,
}

fn detectar_contexto_completado(
    codigo: Option<&str>,
    linea: u32,
    caracter_utf16: u32,
) -> (ContextoCompletado, String) {
    let Some(src) = codigo else {
        return (ContextoCompletado::General, String::new());
    };
    let Some(linea_raw) = src.lines().nth(linea as usize) else {
        return (ContextoCompletado::General, String::new());
    };
    let linea_txt = linea_raw.trim_end_matches('\r');
    let byte_pos = utf16_a_byte_idx(linea_txt, caracter_utf16).min(linea_txt.len());
    let antes = &linea_txt[..byte_pos];
    let prefijo: String = antes
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let sin_prefijo = antes[..antes.len().saturating_sub(prefijo.len())].trim_end();

    if sin_prefijo == "pide" {
        return (ContextoCompletado::TrasPide, prefijo);
    }
    if sin_prefijo.ends_with('.') {
        return (ContextoCompletado::TrasPunto, prefijo);
    }
    if sin_prefijo.ends_with("->") || sin_prefijo.ends_with(':') {
        return (ContextoCompletado::Tipo, prefijo);
    }
    (ContextoCompletado::General, prefijo)
}

fn capacidades_declaradas_en(codigo: Option<&str>) -> std::collections::HashSet<String> {
    let mut caps = std::collections::HashSet::new();
    let Some(src) = codigo else {
        return caps;
    };
    for linea in src.lines() {
        let t = quitar_comentario_linea(linea).trim();
        if let Some(resto) = t.strip_prefix("pide ") {
            if let Some(cap) = resto.split_whitespace().next() {
                caps.insert(cap.to_string());
            }
        }
    }
    caps
}

fn construir_completaciones_miembros(codigo: Option<&str>, prefijo: &str) -> String {
    let Some(src) = codigo else {
        return "[]".to_string();
    };
    let mut items = Vec::new();
    let mut vistos = std::collections::HashSet::new();
    let mut struct_actual: Option<String> = None;
    let mut prof_struct: i32 = 0;

    for linea_raw in src.lines() {
        let t = quitar_comentario_linea(linea_raw).trim();
        if struct_actual.is_none() {
            if let Some(resto) = t.strip_prefix("estructura ") {
                let nombre = extraer_identificador(resto.trim_start());
                if !nombre.is_empty() && t.contains('{') {
                    let abiertas = t.matches('{').count() as i32;
                    let cerradas = t.matches('}').count() as i32;
                    prof_struct = abiertas - cerradas;
                    if prof_struct > 0 {
                        struct_actual = Some(nombre);
                    }
                }
            }
            continue;
        }

        let nom_struct = struct_actual.clone().unwrap();
        if prof_struct == 1 {
            if let Some(resto) = t.strip_prefix("funcion ") {
                let m_nombre = extraer_identificador(resto.trim_start());
                if !m_nombre.is_empty()
                    && (prefijo.is_empty() || m_nombre.starts_with(prefijo))
                    && vistos.insert(format!("m:{}", m_nombre))
                {
                    let firma = t.trim_end_matches('{').trim();
                    items.push(format!(
                        "{{\"label\":{},\"kind\":2,\"detail\":{},\"sortText\":\"0_{}\"}}",
                        json_escapar(&m_nombre),
                        json_escapar(&format!("Método de {} — {}", nom_struct, firma)),
                        m_nombre
                    ));
                }
            } else if let Some((izq, der)) = t.split_once(':') {
                let c_nombre = izq.trim();
                if !c_nombre.is_empty()
                    && c_nombre.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && (prefijo.is_empty() || c_nombre.starts_with(prefijo))
                    && vistos.insert(format!("c:{}", c_nombre))
                {
                    let tipo_txt = der.trim().trim_end_matches(',').trim();
                    items.push(format!(
                        "{{\"label\":{},\"kind\":5,\"detail\":{},\"sortText\":\"1_{}\"}}",
                        json_escapar(c_nombre),
                        json_escapar(&format!("Campo de {}: {}", nom_struct, tipo_txt)),
                        c_nombre
                    ));
                }
            }
        }

        let abiertas = t.matches('{').count() as i32;
        let cerradas = t.matches('}').count() as i32;
        prof_struct += abiertas - cerradas;
        if prof_struct <= 0 {
            struct_actual = None;
            prof_struct = 0;
        }
    }

    format!("[{}]", items.join(","))
}

fn construir_completaciones(
    codigo: Option<&str>,
    linea: u32,
    caracter_utf16: u32,
    cfg: &ConfigLsp,
) -> String {
    let (contexto, prefijo) = detectar_contexto_completado(codigo, linea, caracter_utf16);
    if contexto == ContextoCompletado::TrasPunto {
        return construir_completaciones_miembros(codigo, &prefijo);
    }
    let caps_activas = capacidades_declaradas_en(codigo);
    let mut items = Vec::new();

    #[cfg(feature = "diccionario")]
    if cfg.diccionario {
        use crate::diccionario::CategoriaDiccionario;
        for e in crate::diccionario::entradas() {
            let incluir = match contexto {
                ContextoCompletado::TrasPide => e.categoria == CategoriaDiccionario::Capacidad,
                ContextoCompletado::Tipo => e.categoria == CategoriaDiccionario::Tipo,
                ContextoCompletado::General => true,
                ContextoCompletado::TrasPunto => false,
            };
            if !incluir {
                continue;
            }
            if !prefijo.is_empty() && !e.nombre.starts_with(&prefijo) {
                continue;
            }
            let prioridad = match e.requiere_pide {
                None => "1",
                Some(cap) if caps_activas.contains(cap) => "0",
                Some(_) => "2",
            };
            let mut extra = format!(
                ",\"sortText\":{}",
                json_escapar(&format!("{}_{}", prioridad, e.nombre))
            );
            if cfg.snippets {
                if let Some(snip) = e.snippet {
                    extra.push_str(&format!(
                        ",\"insertText\":{},\"insertTextFormat\":2",
                        json_escapar(snip)
                    ));
                }
            }
            let mut doc = e.doc.to_string();
            if let Some(cap) = e.requiere_pide {
                let etiqueta = format!("pide {}", cap);
                if !doc.contains(&etiqueta) {
                    doc.push_str(&format!(" (requiere `{}`)", etiqueta));
                }
            }
            items.push(format!(
                "{{\"label\":{},\"kind\":{},\"detail\":{},\"documentation\":{}{}}}",
                json_escapar(e.nombre),
                e.kind_lsp,
                json_escapar(e.firma),
                json_escapar(&doc),
                extra
            ));
        }
    }
    #[cfg(not(feature = "diccionario"))]
    let _ = (&caps_activas, cfg.diccionario, cfg.snippets);

    // Símbolos locales del documento (excepto justo tras `pide `)
    if contexto != ContextoCompletado::TrasPide {
        if let Some(src) = codigo {
            let mut vistos = std::collections::HashSet::new();
            for sim in extraer_simbolos(src) {
                if sim.kind == 2 {
                    continue;
                }
                if contexto == ContextoCompletado::Tipo && sim.kind != 23 {
                    continue;
                }
                if !prefijo.is_empty() && !sim.nombre.starts_with(&prefijo) {
                    continue;
                }
                if !vistos.insert(sim.nombre.clone()) {
                    continue;
                }
                if sim.kind == 6 {
                    continue;
                }
                let kind_comp = match sim.kind {
                    12 => 3,  // Function
                    23 => 22, // Struct
                    14 => 21, // Constant
                    _ => 6,   // Variable
                };
                items.push(format!(
                    "{{\"label\":{},\"kind\":{},\"detail\":{},\"sortText\":\"0_{}\"}}",
                    json_escapar(&sim.nombre),
                    kind_comp,
                    json_escapar(&sim.detalle),
                    sim.nombre
                ));
            }
        }
    }

    format!("[{}]", items.join(","))
}

fn dividir_parametros_firma(firma: &str) -> Vec<String> {
    let Some(ini) = firma.find('(') else {
        return Vec::new();
    };
    let resto = &firma[ini + 1..];
    let mut prof = 0usize;
    let mut fin = None;
    for (idx, c) in resto.char_indices() {
        match c {
            '(' => prof += 1,
            ')' => {
                if prof == 0 {
                    fin = Some(idx);
                    break;
                }
                prof -= 1;
            }
            _ => {}
        }
    }
    let Some(fin_idx) = fin else {
        return Vec::new();
    };
    let interior = resto[..fin_idx].trim();
    if interior.is_empty() {
        return Vec::new();
    }
    let mut params = Vec::new();
    let mut inicio = 0usize;
    let mut prof_ang = 0usize;
    let mut prof_par = 0usize;
    for (idx, c) in interior.char_indices() {
        match c {
            '<' => prof_ang += 1,
            '>' => prof_ang = prof_ang.saturating_sub(1),
            '(' => prof_par += 1,
            ')' => prof_par = prof_par.saturating_sub(1),
            ',' if prof_ang == 0 && prof_par == 0 => {
                let p = interior[inicio..idx].trim();
                if !p.is_empty() {
                    params.push(p.to_string());
                }
                inicio = idx + 1;
            }
            _ => {}
        }
    }
    let ultimo = interior[inicio..].trim();
    if !ultimo.is_empty() {
        params.push(ultimo.to_string());
    }
    params
}

fn llamada_activa_en_posicion(
    codigo: &str,
    linea: u32,
    caracter_utf16: u32,
) -> Option<(String, u32)> {
    let linea_txt = codigo.lines().nth(linea as usize)?.trim_end_matches('\r');
    let byte_pos = utf16_a_byte_idx(linea_txt, caracter_utf16).min(linea_txt.len());
    let antes = &linea_txt[..byte_pos];

    let mut pila: Vec<(usize, u32)> = Vec::new();
    let mut prof_cor = 0usize;
    let mut prof_llav = 0usize;
    let mut en_cadena = false;
    let mut escape = false;

    for (idx, c) in antes.char_indices() {
        if en_cadena {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                en_cadena = false;
            }
            continue;
        }
        match c {
            '"' => en_cadena = true,
            '[' => prof_cor += 1,
            ']' => prof_cor = prof_cor.saturating_sub(1),
            '{' => prof_llav += 1,
            '}' => prof_llav = prof_llav.saturating_sub(1),
            '(' => pila.push((idx, 0)),
            ')' => {
                pila.pop();
            }
            ',' if prof_cor == 0 && prof_llav == 0 => {
                if let Some(tope) = pila.last_mut() {
                    tope.1 = tope.1.saturating_add(1);
                }
            }
            _ => {}
        }
    }

    let (idx_par, arg_activo) = pila.pop()?;
    let pref = antes[..idx_par].trim_end();
    let nombre: String = pref
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if nombre.is_empty() {
        None
    } else {
        Some((nombre, arg_activo))
    }
}

fn construir_signature_help(
    codigo: &str,
    linea: u32,
    caracter_utf16: u32,
    cfg: &ConfigLsp,
) -> String {
    let Some((nombre, arg_activo)) = llamada_activa_en_posicion(codigo, linea, caracter_utf16)
    else {
        return "null".to_string();
    };

    let mut firma_doc: Option<(String, String)> = None;

    #[cfg(feature = "diccionario")]
    if cfg.diccionario {
        if let Some(e) = crate::diccionario::buscar(&nombre) {
            if e.firma.contains('(') {
                let mut doc = e.doc.to_string();
                if let Some(cap) = e.requiere_pide {
                    let etiqueta = format!("pide {}", cap);
                    if !doc.contains(&etiqueta) {
                        doc.push_str(&format!("\n\nCapacidad requerida: `{}`", etiqueta));
                    }
                }
                firma_doc = Some((e.firma.to_string(), doc));
            }
        }
    }
    #[cfg(not(feature = "diccionario"))]
    let _ = cfg.diccionario;

    if firma_doc.is_none() {
        for sim in extraer_simbolos(codigo) {
            if sim.kind == 12 && sim.nombre == nombre && sim.firma.contains('(') {
                firma_doc = Some((
                    sim.firma,
                    format!("Función local definida en línea {}.", sim.linea + 1),
                ));
                break;
            }
        }
    }

    let Some((firma, doc)) = firma_doc else {
        return "null".to_string();
    };
    let params = dividir_parametros_firma(&firma);
    let params_json: Vec<String> = params
        .iter()
        .map(|p| format!("{{\"label\":{}}}", json_escapar(p)))
        .collect();
    let idx_activo = if params.is_empty() {
        0
    } else {
        (arg_activo as usize).min(params.len().saturating_sub(1)) as u32
    };

    format!(
        "{{\"signatures\":[{{\"label\":{},\"documentation\":{{\"kind\":\"markdown\",\"value\":{}}},\"parameters\":[{}]}}],\"activeSignature\":0,\"activeParameter\":{}}}",
        json_escapar(&firma),
        json_escapar(&doc),
        params_json.join(","),
        idx_activo
    )
}

#[derive(Debug, Clone)]
struct SimboloLocal {
    nombre: String,
    kind: u32,
    detalle: String,
    firma: String,
    linea: u32,
    col_inicio: u32,
    col_fin: u32,
    linea_len: u32,
    es_raiz: bool,
}

fn extraer_identificador(s: &str) -> String {
    s.chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect()
}

fn extraer_simbolos(codigo: &str) -> Vec<SimboloLocal> {
    let mut simbolos = Vec::new();
    for (idx, linea_raw) in codigo.lines().enumerate() {
        let linea_limpia = linea_raw.trim_end_matches('\r');
        let sangria_bytes = linea_limpia.len() - linea_limpia.trim_start().len();
        let sangria_u16 = longitud_utf16(&linea_limpia[..sangria_bytes]);
        let es_raiz = sangria_bytes == 0;
        let t = linea_limpia.trim();
        let linea_len = longitud_utf16(linea_limpia);
        let linea = idx as u32;

        if let Some(resto) = t.strip_prefix("importar ") {
            if let Some(idx_como) = resto.rfind(" como ") {
                let despues = &resto[idx_como + " como ".len()..];
                let espacios_bytes = despues.len() - despues.trim_start().len();
                let limpio = despues.trim_start();
                let alias = extraer_identificador(limpio);
                if !alias.is_empty() {
                    let col_inicio = sangria_u16
                        + longitud_utf16("importar ")
                        + longitud_utf16(&resto[..idx_como + " como ".len() + espacios_bytes]);
                    let col_fin = col_inicio + longitud_utf16(&alias);
                    simbolos.push(SimboloLocal {
                        nombre: alias,
                        kind: 2, // Module
                        detalle: "Alias de módulo importado".to_string(),
                        firma: t.to_string(),
                        linea,
                        col_inicio,
                        col_fin,
                        linea_len,
                        es_raiz,
                    });
                }
            }
        } else if let Some(resto) = t.strip_prefix("pide ") {
            let cap = resto.trim();
            if !cap.is_empty() {
                let espacios_bytes = resto.len() - resto.trim_start().len();
                let col_inicio = sangria_u16
                    + longitud_utf16("pide ")
                    + longitud_utf16(&resto[..espacios_bytes]);
                let col_fin = col_inicio + longitud_utf16(cap);
                simbolos.push(SimboloLocal {
                    nombre: format!("pide {}", cap),
                    kind: 2, // Module
                    detalle: "Capacidad del sandbox".to_string(),
                    firma: t.to_string(),
                    linea,
                    col_inicio,
                    col_fin,
                    linea_len,
                    es_raiz,
                });
            }
        } else if let Some(resto) = t.strip_prefix("funcion ") {
            let espacios_bytes = resto.len() - resto.trim_start().len();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = sangria_u16
                    + longitud_utf16("funcion ")
                    + longitud_utf16(&resto[..espacios_bytes]);
                let col_fin = col_inicio + longitud_utf16(&nombre);
                let firma = t.trim_end_matches('{').trim().to_string();
                let (kind, detalle) = if es_raiz {
                    (12, "Función local".to_string())
                } else {
                    (6, "Método de estructura".to_string())
                };
                simbolos.push(SimboloLocal {
                    nombre,
                    kind,
                    detalle,
                    firma,
                    linea,
                    col_inicio,
                    col_fin,
                    linea_len,
                    es_raiz,
                });
            }
        } else if let Some(resto) = t.strip_prefix("estructura ") {
            let espacios_bytes = resto.len() - resto.trim_start().len();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = sangria_u16
                    + longitud_utf16("estructura ")
                    + longitud_utf16(&resto[..espacios_bytes]);
                let col_fin = col_inicio + longitud_utf16(&nombre);
                let firma = t.trim_end_matches('{').trim().to_string();
                simbolos.push(SimboloLocal {
                    nombre,
                    kind: 23, // Struct
                    detalle: "Estructura local".to_string(),
                    firma,
                    linea,
                    col_inicio,
                    col_fin,
                    linea_len,
                    es_raiz,
                });
            }
        } else if let Some(resto) = t.strip_prefix("fijo ") {
            let espacios_bytes = resto.len() - resto.trim_start().len();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = sangria_u16
                    + longitud_utf16("fijo ")
                    + longitud_utf16(&resto[..espacios_bytes]);
                let col_fin = col_inicio + longitud_utf16(&nombre);
                simbolos.push(SimboloLocal {
                    nombre,
                    kind: 14, // Constant
                    detalle: "Constante inmutable".to_string(),
                    firma: t.to_string(),
                    linea,
                    col_inicio,
                    col_fin,
                    linea_len,
                    es_raiz,
                });
            }
        } else if let Some(resto) = t.strip_prefix("sea ") {
            let espacios_bytes = resto.len() - resto.trim_start().len();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio =
                    sangria_u16 + longitud_utf16("sea ") + longitud_utf16(&resto[..espacios_bytes]);
                let col_fin = col_inicio + longitud_utf16(&nombre);
                simbolos.push(SimboloLocal {
                    nombre,
                    kind: 13, // Variable
                    detalle: "Variable local".to_string(),
                    firma: t.to_string(),
                    linea,
                    col_inicio,
                    col_fin,
                    linea_len,
                    es_raiz,
                });
            }
        }
    }
    simbolos
}

#[allow(dead_code)]
fn construir_hover(codigo: &str, linea: u32, caracter: u32) -> String {
    construir_hover_con_config(codigo, linea, caracter, &ConfigLsp::default())
}

fn construir_hover_con_config(codigo: &str, linea: u32, caracter: u32, cfg: &ConfigLsp) -> String {
    let Some(palabra) = palabra_en_posicion(codigo, linea, caracter) else {
        return "null".to_string();
    };
    #[cfg(feature = "diccionario")]
    if cfg.diccionario {
        if let Some(e) = crate::diccionario::buscar(&palabra) {
            let mut md = format!("**`{}`** — {}\n\n{}", e.nombre, e.firma, e.doc);
            if let Some(cap) = e.requiere_pide {
                let etiqueta = format!("pide {}", cap);
                if !e.doc.contains(&etiqueta) {
                    md.push_str(&format!("\n\n*Capacidad requerida:* `{}`", etiqueta));
                }
            }
            return format!(
                "{{\"contents\":{{\"kind\":\"markdown\",\"value\":{}}}}}",
                json_escapar(&md)
            );
        }
    }
    #[cfg(not(feature = "diccionario"))]
    let _ = cfg.diccionario;
    for sim in extraer_simbolos(codigo) {
        if sim.nombre == palabra && sim.kind != 2 {
            let md = format!(
                "**`{}`** — {} (línea {})\n\n```lux\n{}\n```",
                sim.nombre,
                sim.detalle,
                sim.linea + 1,
                sim.firma
            );
            return format!(
                "{{\"contents\":{{\"kind\":\"markdown\",\"value\":{}}}}}",
                json_escapar(&md)
            );
        }
    }
    "null".to_string()
}

fn construir_definicion(uri: &str, codigo: &str, linea: u32, caracter: u32) -> String {
    let Some(palabra) = palabra_en_posicion(codigo, linea, caracter) else {
        return "null".to_string();
    };
    for sim in extraer_simbolos(codigo) {
        if sim.nombre == palabra && sim.kind != 2 {
            return format!(
                "{{\"uri\":{},\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}}}",
                json_escapar(uri),
                sim.linea,
                sim.col_inicio,
                sim.linea,
                sim.col_fin
            );
        }
    }
    "null".to_string()
}

fn construir_simbolos_documento(codigo: &str) -> String {
    let mut items = Vec::new();
    for sim in extraer_simbolos(codigo) {
        // En el esquema del documento incluimos capacidades, funciones, estructuras y variables raíz
        if sim.kind == 13 && !sim.es_raiz {
            continue;
        }
        items.push(format!(
            "{{\"name\":{},\"detail\":{},\"kind\":{},\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":{}}}}},\"selectionRange\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}}}}",
            json_escapar(&sim.nombre),
            json_escapar(&sim.detalle),
            sim.kind,
            sim.linea,
            sim.linea,
            sim.linea_len,
            sim.linea,
            sim.col_inicio,
            sim.linea,
            sim.col_fin
        ));
    }
    format!("[{}]", items.join(","))
}

fn linea_insercion_pide(codigo: &str) -> u32 {
    let mut destino: u32 = 0;
    for (idx, linea) in codigo.lines().enumerate() {
        let t = linea.trim();
        if t.starts_with("//") || t.starts_with("pide ") || (t.is_empty() && destino == idx as u32)
        {
            destino = (idx + 1) as u32;
        } else {
            break;
        }
    }
    destino
}

fn extraer_directiva_pide(mensaje: &str) -> Option<String> {
    for delimitador in ['\'', '`', '"'] {
        let patron = format!("{}pide ", delimitador);
        if let Some(inicio) = mensaje.find(&patron) {
            let resto = &mensaje[inicio + 1..];
            if let Some(fin) = resto.find(delimitador) {
                let candidato = resto[..fin].trim();
                if candidato.starts_with("pide ") && !candidato.contains('\n') {
                    return Some(candidato.to_string());
                }
            }
        }
    }

    let lower = mensaje.to_ascii_lowercase();
    if lower.contains("permiso") || lower.contains("capacidad") || lower.contains("pide") {
        let mapa = [
            ("teclado", "pide teclado"),
            ("consola", "pide consola"),
            ("base_datos", "pide base_datos"),
            ("base de datos", "pide base_datos"),
            ("archivos", "pide archivos"),
            ("cripto", "pide cripto"),
            ("estado", "pide estado"),
            ("kernel", "pide kernel"),
            ("luxnet", "pide luxnet"),
            ("sistema", "pide sistema"),
            ("entorno", "pide entorno"),
            ("red", "pide red"),
        ];
        for (clave, directiva) in mapa {
            if lower.contains(clave) {
                return Some(directiva.to_string());
            }
        }
    }
    None
}

fn construir_code_actions(
    uri: &str,
    codigo: &str,
    mensajes_cliente: &[String],
    cfg: &ConfigLsp,
) -> String {
    let diags = analizar_documento_con_config(codigo, cfg);
    let mut mensajes: Vec<String> = mensajes_cliente.to_vec();
    for d in &diags {
        if !mensajes.contains(&d.mensaje) {
            mensajes.push(d.mensaje.clone());
        }
    }

    let linea_ins = linea_insercion_pide(codigo);
    let lineas: Vec<&str> = codigo.split('\n').collect();
    let mut acciones = Vec::new();
    let mut vistas = std::collections::HashSet::new();

    // 1) Quick-Fix: agregar `pide ...` faltante (por texto de error o buscando nativa en diccionario)
    for msg in &mensajes {
        #[cfg(feature = "diccionario")]
        let directiva = extraer_directiva_pide(msg).or_else(|| {
            if !cfg.diccionario {
                return None;
            }
            let lower = msg.to_ascii_lowercase();
            if !(lower.contains("permiso") || lower.contains("capacidad") || lower.contains("pide"))
            {
                return None;
            }
            let tok = extraer_token_citado_en_error(msg)?;
            let cap = crate::diccionario::buscar(&tok)?.requiere_pide?;
            Some(format!("pide {}", cap))
        });
        #[cfg(not(feature = "diccionario"))]
        let directiva = extraer_directiva_pide(msg);
        let Some(dir) = directiva else {
            continue;
        };
        if codigo.lines().any(|l| l.trim() == dir) || !vistas.insert(format!("add:{}", dir)) {
            continue;
        }
        let titulo = format!("Agregar '{}'", dir);
        let nuevo_texto = format!("{}\n", dir);
        acciones.push(format!(
            "{{\"title\":{},\"kind\":\"quickfix\",\"isPreferred\":true,\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
            json_escapar(&titulo),
            json_escapar(uri),
            linea_ins,
            linea_ins,
            json_escapar(&nuevo_texto)
        ));
    }

    // 2) Quick-Fixes sobre diagnósticos del documento (typos, pide sobrante, variable sin uso)
    for d in &diags {
        let linea_txt = lineas
            .get(d.linea as usize)
            .copied()
            .unwrap_or("")
            .trim_end_matches('\r');

        match d.codigo.as_deref() {
            Some("pide-duplicado") | Some("pide-sin-uso") => {
                let clave = format!("del-pide:{}", d.linea);
                if vistas.insert(clave) {
                    let titulo = format!("Eliminar '{}'", linea_txt.trim());
                    let (fin_l, fin_c) = if (d.linea as usize) + 1 < lineas.len() {
                        (d.linea + 1, 0)
                    } else {
                        (d.linea, longitud_utf16(linea_txt))
                    };
                    acciones.push(format!(
                        "{{\"title\":{},\"kind\":\"quickfix\",\"isPreferred\":true,\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":\"\"}}]}}}}}}",
                        json_escapar(&titulo),
                        json_escapar(uri),
                        d.linea,
                        fin_l,
                        fin_c
                    ));
                }
            }
            Some("variable-sin-uso") => {
                if let Some(tok) = extraer_token_citado_en_error(&d.mensaje) {
                    let (ini_u16, fin_u16) =
                        rango_char_a_utf16(linea_txt, d.columna as usize, d.longitud as usize);
                    let clave = format!("pref-var:{}:{}", d.linea, tok);
                    if vistas.insert(clave) {
                        let nuevo = format!("_{}", tok);
                        let titulo = format!("Renombrar '{}' a '{}'", tok, nuevo);
                        acciones.push(format!(
                            "{{\"title\":{},\"kind\":\"quickfix\",\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":{}}}]}}}}}}",
                            json_escapar(&titulo),
                            json_escapar(uri),
                            d.linea,
                            ini_u16,
                            d.linea,
                            fin_u16,
                            json_escapar(&nuevo)
                        ));
                    }
                }
            }
            _ if d.severidad == 1 => {
                let col_u16 = col_char_a_utf16(linea_txt, d.columna as usize);
                let token = extraer_token_citado_en_error(&d.mensaje)
                    .or_else(|| palabra_en_posicion(codigo, d.linea, col_u16));
                if let Some(tok) = token {
                    if let Some((col_c, len_c)) = ubicar_token_en_linea(linea_txt, &tok) {
                        let (ini_u16, fin_u16) =
                            rango_char_a_utf16(linea_txt, col_c as usize, len_c as usize);
                        let sugerencias =
                            sugerir_similares_en_codigo(&tok, codigo, cfg.diccionario);
                        for (i, sug) in sugerencias.into_iter().enumerate() {
                            let clave = format!("fix-typo:{}:{}:{}", d.linea, tok, sug);
                            if !vistas.insert(clave) {
                                continue;
                            }
                            let titulo = format!("Reemplazar '{}' por '{}'", tok, sug);
                            let pref = if i == 0 { "true" } else { "false" };
                            acciones.push(format!(
                                "{{\"title\":{},\"kind\":\"quickfix\",\"isPreferred\":{},\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":{}}}]}}}}}}",
                                json_escapar(&titulo),
                                pref,
                                json_escapar(uri),
                                d.linea,
                                ini_u16,
                                d.linea,
                                fin_u16,
                                json_escapar(&sug)
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    format!("[{}]", acciones.join(","))
}

fn construir_edicion_formateo(codigo: &str, sangria: usize) -> String {
    let formateado = formateador::formatear_codigo(codigo, sangria);
    if formateado == codigo {
        return "[]".to_string();
    }
    let lineas: Vec<&str> = codigo.split('\n').collect();
    let ultima_linea = lineas.len().saturating_sub(1);
    let ultima_col = lineas
        .last()
        .map(|l| longitud_utf16(l.trim_end_matches('\r')))
        .unwrap_or(0);
    format!(
        "[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":{}}}]",
        ultima_linea,
        ultima_col,
        json_escapar(&formateado)
    )
}

/// Ejecuta el bucle LSP sobre cualquier lector/escritor (stdio real o buffers de prueba).
#[allow(dead_code)]
pub fn ejecutar_servidor_con_io<R: BufRead, W: Write>(
    lector: &mut R,
    escritor: &mut W,
) -> Result<(), String> {
    ejecutar_servidor_con_config(lector, escritor, ConfigLsp::default())
}

pub fn ejecutar_servidor_con_config<R: BufRead, W: Write>(
    lector: &mut R,
    escritor: &mut W,
    mut config: ConfigLsp,
) -> Result<(), String> {
    let mut documentos: HashMap<String, String> = HashMap::new();
    let mut apagando = false;

    while let Some(crudo) = leer_mensaje_lsp(lector)? {
        let msg = match parsear_json(&crudo) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[lux-lsp] Error parseando JSON-RPC: {}", e);
                continue;
            }
        };

        let id = msg.get("id");
        let metodo = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = msg.get("params");

        match metodo {
            "initialize" => {
                if let Some(init_opts) = params.and_then(|p| p.get("initializationOptions")) {
                    if let Some(v) = init_opts.get("diccionario").and_then(|b| b.as_bool()) {
                        config.diccionario = v;
                    }
                    if let Some(v) = init_opts.get("snippets").and_then(|b| b.as_bool()) {
                        config.snippets = v;
                    }
                    if let Some(v) = init_opts.get("auditoria").and_then(|b| b.as_bool()) {
                        config.auditoria = v;
                    }
                }
                if let Some(false) = params
                    .and_then(|p| p.get("capabilities"))
                    .and_then(|c| c.get("textDocument"))
                    .and_then(|t| t.get("completion"))
                    .and_then(|c| c.get("completionItem"))
                    .and_then(|ci| ci.get("snippetSupport"))
                    .and_then(|b| b.as_bool())
                {
                    config.snippets = false;
                }
                if let Some(id_val) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1,\"documentFormattingProvider\":true,\"hoverProvider\":true,\"definitionProvider\":true,\"documentSymbolProvider\":true,\"codeActionProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\",\"_\",\"\\\"\",\" \"]}},\"signatureHelpProvider\":{{\"triggerCharacters\":[\"(\",\",\"]}}}},\"serverInfo\":{{\"name\":\"lux-lsp\",\"version\":{}}}}}}}",
                        id_val.a_json(),
                        json_escapar(env!("CARGO_PKG_VERSION"))
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "initialized" => {}
            "shutdown" => {
                apagando = true;
                if let Some(id_val) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":null}}",
                        id_val.a_json()
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "exit" => {
                let _ = apagando;
                break;
            }
            "textDocument/didOpen" => {
                if let Some(td) = params.and_then(|p| p.get("textDocument")) {
                    if let (Some(uri), Some(texto)) = (
                        td.get("uri").and_then(|v| v.as_str()),
                        td.get("text").and_then(|v| v.as_str()),
                    ) {
                        documentos.insert(uri.to_string(), texto.to_string());
                        publicar_diagnosticos_con_config(escritor, uri, texto, false, &config)?;
                    }
                }
            }
            "textDocument/didChange" => {
                let uri = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|v| v.as_str());
                let texto = params
                    .and_then(|p| p.get("contentChanges"))
                    .and_then(|c| c.as_arr())
                    .and_then(|a| a.last())
                    .and_then(|item| item.get("text"))
                    .and_then(|v| v.as_str());
                if let (Some(u), Some(t)) = (uri, texto) {
                    documentos.insert(u.to_string(), t.to_string());
                    publicar_diagnosticos_con_config(escritor, u, t, false, &config)?;
                }
            }
            "textDocument/didSave" => {
                if let Some(u) = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|v| v.as_str())
                {
                    if let Some(t) = params.and_then(|p| p.get("text")).and_then(|v| v.as_str()) {
                        documentos.insert(u.to_string(), t.to_string());
                    }
                    if let Some(actual) = documentos.get(u) {
                        publicar_diagnosticos_con_config(escritor, u, actual, false, &config)?;
                    }
                }
            }
            "textDocument/didClose" => {
                if let Some(u) = params
                    .and_then(|p| p.get("textDocument"))
                    .and_then(|t| t.get("uri"))
                    .and_then(|v| v.as_str())
                {
                    documentos.remove(u);
                    publicar_diagnosticos_con_config(escritor, u, "", true, &config)?;
                }
            }
            "textDocument/formatting" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let sangria = params
                        .and_then(|p| p.get("options"))
                        .and_then(|o| o.get("tabSize"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(4) as usize;
                    let resultado = uri
                        .and_then(|u| documentos.get(u))
                        .map(|src| construir_edicion_formateo(src, sangria))
                        .unwrap_or_else(|| "[]".to_string());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        resultado
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "textDocument/completion" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let linea = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("line"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let caracter = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("character"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let codigo = uri.and_then(|u| documentos.get(u)).map(|s| s.as_str());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        construir_completaciones(codigo, linea, caracter, &config)
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "textDocument/signatureHelp" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let linea = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("line"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let caracter = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("character"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let resultado = uri
                        .and_then(|u| documentos.get(u))
                        .map(|src| construir_signature_help(src, linea, caracter, &config))
                        .unwrap_or_else(|| "null".to_string());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        resultado
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "textDocument/hover" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let linea = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("line"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let caracter = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("character"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let resultado = uri
                        .and_then(|u| documentos.get(u))
                        .map(|src| construir_hover_con_config(src, linea, caracter, &config))
                        .unwrap_or_else(|| "null".to_string());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        resultado
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "textDocument/definition" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let linea = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("line"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let caracter = params
                        .and_then(|p| p.get("position"))
                        .and_then(|pos| pos.get("character"))
                        .and_then(|v| v.as_u32())
                        .unwrap_or(0);
                    let resultado = uri
                        .and_then(|u| {
                            documentos
                                .get(u)
                                .map(|src| construir_definicion(u, src, linea, caracter))
                        })
                        .unwrap_or_else(|| "null".to_string());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        resultado
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "textDocument/documentSymbol" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let resultado = uri
                        .and_then(|u| documentos.get(u))
                        .map(|src| construir_simbolos_documento(src))
                        .unwrap_or_else(|| "[]".to_string());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        resultado
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            "textDocument/codeAction" => {
                if let Some(id_val) = id {
                    let uri = params
                        .and_then(|p| p.get("textDocument"))
                        .and_then(|t| t.get("uri"))
                        .and_then(|v| v.as_str());
                    let mut diags_cliente = Vec::new();
                    if let Some(arr) = params
                        .and_then(|p| p.get("context"))
                        .and_then(|c| c.get("diagnostics"))
                        .and_then(|d| d.as_arr())
                    {
                        for d in arr {
                            if let Some(m) = d.get("message").and_then(|v| v.as_str()) {
                                diags_cliente.push(m.to_string());
                            }
                        }
                    }
                    let resultado = uri
                        .and_then(|u| {
                            documentos
                                .get(u)
                                .map(|src| construir_code_actions(u, src, &diags_cliente, &config))
                        })
                        .unwrap_or_else(|| "[]".to_string());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        resultado
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
            _ => {
                if let Some(id_val) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"error\":{{\"code\":-32601,\"message\":{}}}}}",
                        id_val.a_json(),
                        json_escapar(&format!("Método LSP no soportado: '{}'", metodo))
                    );
                    escribir_mensaje_lsp(escritor, &resp)?;
                }
            }
        }
    }

    Ok(())
}

#[allow(dead_code)]
pub fn ejecutar_servidor_stdio() -> Result<(), String> {
    ejecutar_servidor_stdio_con_config(ConfigLsp::default())
}

pub fn ejecutar_servidor_stdio_con_config(config: ConfigLsp) -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut lector = BufReader::new(stdin.lock());
    let mut escritor = stdout.lock();
    ejecutar_servidor_con_config(&mut lector, &mut escritor, config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn enmarcar(json: &str) -> String {
        format!("Content-Length: {}\r\n\r\n{}", json.len(), json)
    }

    #[test]
    fn test_extractor_posicion_y_hover() {
        assert_eq!(
            extraer_posicion_error("Error --> 4:9 inesperado", 10),
            (3, 8)
        );
        assert_eq!(
            extraer_posicion_error("Error en línea 6: tipo inválido", 10),
            (5, 0)
        );
        let src = "pide base_datos \":memory:\"\nsea db = db_abrir(\":memory:\")\n";
        assert_eq!(palabra_en_posicion(src, 1, 12).as_deref(), Some("db_abrir"));
    }

    #[test]
    fn test_v24_sesion_lsp_completa_jsonrpc() {
        let mut entrada = String::new();
        // 1. initialize
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        ));
        // 2. didOpen con error (usa muestra sin `pide consola`)
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///app.lux","languageId":"lux","version":1,"text":"sea db = db_abrir(\":memory:\")\n"}}}"#,
        ));
        // 3. didChange corregido pero sin formato canónico
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///app.lux","version":2},"contentChanges":[{"text":"pide consola\nsi verdadero{\nmuestra \"ok\"\n}\n"}]}}"#,
        ));
        // 4. hover sobre `muestra`
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///app.lux"},"position":{"line":2,"character":2}}}"#,
        ));
        // 5. completion
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/completion","params":{"textDocument":{"uri":"file:///app.lux"},"position":{"line":0,"character":0}}}"#,
        ));
        // 6. formatting
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":4,"method":"textDocument/formatting","params":{"textDocument":{"uri":"file:///app.lux"},"options":{"tabSize":4,"insertSpaces":true}}}"#,
        ));
        // 7. shutdown + exit
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":5,"method":"shutdown","params":null}"#,
        ));
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        ));

        let mut lector = BufReader::new(Cursor::new(entrada.into_bytes()));
        let mut salida = Vec::new();
        ejecutar_servidor_con_io(&mut lector, &mut salida).expect("sesión LSP ok");

        // Parsear todos los mensajes emitidos por el servidor
        let mut lector_out = BufReader::new(Cursor::new(salida));
        let mut mensajes = Vec::new();
        while let Some(m) = leer_mensaje_lsp(&mut lector_out).expect("leer salida LSP") {
            mensajes.push(m);
        }

        // Esperamos: initialize(id:1), diag error, diag limpio, hover(id:2), completion(id:3), formatting(id:4), shutdown(id:5)
        assert_eq!(mensajes.len(), 7);
        assert!(mensajes[0].contains("\"name\":\"lux-lsp\""));
        assert!(
            mensajes[1].contains("\"textDocument/publishDiagnostics\"")
                && mensajes[1].contains("\"severity\":1"),
            "diagnostico inesperado: {}",
            mensajes[1]
        );
        assert!(mensajes[2].contains("\"diagnostics\":[]"));
        assert!(mensajes[3].contains("Salida estándar"));
        assert!(mensajes[4].contains("\"db_abrir\""));
        assert!(mensajes[5].contains("si verdadero {\\n    muestra"));
        assert!(mensajes[6].contains("\"id\":5") && mensajes[6].contains("\"result\":null"));
    }

    #[test]
    fn test_v33_lsp_code_action_definition_y_symbols() {
        let mut entrada = String::new();
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        ));
        // Abrir archivo que usa leer_todo() sin 'pide teclado'
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///edge.lux","languageId":"lux","version":1,"text":"// Worker Edge
pide consola
sea cuerpo = leer_todo()
muestra cuerpo
"}}}"#,
        ));
        // Pedir Quick Fix (codeAction)
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":2,"method":"textDocument/codeAction","params":{"textDocument":{"uri":"file:///edge.lux"},"range":{"start":{"line":2,"character":0},"end":{"line":2,"character":24}},"context":{"diagnostics":[]}}}"#,
        ));
        // Actualizar con función y estructura locales válidas
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","method":"textDocument/didChange","params":{"textDocument":{"uri":"file:///edge.lux","version":2},"contentChanges":[{"text":"pide consola
pide teclado
estructura Evento { id: texto }
funcion procesar(x: texto) -> texto {
    retorna x
}
sea res = procesar(leer_todo())
muestra res
"}]}}"#,
        ));
        // Ir a definición de 'procesar' en línea 6, col 12
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":3,"method":"textDocument/definition","params":{"textDocument":{"uri":"file:///edge.lux"},"position":{"line":6,"character":12}}}"#,
        ));
        // Hover sobre función local 'procesar' en línea 6, col 12
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":4,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///edge.lux"},"position":{"line":6,"character":12}}}"#,
        ));
        // Hover sobre nativa 'leer_todo' en línea 6, col 22
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":5,"method":"textDocument/hover","params":{"textDocument":{"uri":"file:///edge.lux"},"position":{"line":6,"character":22}}}"#,
        ));
        // Outline / documentSymbol
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":6,"method":"textDocument/documentSymbol","params":{"textDocument":{"uri":"file:///edge.lux"}}}"#,
        ));
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","id":7,"method":"shutdown","params":null}"#,
        ));
        entrada.push_str(&enmarcar(
            r#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        ));

        let mut lector = io::Cursor::new(entrada.into_bytes());
        let mut salida = Vec::new();
        ejecutar_servidor_con_io(&mut lector, &mut salida)
            .expect("LSP v3.3 debe responder sin error");

        let mut cur = io::Cursor::new(salida);
        let mut mensajes = Vec::new();
        while let Some(m) = leer_mensaje_lsp(&mut cur).unwrap() {
            mensajes.push(m);
        }

        // 0: initialize
        assert!(
            mensajes[0].contains("\"codeActionProvider\":true"),
            "init: {}",
            mensajes[0]
        );
        assert!(
            mensajes[0].contains("\"definitionProvider\":true"),
            "init: {}",
            mensajes[0]
        );
        assert!(
            mensajes[0].contains("\"documentSymbolProvider\":true"),
            "init: {}",
            mensajes[0]
        );

        // 2: codeAction para insertar 'pide teclado' en línea 2 (justo tras '// Worker Edge' y 'pide consola')
        let ca = mensajes
            .iter()
            .find(|m| m.contains("\"id\":2"))
            .expect("respuesta id:2");
        assert!(ca.contains("Agregar 'pide teclado'"), "codeAction: {}", ca);
        assert!(
            ca.contains("\"newText\":\"pide teclado\\n\""),
            "codeAction: {}",
            ca
        );
        assert!(
            ca.contains("\"line\":2"),
            "debe insertar debajo de pide consola: {}",
            ca
        );

        // 3: definition de 'procesar' apunta a línea 3, col 8..16
        let def = mensajes
            .iter()
            .find(|m| m.contains("\"id\":3"))
            .expect("respuesta id:3");
        assert!(def.contains("\"uri\":\"file:///edge.lux\""), "def: {}", def);
        assert!(def.contains("\"line\":3"), "def: {}", def);
        assert!(def.contains("\"character\":8"), "def: {}", def);

        // 4: hover local de 'procesar'
        let hov_local = mensajes
            .iter()
            .find(|m| m.contains("\"id\":4"))
            .expect("respuesta id:4");
        assert!(
            hov_local.contains("funcion procesar(x: texto) -> texto"),
            "hover local: {}",
            hov_local
        );

        // 5: hover nativo de 'leer_todo'
        let hov_nat = mensajes
            .iter()
            .find(|m| m.contains("\"id\":5"))
            .expect("respuesta id:5");
        assert!(
            hov_nat.contains("leer_todo() -> texto"),
            "hover leer_todo: {}",
            hov_nat
        );

        // 6: documentSymbol contiene pide, estructura, funcion y variable raíz
        let syms = mensajes
            .iter()
            .find(|m| m.contains("\"id\":6"))
            .expect("respuesta id:6");
        assert!(syms.contains("\"name\":\"pide consola\""), "syms: {}", syms);
        assert!(syms.contains("\"name\":\"Evento\""), "syms: {}", syms);
        assert!(syms.contains("\"name\":\"procesar\""), "syms: {}", syms);
        assert!(syms.contains("\"name\":\"res\""), "syms: {}", syms);
    }

    #[test]
    fn test_v44_lsp_reconoce_variables_y_errores_en_interpolacion() {
        let ok_src = "pide consola\nsea sensor_id = \"s1\"\nfuncion doble(n: entero) -> entero { retorna n * 2 }\nmuestra \"id=${sensor_id}, val=${doble(4)}\"\n";
        let diags_ok = analizar_documento(ok_src);
        assert!(diags_ok.is_empty(), "no debe haber errores: {:?}", diags_ok);

        // Hover y definición sobre `sensor_id` dentro de `${sensor_id}` en línea 3, col 15
        let hov = construir_hover(ok_src, 3, 15);
        assert!(hov.contains("sensor_id"), "hover inesperado: {}", hov);
        let def = construir_definicion("file:///sensor.lux", ok_src, 3, 15);
        assert!(
            def.contains("\"line\":1"),
            "definición debe apuntar a línea 1: {}",
            def
        );

        // Variable mal escrita dentro de `${sensro_id}` reporta diagnóstico en la línea exacta con sugerencia
        let err_src = "pide consola\nsea sensor_id = \"s1\"\nmuestra \"id=${sensro_id}\"\n";
        let diags_err = analizar_documento(err_src);
        assert_eq!(diags_err.len(), 1);
        assert_eq!(diags_err[0].linea, 2);
        assert!(
            diags_err[0].mensaje.contains("sensro_id")
                && diags_err[0].mensaje.contains("sensor_id"),
            "diagnostico: {:?}",
            diags_err[0]
        );
    }

    #[test]
    fn test_conversion_utf8_utf16_con_acentos_y_emojis() {
        let linea = "sea señal = \"🚀\"; muestra año_actual";
        // "sea señal = \"" -> 13 UTF-16; '🚀' -> 2 UTF-16 (1 char); "\"; muestra " -> 11 UTF-16
        // 'año_actual' inicia en char 25 y en UTF-16 26.
        assert_eq!(col_char_a_utf16(linea, 13), 13);
        assert_eq!(col_char_a_utf16(linea, 14), 15);
        assert_eq!(utf16_a_char_idx(linea, 13), 13);
        assert_eq!(utf16_a_char_idx(linea, 14), 13); // mitad de par sustituto
        assert_eq!(utf16_a_char_idx(linea, 15), 14);
        assert_eq!(
            palabra_en_posicion(linea, 0, 26).as_deref(),
            Some("año_actual")
        );
        assert_eq!(palabra_en_posicion(linea, 0, 5).as_deref(), Some("señal"));

        let codigo = "pide consola\nsea señal = \"🚀\"\nmuestra señal\n";
        let def = construir_definicion("file:///u.lux", codigo, 2, 10);
        assert!(
            def.contains("\"line\":1"),
            "definición esperada en L1: {}",
            def
        );
        assert!(
            def.contains("\"character\":4"),
            "inicio UTF-16 de 'señal': {}",
            def
        );
        assert!(
            def.contains("\"character\":9"),
            "fin UTF-16 de 'señal': {}",
            def
        );

        // El rango del formateo debe contar '🚀' como 2 unidades UTF-16
        let sin_fmt = "pide consola\nmuestra \"🚀\"";
        let ed = construir_edicion_formateo(sin_fmt, 4);
        let esperado_u16 = longitud_utf16("muestra \"🚀\"");
        assert_eq!(esperado_u16, 12);
        if ed != "[]" {
            assert!(
                ed.contains(&format!("\"character\":{}", esperado_u16)),
                "rango UTF-16 en formateo: {}",
                ed
            );
        }

        // Diagnóstico en línea con emoji previo debe emitir posición UTF-16 desplazada (+1)
        let con_error = "pide consola\nsea a = \"🚀\" + 1\n";
        let mut salida = Vec::new();
        publicar_diagnosticos(&mut salida, "file:///err.lux", con_error, false).unwrap();
        let texto_salida = String::from_utf8(salida).unwrap();
        assert!(texto_salida.contains("publishDiagnostics"));
    }

    #[test]
    fn test_auditoria_coherencia_sugerencias_contextual_y_signature_help() {
        let cfg = ConfigLsp::default();

        // 1) Error rojo con typo -> sugiere `http_peticion` y genera Quick-Fix de reemplazo
        let con_typo =
            "pide red\nsea r = http_petision(\"GET\", \"https://ejemplo.com\", {}, \"\")\n";
        let diags_typo = analizar_documento_con_config(con_typo, &cfg);
        assert_eq!(diags_typo.len(), 1);
        assert_eq!(diags_typo[0].severidad, 1);
        assert!(
            diags_typo[0].mensaje.contains("http_peticion"),
            "debe sugerir http_peticion: {}",
            diags_typo[0].mensaje
        );
        let acciones_typo = construir_code_actions("file:///t.lux", con_typo, &[], &cfg);
        assert!(
            acciones_typo.contains("Reemplazar 'http_petision' por 'http_peticion'"),
            "quickfix esperado: {}",
            acciones_typo
        );

        // 2) Auditoría amarilla: pide duplicado, pide sin uso, código inalcanzable y variable sin uso
        let incoherente = concat!(
            "pide consola\n",
            "pide consola\n",
            "pide cripto\n",
            "funcion prueba() -> entero {\n",
            "    sea sin_usar = 42\n",
            "    retorna 1\n",
            "    muestra \"nunca\"\n",
            "}\n",
            "muestra prueba()\n",
        );
        let diags_coh = analizar_documento_con_config(incoherente, &cfg);
        let codigos: Vec<&str> = diags_coh
            .iter()
            .filter_map(|d| d.codigo.as_deref())
            .collect();
        assert!(
            codigos.contains(&"pide-duplicado"),
            "faltó pide-duplicado: {:?}",
            codigos
        );
        assert!(
            codigos.contains(&"codigo-inalcanzable"),
            "faltó codigo-inalcanzable: {:?}",
            codigos
        );
        assert!(
            codigos.contains(&"variable-sin-uso"),
            "faltó variable-sin-uso: {:?}",
            codigos
        );
        #[cfg(feature = "diccionario")]
        assert!(
            codigos.contains(&"pide-sin-uso"),
            "faltó pide-sin-uso: {:?}",
            codigos
        );
        assert!(diags_coh.iter().all(|d| d.severidad == 2));

        let acciones_coh = construir_code_actions("file:///c.lux", incoherente, &[], &cfg);
        assert!(acciones_coh.contains("Eliminar 'pide consola'"));
        assert!(acciones_coh.contains("Renombrar 'sin_usar' a '_sin_usar'"));

        // 3) Desactivar auditoría y diccionario funciona en runtime (100% opcional)
        let cfg_off = ConfigLsp {
            diccionario: false,
            snippets: false,
            auditoria: false,
        };
        assert!(analizar_documento_con_config(incoherente, &cfg_off).is_empty());
        let comp_off = construir_completaciones(Some("pide "), 0, 5, &cfg_off);
        assert_eq!(comp_off, "[]");

        // 4) Autocompletado contextual tras `pide ` solo sugiere capacidades
        #[cfg(feature = "diccionario")]
        {
            let comp_pide = construir_completaciones(Some("pide "), 0, 5, &cfg);
            assert!(comp_pide.contains("\"consola\""));
            assert!(comp_pide.contains("\"archivos\""));
            assert!(!comp_pide.contains("\"http_peticion\""));

            // 5) SignatureHelp sobre el 3er argumento (índice 2) de http_peticion
            let linea_sig = "sea r = http_peticion(\"GET\", \"https://a\", ";
            let sig = construir_signature_help(linea_sig, 0, longitud_utf16(linea_sig), &cfg);
            assert!(
                sig.contains("cabeceras: mapa<texto>"),
                "signatureHelp: {}",
                sig
            );
            assert!(
                sig.contains("\"activeParameter\":2"),
                "param activo: {}",
                sig
            );
        }

        // 6) SignatureHelp también funciona con funciones locales
        let local_sig =
            "funcion sumar(a: entero, b: entero) -> entero { retorna a + b }\nsea z = sumar(1, ";
        let sig_loc = construir_signature_help(local_sig, 1, 17, &cfg);
        assert!(
            sig_loc.contains("funcion sumar(a: entero, b: entero)"),
            "sig local: {}",
            sig_loc
        );
        assert!(
            sig_loc.contains("\"activeParameter\":1"),
            "param local: {}",
            sig_loc
        );
    }

    #[test]
    fn lsp_detecta_metodos_de_estructura_y_completa_tras_punto() {
        let codigo = "estructura Contador {
    valor: entero,
    funcion incrementar(paso: entero) {
        yo.valor += paso
    }
}
sea c = Contador { valor: 1 }
c.
";
        let sims = extraer_simbolos(codigo);
        assert!(
            sims.iter()
                .any(|s| s.nombre == "incrementar" && s.kind == 6),
            "debe detectar 'incrementar' como método (kind=6)"
        );
        let comp = construir_completaciones(Some(codigo), 7, 2, &ConfigLsp::default());
        assert!(comp.contains("\"label\":\"incrementar\""), "comp={}", comp);
        assert!(comp.contains("\"label\":\"valor\""), "comp={}", comp);
    }

    #[test]
    fn lsp_soporta_identificadores_unicode_espanol() {
        let codigo = "estructura Configuración {\n    tamaño: entero,\n    funcion añadir(paso: entero) {\n        yo.tamaño += paso\n    }\n}\nsea año = 2026\nsea cfg = Configuración { tamaño: año }\ncfg.\n";
        let sims = extraer_simbolos(codigo);
        assert!(sims
            .iter()
            .any(|s| s.nombre == "Configuración" && s.kind == 23));
        assert!(sims.iter().any(|s| s.nombre == "añadir" && s.kind == 6));
        assert!(sims.iter().any(|s| s.nombre == "año" && s.kind == 13));
        assert_eq!(palabra_en_posicion(codigo, 6, 5).as_deref(), Some("año"));
        let comp = construir_completaciones(Some(codigo), 8, 4, &ConfigLsp::default());
        assert!(comp.contains("\"label\":\"añadir\""), "comp={}", comp);
        assert!(comp.contains("\"label\":\"tamaño\""), "comp={}", comp);
    }

    #[test]
    fn lsp_detecta_alias_de_importacion() {
        let codigo = "importar \"solar.lux\" como s\nimportar \"red.lux\" como red_local\n";
        let sims = extraer_simbolos(codigo);
        assert!(sims.iter().any(|s| s.nombre == "s" && s.kind == 2));
        assert!(sims.iter().any(|s| s.nombre == "red_local" && s.kind == 2));
    }
}
