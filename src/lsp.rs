use crate::{cargador, diagnostico, formateador, verificador};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};

#[derive(Debug, Clone)]
struct Diagnostico {
    linea: u32,
    columna: u32,
    longitud: u32,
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

fn analizar_documento(codigo: &str) -> Vec<Diagnostico> {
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
        Diagnostico {
            linea,
            columna,
            longitud: (diag.longitud.max(1) as u32),
            mensaje: e,
        }
    };

    let programa = match cargador::cargar_desde_codigo(codigo, None) {
        Ok(p) => p,
        Err(e) => return vec![construir(e)],
    };
    if let Err(e) = verificador::verificar(&programa) {
        return vec![construir(e)];
    }
    Vec::new()
}

fn publicar_diagnosticos<W: Write>(
    escritor: &mut W,
    uri: &str,
    codigo: &str,
    limpiar: bool,
) -> Result<(), String> {
    let diags = if limpiar {
        Vec::new()
    } else {
        analizar_documento(codigo)
    };
    let mut items = Vec::with_capacity(diags.len());
    for d in diags {
        let fin_col = d.columna.saturating_add(d.longitud.max(1));
        items.push(format!(
            "{{\"range\":{{\"start\":{{\"line\":{},\"character\":{}}},\"end\":{{\"line\":{},\"character\":{}}}}},\"severity\":1,\"source\":\"lux\",\"message\":{}}}",
            d.linea,
            d.columna,
            d.linea,
            fin_col,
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

const CATALOGO_HOVER: &[(&str, u32, &str, &str)] = &[
    ("pide", 14, "Declaración de capacidad", "Declara un permiso explícito del sandbox WASM (`pide consola`, `pide red \"host\"`, `pide base_datos \":memory:\"`, `pide estado`)."),
    ("sea", 14, "Declaración de variable", "Declara una variable mutable: `sea nombre = valor` o tipada `sea m: mapa<texto> = {}`."),
    ("fijo", 14, "Declaración inmutable", "Declara una constante inmutable: `fijo MAX = 10` o `fijo PUERTO: texto = \"8080\"` (bloquea reasignaciones y mutaciones de índice/campo en compilación)."),
    ("funcion", 14, "Declaración de función", "Define una función reutilizable: `funcion suma(a: entero, b: entero) -> entero { ... }`."),
    ("retorna", 14, "Retorno de función", "Devuelve un valor desde la función actual."),
    ("si", 14, "Condicional", "Evalúa una condición booleana: `si cond { ... } sino { ... }`."),
    ("sino", 14, "Rama alternativa", "Bloque alternativo tras `si`."),
    ("mientras", 14, "Bucle condicional", "Repite un bloque mientras la condición sea verdadera."),
    ("para", 14, "Bucle iterativo", "Itera sobre rangos (`para i en 0..10`) o listas."),
    ("coincidir", 14, "Pattern matching", "Compara un valor contra múltiples patrones: `coincidir x { \"a\" => { ... } _ => { ... } }`."),
    ("intentar", 14, "Manejo de errores", "Ejecuta un bloque protegido: `intentar { ... } capturar err { ... }`."),
    ("capturar", 14, "Captura de error", "Recibe el mensaje lanzado por `lanzar` o un fallo del host."),
    ("lanzar", 14, "Lanzar error", "Interrumpe el flujo normal lanzando un mensaje de error capturable."),
    ("estructura", 14, "Tipo compuesto", "Define una estructura de datos con campos tipados."),
    ("importar", 14, "Importar módulo", "Carga otro archivo `.lux` relativo o una dependencia acotada de `lux.toml` (`importar \"@alias\"` / `importar \"alias\"`)."),
    ("muestra", 3, "Salida estándar", "Imprime un valor en consola (requiere `pide consola`)."),
    ("consola", 9, "Capacidad `pide consola`", "Habilita `muestra` para escribir en salida estándar."),
    ("estado", 9, "Capacidad `pide estado`", "Estado clave-valor que sobrevive a Hot-Swapping y migraciones en Enjambre."),
    ("kernel", 9, "Capacidad `pide kernel`", "Habilita el microkernel incrustado: direccionamiento `lux://`, procesos WASM aislados, IPC y memoria compartida `lux://mem/*`."),
    ("luxnet", 9, "Capacidad `pide luxnet`", "Habilita transporte binario LXP/1 full-duplex cifrado (Ed25519 + X25519 + ChaCha20-Poly1305) y soporte relay:// desde Lux."),
    ("kernel_mi_pid", 3, "kernel_mi_pid() -> entero", "Devuelve el PID monotónico propio dentro del microkernel Lux (requiere `pide kernel`)."),
    ("kernel_lanzar", 3, "kernel_lanzar(direccion: texto, codigo_o_ruta: texto, max_fuel: entero, politica: texto) -> entero", "Lanza un proceso WASM aislado bajo `lux://proc/<nombre>` con cuota de fuel y política (`nunca`, `si_falla`, `siempre`)."),
    ("kernel_detener", 3, "kernel_detener(destino: texto) -> booleano", "Detiene un proceso por dirección lógica o `@pid` y reclama sus segmentos de memoria."),
    ("kernel_recargar", 3, "kernel_recargar(destino: texto, nuevo_codigo: texto, fuel: entero) -> entero", "Recarga en caliente (hot-swap atómico sin caída) un proceso vivo en `destino`, preservando buzón pendiente, handles IPC y segmentos `lux://mem/*` con rollback automático si falla."),
    ("kernel_montar", 3, "kernel_montar(alias: texto, destino: texto)", "Monta un alias o prefijo lógico estilo Plan 9 hacia otra dirección `lux://` o `@pid`."),
    ("kernel_desmontar", 3, "kernel_desmontar(alias: texto) -> booleano", "Elimina un alias montado en la tabla de direccionamiento del kernel."),
    ("kernel_enviar", 3, "kernel_enviar(destino: texto, asunto: texto, carga: texto) -> booleano", "Envía un mensaje IPC asíncrono al buzón acotado del destino (devuelve `falso` por backpressure si está lleno)."),
    ("kernel_recibir", 3, "kernel_recibir(timeout_ms: entero) -> mapa<texto>", "Recibe el siguiente mensaje IPC del buzón propio (`origen`, `asunto`, `carga`, `corr_id`)."),
    ("kernel_llamar", 3, "kernel_llamar(destino: texto, asunto: texto, carga: texto, timeout_ms: entero) -> texto", "Ejecuta una llamada RPC síncrona correlacionada con timeout y protección anti-deadlock."),
    ("kernel_responder", 3, "kernel_responder(corr_id: entero, carga: texto) -> booleano", "Responde a una llamada RPC síncrona identificada por `corr_id`."),
    ("kernel_abrir", 3, "kernel_abrir(destino: texto) -> entero", "Resuelve una dirección del microkernel una sola vez y devuelve un descriptor numérico O(1) (>0)."),
    ("kernel_cerrar", 3, "kernel_cerrar(handle: entero) -> booleano", "Cierra un descriptor numérico IPC abierto con `kernel_abrir()` para liberar su slot."),
    ("kernel_enviar_id", 3, "kernel_enviar_id(handle: entero, op: entero, carga: texto) -> booleano", "Envía un mensaje IPC asíncrono en O(1) usando un descriptor numérico y un código de operación."),
    ("kernel_llamar_id", 3, "kernel_llamar_id(handle: entero, op: entero, carga: texto, timeout_ms: entero) -> texto", "Ejecuta una llamada RPC síncrona en O(1) usando un descriptor numérico y un código de operación."),
    ("kernel_mem_crear", 3, "kernel_mem_crear(direccion: texto, tamano: entero)", "Crea un segmento de memoria compartida acotado en `lux://mem/<nombre>`."),
    ("kernel_mem_otorgar", 3, "kernel_mem_otorgar(direccion: texto, destino_pid: entero, escritura: booleano)", "Otorga acceso de lectura o lectura/escritura sobre `lux://mem/<nombre>` a otro PID."),
    ("kernel_mem_escribir", 3, "kernel_mem_escribir(direccion: texto, offset: entero, datos: bytes) -> entero", "Escribe bytes en un segmento compartido y devuelve su nueva versión atómica."),
    ("kernel_mem_leer", 3, "kernel_mem_leer(direccion: texto, offset: entero, longitud: entero) -> bytes", "Lee bytes desde un segmento `lux://mem/<nombre>` autorizado."),
    ("kernel_mem_liberar", 3, "kernel_mem_liberar(direccion: texto) -> booleano", "Libera explícitamente un segmento de memoria compartida propiedad del proceso."),
    ("kernel_mem_otorgar_modo", 3, "kernel_mem_otorgar_modo(direccion: texto, destino_pid: entero, modo: texto)", "Otorga permisos granulares ('r', 'w', 'rw' o 'ninguno') sobre un segmento compartido."),
    ("kernel_mem_presentar", 3, "kernel_mem_presentar(direccion: texto) -> entero", "Publica el back buffer al front buffer de forma atómica, calcula el delta LMDF y despierta lectores."),
    ("kernel_mem_esperar", 3, "kernel_mem_esperar(direccion: texto, version: entero, timeout_ms: entero) -> entero", "Espera sin consumo de CPU hasta que el segmento supere la versión indicada o expire el timeout."),
    ("kernel_mem_delta", 3, "kernel_mem_delta(direccion: texto, desde_version: entero) -> bytes", "Devuelve el paquete binario LMDF (delta por bloques o fotograma completo) desde la versión dada."),
    ("luxnet_mi_id", 3, "luxnet_mi_id() -> texto", "Devuelve la identidad Ed25519 soberana (@clave_hex) del nodo actual."),
    ("luxnet_escuchar", 3, "luxnet_escuchar(direccion: texto) -> entero", "Abre un servidor LXP/1 en host:puerto o detrás de NAT con relay://host:puerto."),
    ("luxnet_puerto", 3, "luxnet_puerto(srv_id: entero) -> entero", "Devuelve el puerto TCP asignado a un servidor LuxNet (0 si usa relay://)."),
    ("luxnet_aceptar", 3, "luxnet_aceptar(srv_id: entero, timeout_ms: entero) -> entero", "Acepta una conexión LXP/1 full-duplex autenticada (0 si expira el timeout)."),
    ("luxnet_conectar", 3, "luxnet_conectar(destino: texto) -> entero", "Conecta por LXP/1 a host:puerto, lux://nombre.lux, lux://@id@ep o relay://ep/@id."),
    ("luxnet_enviar", 3, "luxnet_enviar(conn_id: entero, verbo: texto, id_flujo: entero, ruta: texto, tipo: texto, datos: bytes) -> booleano", "Envía una petición LXP/1 (OBTENER, ENVIAR, SUSCRIBIR, INVOCAR) por el canal emisor."),
    ("luxnet_recibir", 3, "luxnet_recibir(conn_id: entero, timeout_ms: entero) -> mapa<texto>", "Recibe una petición LXP/1 en el canal receptor sin bloquear envíos concurrentes."),
    ("luxnet_responder", 3, "luxnet_responder(conn_id: entero, id_flujo: entero, codigo: entero, tipo: texto, datos: bytes) -> booleano", "Envía una respuesta LXP/1 con código de estado (20=Ok, 21=Evento, 22=FinFlujo)."),
    ("luxnet_emitir", 3, "luxnet_emitir(conn_id: entero, id_flujo: entero, tipo: texto, datos: bytes) -> booleano", "Emite un evento LXP/1 (estado 21) en un flujo suscrito (ideal para deltas LMDF)."),
    ("luxnet_recibir_respuesta", 3, "luxnet_recibir_respuesta(conn_id: entero, timeout_ms: entero) -> mapa<texto>", "Recibe una respuesta o evento LXP/1 en el cliente."),
    ("luxnet_cuerpo_bytes", 3, "luxnet_cuerpo_bytes(conn_id: entero) -> bytes", "Devuelve los bytes crudos de la última petición o respuesta recibida en conn_id."),
    ("luxnet_cerrar", 3, "luxnet_cerrar(handle_id: entero) -> booleano", "Cierra una conexión o servidor LuxNet."),
    ("luxnet_sala_unir", 3, "luxnet_sala_unir(sala: texto, conn_id: entero, id_flujo: entero) -> booleano", "Suscribe una conexión LXP/1 a una sala de difusión multi-cliente sin bloqueo entre visores."),
    ("luxnet_sala_salir", 3, "luxnet_sala_salir(sala: texto, conn_id: entero) -> booleano", "Retira una conexión de una sala de difusión LuxNet."),
    ("luxnet_sala_difundir", 3, "luxnet_sala_difundir(sala: texto, tipo: texto, datos: bytes) -> entero", "Difunde un evento binario (como un delta LMDF) en paralelo a todos los suscriptores de la sala."),
    ("luxnet_sala_recibir", 3, "luxnet_sala_recibir(sala: texto, timeout_ms: entero) -> mapa<texto>", "Recibe el siguiente evento de entrada de cualquier cliente de la sala (incluye conn_id y desconexiones)."),
    ("luxnet_sala_contar", 3, "luxnet_sala_contar(sala: texto) -> entero", "Devuelve el número de clientes activos conectados en la sala."),
    ("puente_disponible", 3, "puente_disponible(runtime: texto) -> booleano", "Verifica si un runtime externo está autorizado por 'pide puente' y disponible en PATH."),
    ("puente_ejecutar", 3, "puente_ejecutar(runtime: texto, args: lista<texto>, entrada: texto, timeout_ms: entero) -> mapa<texto>", "Ejecuta un comando externo autorizado sin shell, con entorno limpio, stdin y timeout."),
    ("puente_lanzar", 3, "puente_lanzar(uri: texto, runtime: texto, args: lista<texto>, [politica: texto]) -> entero", "Lanza un trabajador externo persistente conectado al microkernel por NDJSON con auto-recuperación ('si_falla' por defecto, o 'nunca'/'siempre')."),
    ("puente_llamar", 3, "puente_llamar(uri: texto, asunto: texto, carga: texto, timeout_ms: entero) -> mapa<texto>", "Envía una petición RPC correlacionada a un trabajador puente persistente."),
    ("puente_detener", 3, "puente_detener(uri: texto) -> booleano", "Detiene un trabajador externo del puente y lo da de baja en el microkernel."),
    ("puente_estado", 3, "puente_estado(uri: texto) -> mapa<texto>", "Devuelve el estado de supervisión del trabajador puente (activo, estado, pid, os_pid, politica, reinicios, backoff_ms, ultimo_error)."),
    ("docker_ping", 3, "docker_ping(endpoint: texto) -> booleano", "Verifica conectividad con un Docker Engine (unix:///var/run/docker.sock o tcp://host:2375)."),
    ("docker_listar", 3, "docker_listar(endpoint: texto, todos: booleano) -> texto", "Devuelve el JSON de contenedores activos (o todos) del Docker Engine."),
    ("docker_ejecutar", 3, "docker_ejecutar(endpoint: texto, imagen: texto, cmd: lista<texto>, env: lista<texto>, timeout_ms: entero) -> mapa<texto>", "Crea, ejecuta, espera y limpia un contenedor OCI cuya imagen esté autorizada por 'pide docker'."),
    ("docker_logs", 3, "docker_logs(endpoint: texto, contenedor_id: texto, ultimas: entero) -> texto", "Lee los logs stdout/stderr de un contenedor desempaquetando el framing multiplexado de Docker."),
    ("docker_detener", 3, "docker_detener(endpoint: texto, contenedor_id: texto) -> booleano", "Envía una orden de detención limpia a un contenedor Docker."),
    ("kernel_inspeccionar", 3, "kernel_inspeccionar(direccion: texto) -> texto", "Consulta en JSON el `/proc` virtual del microkernel (`lux://sistema/procesos`, `montajes`, `memoria`, `eventos`, `resumen`)."),
    ("base_datos", 9, "Capacidad `pide base_datos`", "Habilita SQLite embebido (soporta ruta granular o `\":memory:\"`)."),
    ("red", 9, "Capacidad `pide red`", "Habilita cliente/servidor HTTP, HTTPS y WebSockets con control granular de destinos."),
    ("cripto", 9, "Capacidad `pide cripto`", "Habilita `uuid_v4`, `sha256`, `hmac_sha256` y primitivas `ring`."),
    ("teclado", 9, "Capacidad `pide teclado`", "Habilita `leer()` y `leer_todo()` sobre entrada estándar WASI (`fd_read`)."),
    ("entorno", 9, "Capacidad `pide entorno`", "Habilita lectura controlada de variables de entorno con lista blanca opcional."),
    ("archivos", 9, "Capacidad `pide archivos`", "Habilita lectura y escritura de archivos blindada por sandbox Zero-TOCTOU (`openat2`/`openat`, anti-symlink y anti-FIFO). Usa `pide archivos \"enlaces:<ruta>\"` para permitir enlaces simbólicos relativos internos únicamente en lectura e inspección (`leer_archivo`, `leer_bytes`, `listar_carpeta`, `existe_archivo`, `info_archivo`)."),
    ("leer", 3, "leer() -> texto", "Lee una línea desde entrada estándar (hasta 1024 bytes; requiere `pide teclado`)."),
    ("leer_todo", 3, "leer_todo() -> texto", "Lee entrada estándar completa hasta EOF en bloques dinámicos (WASI puro, ideal para payloads JSON/Edge; requiere `pide teclado`)."),
    ("leer_archivo", 3, "leer_archivo(ruta: texto) -> texto", "Lee un archivo regular UTF-8 dentro del sandbox Zero-TOCTOU (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`)."),
    ("escribir_archivo", 3, "escribir_archivo(ruta: texto, contenido: texto) -> booleano", "Escribe o reemplaza un archivo regular dentro del sandbox Zero-TOCTOU (requiere `pide archivos`; siempre bloquea enlaces simbólicos)."),
    ("agregar_archivo", 3, "agregar_archivo(ruta: texto, contenido: texto) -> booleano", "Agrega texto al final de un archivo regular dentro del sandbox Zero-TOCTOU (requiere `pide archivos`; siempre bloquea enlaces simbólicos)."),
    ("existe_archivo", 3, "existe_archivo(ruta: texto) -> booleano", "Verifica si existe una ruta dentro del sandbox sin seguir enlaces simbólicos por defecto, o siguiendo enlaces relativos internos con `pide archivos \"enlaces:<ruta>\"`."),
    ("borrar_archivo", 3, "borrar_archivo(ruta: texto) -> booleano", "Elimina un archivo o carpeta vía `unlinkat` sin seguir enlaces simbólicos (si la ruta es un enlace, borra solo el enlace; requiere `pide archivos`)."),
    ("crear_carpeta", 3, "crear_carpeta(ruta: texto) -> booleano", "Crea carpetas paso a paso con `mkdirat` dentro del sandbox (requiere `pide archivos`; siempre bloquea enlaces simbólicos)."),
    ("listar_carpeta", 3, "listar_carpeta(ruta: texto) -> lista<texto>", "Lista nombres de entradas de un directorio abierto por descriptor seguro (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`)."),
    ("leer_bytes", 3, "leer_bytes(ruta: texto) -> bytes", "Lee bytes crudos de un archivo regular dentro del sandbox (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`)."),
    ("escribir_bytes", 3, "escribir_bytes(ruta: texto, datos: bytes) -> booleano", "Escribe bytes crudos en un archivo regular dentro del sandbox (requiere `pide archivos`; siempre bloquea enlaces simbólicos)."),
    ("info_archivo", 3, "info_archivo(ruta: texto) -> mapa<texto>", "Inspecciona metadatos de una ruta de forma Zero-TOCTOU devolviendo un mapa con las claves `existe` (`\"verdadero\"`/`\"falso\"`), `tipo` (`\"archivo\"`, `\"carpeta\"`, `\"inexistente\"`), `tamano`, `modificado_ms` y `solo_lectura` (`\"verdadero\"`/`\"falso\"`) (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`)."),
    ("sistema", 9, "Capacidad `pide sistema`", "Capacidad privilegiada para ejecutar comandos del sistema operativo."),
    ("db_abrir", 3, "db_abrir(ruta: texto) -> entero", "Abre una base de datos SQLite embebida y devuelve su manejador (requiere `pide base_datos`)."),
    ("db_ejecutar", 3, "db_ejecutar(db, sql, params) -> entero", "Ejecuta una sentencia SQL preparada (INSERT/UPDATE/CREATE) y devuelve filas afectadas."),
    ("db_consultar", 3, "db_consultar(db, sql, params) -> lista<mapa<texto>>", "Ejecuta un SELECT parametrizado y devuelve la lista de filas."),
    ("db_cerrar", 3, "db_cerrar(db)", "Cierra el manejador de base de datos SQLite."),
    ("estado_guardar", 3, "estado_guardar(clave: texto, valor: texto)", "Persiste un valor en el host para sobrevivir a recargas en caliente (requiere `pide estado`)."),
    ("estado_leer", 3, "estado_leer(clave: texto) -> texto", "Lee una clave persistida en el estado del host."),
    ("estado_existe", 3, "estado_existe(clave: texto) -> booleano", "Indica si existe una clave en el estado persistente del host."),
    ("estado_borrar", 3, "estado_borrar(clave: texto) -> booleano", "Elimina una clave del estado persistente."),
    ("recarga_pendiente", 3, "recarga_pendiente() -> booleano", "Devuelve verdadero cuando `lux vigilar` tiene una nueva versión lista para Hot-Swap."),
    ("enjambre_migrar", 3, "enjambre_migrar(destino: texto, secreto: texto)", "Empaqueta y migra el estado vivo del programa a otro `lux nodo` remoto."),
    ("http_servidor", 3, "http_servidor(direccion: texto) -> entero", "Inicia un servidor HTTP local preservado durante Hot-Swapping (requiere `pide red`)."),
    ("http_aceptar", 3, "http_aceptar(srv: entero) -> mapa<texto>", "Acepta la siguiente petición HTTP entrante."),
    ("http_responder", 3, "http_responder(req_id, estado, cabeceras, cuerpo)", "Envía la respuesta HTTP para una petición aceptada."),
    ("http_obtener", 3, "http_obtener(url: texto) -> mapa<texto>", "Realiza una petición HTTP/HTTPS GET (requiere `pide red`)."),
    ("http_enviar", 3, "http_enviar(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto, timeout_ms?: entero) -> mapa<texto>", "Realiza una petición HTTP/HTTPS configurable con timeout opcional (lanza error en fallos de red)."),
    ("http_peticion", 3, "http_peticion(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto, timeout_ms?: entero) -> mapa<texto>", "Realiza una petición HTTP/HTTPS estructurada (`ok`, `estado`, `cuerpo`, `cabeceras`, `url_final`, `error`) sin abortar por fallos transitorios de red."),
    ("mqtt_conectar", 3, "mqtt_conectar(url: texto, cliente_id: texto, usuario: texto, clave: texto) -> entero", "Conecta a un broker MQTT 3.1.1 por TCP o TLS (`mqtt://`, `mqtts://`, `tls://` o `host:puerto`; requiere `pide red`)."),
    ("mqtt_conectar_opciones", 3, "mqtt_conectar_opciones(url: texto, cliente_id: texto, usuario: texto, clave: texto, opciones_json: texto) -> entero", "Conecta a un broker MQTT 3.1.1 con opciones JSON (`keepalive_seg`, `sesion_limpia`, `lwt_topico`, `lwt_mensaje`, `lwt_qos`, `lwt_retenido`; requiere `pide red`)."),
    ("mqtt_publicar", 3, "mqtt_publicar(id: entero, tema: texto, mensaje: texto) -> booleano", "Publica un mensaje MQTT con QoS 0 y sin retención (requiere `pide red`)."),
    ("mqtt_publicar_opciones", 3, "mqtt_publicar_opciones(id: entero, tema: texto, mensaje: texto, qos: entero, retenido: booleano) -> booleano", "Publica un mensaje MQTT especificando QoS (0 o 1) y bandera `retenido` (requiere `pide red`)."),
    ("mqtt_suscribir", 3, "mqtt_suscribir(id: entero, filtro_tema: texto, qos: entero) -> booleano", "Suscribe el cliente MQTT a un filtro de tema con QoS 0 o 1 y valida el SUBACK (requiere `pide red`)."),
    ("mqtt_desuscribir", 3, "mqtt_desuscribir(id: entero, filtro_tema: texto) -> booleano", "Cancela la suscripción a un filtro de tema MQTT y espera UNSUBACK (requiere `pide red`)."),
    ("mqtt_recibir", 3, "mqtt_recibir(id: entero, timeout_ms: entero) -> texto", "Recibe el siguiente mensaje MQTT como JSON (`{\"tema\",\"mensaje\",\"qos\",\"retenido\"}`) o `\"\"` al expirar `timeout_ms` (requiere `pide red`)."),
    ("mqtt_ping", 3, "mqtt_ping(id: entero) -> booleano", "Envía PINGREQ y espera PINGRESP para verificar la sesión MQTT activa (requiere `pide red`)."),
    ("mqtt_reconectar", 3, "mqtt_reconectar(id: entero) -> booleano", "Reabre la conexión MQTT reutilizando credenciales, opciones LWT/keepalive y re-suscribiendo tópicos activos; devuelve `falso` si el broker no está disponible temporalmente (requiere `pide red`)."),
    ("mqtt_cerrar", 3, "mqtt_cerrar(id: entero) -> booleano", "Envía DISCONNECT y cierra ordenadamente la sesión MQTT (requiere `pide red`)."),
    ("uuid_v4", 3, "uuid_v4() -> texto", "Genera un UUID v4 criptográficamente seguro (registrado en Caja Negra)."),
    ("sha256", 3, "sha256(datos: texto) -> texto", "Calcula el hash SHA-256 en hexadecimal."),
    ("json_ruta", 3, "json_ruta(json: texto, ruta: texto) -> texto", "Extrae un campo desde una cadena JSON con soporte Unicode completo (\\uXXXX y pares sustitutos)."),
    ("mapa_a_json", 3, "mapa_a_json(m: mapa<texto>) -> texto", "Serializa un mapa de textos a JSON."),
    ("longitud", 3, "longitud(valor) -> entero", "Devuelve la longitud de un texto, lista o mapa."),
    ("a_entero", 3, "a_entero(valor) -> entero", "Convierte un texto o número a entero."),
    ("cola_crear", 3, "cola_crear(nombre: texto, max_mensajes: entero, max_reintentos: entero)", "Crea una cola asíncrona acotada en RAM con reintentos exponenciales y Dead Letter Queue automática."),
    ("cola_enviar", 3, "cola_enviar(nombre: texto, carga: texto) -> booleano", "Encola un mensaje en O(1) con backpressure; devuelve falso si la cola está llena."),
    ("cola_consumir_con", 3, "cola_consumir_con(nombre: texto, manejador: fn(mapa<texto>) -> vacio, workers: entero)", "Inicia N consumidores WASM en segundo plano con reintentos automáticos y DLQ."),
    ("cola_dlq_leer", 3, "cola_dlq_leer(nombre: texto, limite: entero) -> texto", "Devuelve en JSON los mensajes fallidos retenidos en la Dead Letter Queue."),
    ("cola_estadisticas", 3, "cola_estadisticas(nombre: texto) -> mapa<texto>", "Devuelve métricas de la cola: pendientes, procesados, reintentos, dlq, rechazados y workers."),
    ("tarea_cada", 3, "tarea_cada(nombre: texto, intervalo_ms: entero, fn: fn() -> vacio) -> entero", "Programa una tarea periódica en instancia WASM aislada y devuelve su ID."),
    ("tarea_detener", 3, "tarea_detener(id: entero)", "Detiene una tarea periódica por su ID."),
    ("metricas_prometheus", 3, "metricas_prometheus(srv: entero) -> texto", "Exporta métricas unificadas en formato Prometheus (text/plain; version=0.0.4) con prefijo lux_*."),
    ("traza_otlp_enviar", 3, "traza_otlp_enviar(url: texto, servicio: texto, operacion: texto, duracion_ms: entero, attrs: mapa<texto>) -> booleano", "Envía un span en formato OTLP/HTTP JSON al endpoint indicado."),
    ("kv_poner", 3, "kv_poner(clave: texto, valor: texto, ttl_ms: entero)", "Guarda una clave en el Edge KV compartido con TTL opcional (0 = sin expiración) y evicción LRU acotada."),
    ("kv_obtener", 3, "kv_obtener(clave: texto) -> texto", "Lee una clave del Edge KV compartido en O(1); devuelve vacío si no existe o expiró."),
    ("kv_incrementar", 3, "kv_incrementar(clave: texto, delta: entero, ttl_ms: entero) -> entero", "Incremento o decremento atómico thread-safe entre workers WASM sin condiciones de carrera."),
    ("kv_cas", 3, "kv_cas(clave: texto, esperado: texto, nuevo: texto, ttl_ms: entero) -> booleano", "Compare-And-Swap atómico para locks distribuidos e idempotencia entre workers."),
    ("kv_borrar", 3, "kv_borrar(clave: texto) -> booleano", "Elimina una clave del Edge KV y libera su memoria."),
    ("kv_estadisticas", 3, "kv_estadisticas() -> mapa<texto>", "Devuelve métricas del Edge KV: entradas, bytes_usados, hits, misses, expiradas y evicciones."),
    ("http_cache_activar", 3, "http_cache_activar(srv: entero, max_entradas: entero, max_mb: entero)", "Activa la caché HTTP de borde Zero-WASM acotada por entradas y MiB (LRU) sobre un servidor HTTP/HTTPS."),
    ("http_responder_cache", 3, "http_responder_cache(srv: entero, id: texto, estado: entero, cabeceras: mapa<texto>, cuerpo: texto, ttl_ms: entero)", "Responde con X-Lux-Cache: MISS y almacena los bytes HTTP en RAM para servir futuros GET/HEAD en Zero-WASM (HIT)."),
    ("cache_invalidar", 3, "cache_invalidar(srv: entero, ruta: texto) -> entero", "Invalida una ruta exacta en la caché HTTP de borde."),
    ("cache_invalidar_prefijo", 3, "cache_invalidar_prefijo(srv: entero, prefijo: texto) -> entero", "Invalida en bloque todas las rutas cacheadas que empiecen por el prefijo indicado."),
    ("http_cache_estadisticas", 3, "http_cache_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas de la caché HTTP: activo, entradas, bytes_usados, hits, misses, evicciones e invalidaciones."),
    ("red_enrutar_con", 3, "red_enrutar_con(srv: entero, enrutador: fn(texto, texto) -> texto, max_conexiones: entero)", "Arranca un Proxy Inverso / Edge Router L4/L7 en bytecode WASM aislado con balanceo Round-Robin, SNI passthrough, circuit breaker pasivo y protección SSRF."),
    ("enrutador_balancear", 3, "enrutador_balancear(grupo: texto, backends_csv: texto) -> texto", "Selecciona el siguiente backend sano en Round-Robin O(1) dentro de red_enrutar_con(), omitiendo destinos con circuito abierto."),
    ("enrutador_sni", 3, "enrutador_sni() -> texto", "Extrae el hostname SNI de un paquete TLS ClientHello sin descifrar el tráfico dentro de red_enrutar_con()."),
    ("enrutador_sano", 3, "enrutador_sano(destino: texto) -> booleano", "Consulta en O(1) si un backend está sano o en enfriamiento del circuit breaker."),
    ("enrutador_detener", 3, "enrutador_detener()", "Detiene ordenadamente el Edge Router actual drenando los túneles activos."),
    ("red_enrutador_estadisticas", 3, "red_enrutador_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas del Edge Router: activo, funcion, enrutadas, bloqueadas, errores_backend, rechazadas_limite, activas, bytes_enviados, bytes_recibidos, ultimo_us y promedio_us."),
    ("http_servir_con", 3, "http_servir_con(srv: entero, manejador: fn(mapa<texto>) -> vacio, workers: entero)", "Arranca un pool multi-núcleo de N instancias WASM aisladas para atender peticiones HTTP/HTTPS en paralelo real, protegido por el firewall v2.6."),
    ("http_servir_detener", 3, "http_servir_detener(srv: entero)", "Detiene ordenadamente un pool activo de workers HTTP/HTTPS tras drenar las peticiones en vuelo."),
    ("http_workers_estadisticas", 3, "http_workers_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas en tiempo real del pool multi-núcleo: activo, workers, procesadas, en_vuelo, errores y cola_rechazadas."),
    ("red_filtrar_con", 3, "red_filtrar_con(srv: entero, filtro: fn(texto, texto) -> booleano)", "Vincula un filtro de firewall en bytecode WASM aislado (eBPF-Light) a un servidor HTTP/HTTPS/WS/TCP/TLS."),
    ("firewall_contar", 3, "firewall_contar(clave: texto, ventana_ms: entero) -> entero", "Cuenta eventos en una ventana deslizante O(1) dentro del firewall WASM (ideal para rate-limiting por IP o endpoint)."),
    ("firewall_banear", 3, "firewall_banear(ip: texto, duracion_ms: entero)", "Banea una IP en el Fast-Path Nivel 0 de Rust durante duracion_ms; futuros intentos se descartan antes de TcpStream::peek y sin invocar WASM."),
    ("red_filtro_estadisticas", 3, "red_filtro_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas en vivo del firewall: activo, funcion, permitidas, bloqueadas, errores, ultimo_us y promedio_us."),
    ("afirmar", 3, "afirmar(condicion: booleano[, mensaje: texto])", "Verifica una condición booleana; si es falsa lanza un error de prueba."),
    ("afirmar_igual", 3, "afirmar_igual(actual, esperado[, mensaje: texto])", "Verifica igualdad exacta entre dos valores del mismo tipo (entero, decimal, booleano o texto)."),
    ("a_texto", 3, "a_texto(valor) -> texto", "Convierte cualquier valor a su representación textual."),
];

pub fn palabra_en_posicion(texto: &str, linea: u32, caracter: u32) -> Option<String> {
    let linea_txt = texto.lines().nth(linea as usize)?;
    let chars: Vec<char> = linea_txt.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = (caracter as usize).min(chars.len().saturating_sub(1));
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

fn construir_completaciones(codigo: Option<&str>) -> String {
    let mut items = Vec::new();
    for (label, kind, detail, doc) in CATALOGO_HOVER {
        items.push(format!(
            "{{\"label\":{},\"kind\":{},\"detail\":{},\"documentation\":{}}}",
            json_escapar(label),
            kind,
            json_escapar(detail),
            json_escapar(doc)
        ));
    }

    // Agregar símbolos definidos por el usuario en el documento abierto
    if let Some(src) = codigo {
        let mut vistos = std::collections::HashSet::new();
        for linea in src.lines() {
            let t = linea.trim();
            if let Some(resto) = t.strip_prefix("funcion ") {
                let nombre: String = resto
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !nombre.is_empty() && vistos.insert(nombre.clone()) {
                    items.push(format!(
                        "{{\"label\":{},\"kind\":3,\"detail\":\"Función local\"}}",
                        json_escapar(&nombre)
                    ));
                }
            } else if let Some(resto) = t.strip_prefix("estructura ") {
                let nombre: String = resto
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !nombre.is_empty() && vistos.insert(nombre.clone()) {
                    items.push(format!(
                        "{{\"label\":{},\"kind\":22,\"detail\":\"Estructura local\"}}",
                        json_escapar(&nombre)
                    ));
                }
            } else if let Some(resto) = t.strip_prefix("fijo ") {
                let nombre: String = resto
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !nombre.is_empty() && vistos.insert(nombre.clone()) {
                    items.push(format!(
                        "{{\"label\":{},\"kind\":21,\"detail\":\"Constante inmutable\"}}",
                        json_escapar(&nombre)
                    ));
                }
            } else if let Some(resto) = t.strip_prefix("sea ") {
                let nombre: String = resto
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !nombre.is_empty() && vistos.insert(nombre.clone()) {
                    items.push(format!(
                        "{{\"label\":{},\"kind\":6,\"detail\":\"Variable local\"}}",
                        json_escapar(&nombre)
                    ));
                }
            }
        }
    }

    format!("[{}]", items.join(","))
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
        let sangria = linea_raw.chars().take_while(|c| c.is_whitespace()).count();
        let es_raiz = sangria == 0;
        let t = linea_raw.trim();
        let linea_len = linea_raw.chars().count() as u32;
        let linea = idx as u32;

        if let Some(resto) = t.strip_prefix("pide ") {
            let cap = resto.trim();
            if !cap.is_empty() {
                let col_inicio = (sangria + "pide ".chars().count()) as u32;
                let col_fin = col_inicio + cap.chars().count() as u32;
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
            let espacios = resto.chars().take_while(|c| c.is_whitespace()).count();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = (sangria + "funcion ".chars().count() + espacios) as u32;
                let col_fin = col_inicio + nombre.chars().count() as u32;
                let firma = t.trim_end_matches('{').trim().to_string();
                simbolos.push(SimboloLocal {
                    nombre,
                    kind: 12, // Function
                    detalle: "Función local".to_string(),
                    firma,
                    linea,
                    col_inicio,
                    col_fin,
                    linea_len,
                    es_raiz,
                });
            }
        } else if let Some(resto) = t.strip_prefix("estructura ") {
            let espacios = resto.chars().take_while(|c| c.is_whitespace()).count();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = (sangria + "estructura ".chars().count() + espacios) as u32;
                let col_fin = col_inicio + nombre.chars().count() as u32;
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
            let espacios = resto.chars().take_while(|c| c.is_whitespace()).count();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = (sangria + "fijo ".chars().count() + espacios) as u32;
                let col_fin = col_inicio + nombre.chars().count() as u32;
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
            let espacios = resto.chars().take_while(|c| c.is_whitespace()).count();
            let limpio = resto.trim_start();
            let nombre = extraer_identificador(limpio);
            if !nombre.is_empty() {
                let col_inicio = (sangria + "sea ".chars().count() + espacios) as u32;
                let col_fin = col_inicio + nombre.chars().count() as u32;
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

fn construir_hover(codigo: &str, linea: u32, caracter: u32) -> String {
    let Some(palabra) = palabra_en_posicion(codigo, linea, caracter) else {
        return "null".to_string();
    };
    for (label, _, detail, doc) in CATALOGO_HOVER {
        if *label == palabra {
            let md = format!("**`{}`** — {}\n\n{}", label, detail, doc);
            return format!(
                "{{\"contents\":{{\"kind\":\"markdown\",\"value\":{}}}}}",
                json_escapar(&md)
            );
        }
    }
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

fn construir_code_actions(uri: &str, codigo: &str, mensajes_cliente: &[String]) -> String {
    let mut mensajes: Vec<String> = mensajes_cliente.to_vec();
    for d in analizar_documento(codigo) {
        if !mensajes.contains(&d.mensaje) {
            mensajes.push(d.mensaje);
        }
    }

    let linea_ins = linea_insercion_pide(codigo);
    let mut acciones = Vec::new();
    let mut vistas = std::collections::HashSet::new();

    for msg in mensajes {
        let Some(directiva) = extraer_directiva_pide(&msg) else {
            continue;
        };
        if codigo.lines().any(|l| l.trim() == directiva) || !vistas.insert(directiva.clone()) {
            continue;
        }
        let titulo = format!("Agregar '{}'", directiva);
        let nuevo_texto = format!("{}\n", directiva);
        acciones.push(format!(
            "{{\"title\":{},\"kind\":\"quickfix\",\"isPreferred\":true,\"edit\":{{\"changes\":{{{}:[{{\"range\":{{\"start\":{{\"line\":{},\"character\":0}},\"end\":{{\"line\":{},\"character\":0}}}},\"newText\":{}}}]}}}}}}",
            json_escapar(&titulo),
            json_escapar(uri),
            linea_ins,
            linea_ins,
            json_escapar(&nuevo_texto)
        ));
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
    let ultima_col = lineas.last().map(|l| l.chars().count()).unwrap_or(0);
    format!(
        "[{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\"end\":{{\"line\":{},\"character\":{}}}}},\"newText\":{}}}]",
        ultima_linea,
        ultima_col,
        json_escapar(&formateado)
    )
}

/// Ejecuta el bucle LSP sobre cualquier lector/escritor (stdio real o buffers de prueba).
pub fn ejecutar_servidor_con_io<R: BufRead, W: Write>(
    lector: &mut R,
    escritor: &mut W,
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
                if let Some(id_val) = id {
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{{\"capabilities\":{{\"textDocumentSync\":1,\"documentFormattingProvider\":true,\"hoverProvider\":true,\"definitionProvider\":true,\"documentSymbolProvider\":true,\"codeActionProvider\":true,\"completionProvider\":{{\"triggerCharacters\":[\".\",\"_\",\"\\\"\"]}}}},\"serverInfo\":{{\"name\":\"lux-lsp\",\"version\":{}}}}}}}",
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
                        publicar_diagnosticos(escritor, uri, texto, false)?;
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
                    publicar_diagnosticos(escritor, u, t, false)?;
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
                        publicar_diagnosticos(escritor, u, actual, false)?;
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
                    publicar_diagnosticos(escritor, u, "", true)?;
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
                    let codigo = uri.and_then(|u| documentos.get(u)).map(|s| s.as_str());
                    let resp = format!(
                        "{{\"jsonrpc\":\"2.0\",\"id\":{},\"result\":{}}}",
                        id_val.a_json(),
                        construir_completaciones(codigo)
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
                        .map(|src| construir_hover(src, linea, caracter))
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
                                .map(|src| construir_code_actions(u, src, &diags_cliente))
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

pub fn ejecutar_servidor_stdio() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut lector = BufReader::new(stdin.lock());
    let mut escritor = stdout.lock();
    ejecutar_servidor_con_io(&mut lector, &mut escritor)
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
}
