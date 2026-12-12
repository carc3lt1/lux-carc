use std::io::IsTerminal;

/// Severidad de un diagnóstico emitido por el compilador o el entorno de ejecución.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severidad {
    Error,
    Advertencia,
}

/// Diagnóstico estructurado con ubicación Unicode, fragmento visual y sugerencias.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostico {
    pub severidad: Severidad,
    pub archivo: Option<String>,
    /// Número de línea (1-based).
    pub linea: Option<usize>,
    /// Número de columna en caracteres Unicode (1-based).
    pub columna: Option<usize>,
    /// Longitud del span subrayado en caracteres Unicode (mínimo 1).
    pub longitud: usize,
    pub mensaje: String,
    pub sugerencia: Option<String>,
    pub ayuda: Option<String>,
}

impl Diagnostico {
    /// Crea un diagnóstico de error sin ubicación inicial.
    pub fn error(mensaje: impl Into<String>) -> Self {
        Self {
            severidad: Severidad::Error,
            archivo: None,
            linea: None,
            columna: None,
            longitud: 1,
            mensaje: mensaje.into(),
            sugerencia: None,
            ayuda: None,
        }
    }

    /// Crea un diagnóstico de advertencia sin ubicación inicial.
    #[allow(dead_code)]
    pub fn advertencia(mensaje: impl Into<String>) -> Self {
        Self {
            severidad: Severidad::Advertencia,
            archivo: None,
            linea: None,
            columna: None,
            longitud: 1,
            mensaje: mensaje.into(),
            sugerencia: None,
            ayuda: None,
        }
    }

    /// Asigna la ruta del archivo origen al diagnóstico.
    pub fn con_archivo(mut self, archivo: impl Into<String>) -> Self {
        self.archivo = Some(archivo.into());
        self
    }

    /// Asigna la ubicación 1-based (línea, columna opcional, longitud mínima 1).
    pub fn con_ubicacion(mut self, linea: usize, columna: Option<usize>, longitud: usize) -> Self {
        self.linea = Some(linea.max(1));
        self.columna = columna.map(|c| c.max(1));
        self.longitud = longitud.max(1);
        self
    }

    /// Asigna un identificador cercano sugerido (`¿quisiste decir ...?`).
    pub fn con_sugerencia(mut self, sugerencia: impl Into<String>) -> Self {
        self.sugerencia = Some(sugerencia.into());
        self
    }

    /// Asigna una nota de ayuda adicional.
    #[allow(dead_code)]
    pub fn con_ayuda(mut self, ayuda: impl Into<String>) -> Self {
        self.ayuda = Some(ayuda.into());
        self
    }

    /// Renderiza el diagnóstico con recorte de código fuente y subrayado Unicode alineado.
    pub fn renderizar(&self, fuente: Option<&str>, con_color: bool) -> String {
        let mut out = String::new();
        let etiqueta = match self.severidad {
            Severidad::Error => "Error",
            Severidad::Advertencia => "Advertencia",
        };
        let color_sev = match self.severidad {
            Severidad::Error => "\x1b[1;31m",
            Severidad::Advertencia => "\x1b[1;33m",
        };
        let color_borde = "\x1b[36m";
        let color_ayuda = "\x1b[1;32m";
        let color_negrita = "\x1b[1m";
        let reset = "\x1b[0m";

        let ubicacion = match (&self.archivo, self.linea, self.columna) {
            (Some(arch), Some(l), Some(c)) => Some(format!("[{}:{}:{}]", arch, l, c)),
            (Some(arch), Some(l), None) => Some(format!("[{}:{}]", arch, l)),
            (None, Some(l), Some(c)) => Some(format!("[Línea {}:{}]", l, c)),
            (None, Some(l), None) => Some(format!("[Línea {}]", l)),
            (Some(arch), None, _) => Some(format!("[{}]", arch)),
            (None, None, _) => None,
        };

        if con_color {
            out.push_str(color_sev);
            out.push_str(etiqueta);
            out.push_str(reset);
            if let Some(ref ubi) = ubicacion {
                out.push(' ');
                out.push_str(color_negrita);
                out.push_str(ubi);
                out.push_str(reset);
            }
            out.push_str(": ");
            out.push_str(&self.mensaje);
        } else {
            out.push_str(etiqueta);
            if let Some(ref ubi) = ubicacion {
                out.push(' ');
                out.push_str(ubi);
            }
            out.push_str(": ");
            out.push_str(&self.mensaje);
        }

        if let (Some(src), Some(num_linea)) = (fuente, self.linea) {
            let lineas: Vec<&str> = src.split('\n').map(|l| l.trim_end_matches('\r')).collect();
            if num_linea >= 1 && num_linea <= lineas.len() {
                let linea_afectada = lineas[num_linea - 1];
                let ancho_num = num_linea.to_string().len();
                let margen_vacio = " ".repeat(ancho_num);

                let col_efectiva = self.columna.unwrap_or_else(|| {
                    linea_afectada
                        .chars()
                        .position(|c| !c.is_whitespace())
                        .map(|i| i + 1)
                        .unwrap_or(1)
                });
                let len_efectivo = self.longitud.max(1);
                let (linea_norm, pad_cols, caret_cols) =
                    normalizar_tabs_y_calcular_span(linea_afectada, col_efectiva, len_efectivo);

                let pipe = if con_color {
                    format!("{}{}|{}", margen_vacio, color_borde, reset)
                } else {
                    format!("{} |", margen_vacio)
                };
                out.push('\n');
                if con_color {
                    out.push_str(&format!("{} {}|{}", margen_vacio, color_borde, reset));
                } else {
                    out.push_str(&pipe);
                }

                // Línea anterior de contexto opcional si existe y contiene código/comentarios
                if num_linea > 1 {
                    let prev_raw = lineas[num_linea - 2];
                    if !prev_raw.trim().is_empty() {
                        let prev_norm = expandir_tabs(prev_raw);
                        if con_color {
                            out.push_str(&format!(
                                "\n{}{:>ancho$} |{} {}",
                                color_borde,
                                num_linea - 1,
                                reset,
                                prev_norm,
                                ancho = ancho_num
                            ));
                        } else {
                            out.push_str(&format!(
                                "\n{:>ancho$} | {}",
                                num_linea - 1,
                                prev_norm,
                                ancho = ancho_num
                            ));
                        }
                    }
                }

                if con_color {
                    out.push_str(&format!(
                        "\n{}{:>ancho$} |{} {}",
                        color_borde,
                        num_linea,
                        reset,
                        linea_norm,
                        ancho = ancho_num
                    ));
                    out.push_str(&format!(
                        "\n{} {}|{} {}{}{}{}",
                        margen_vacio,
                        color_borde,
                        reset,
                        " ".repeat(pad_cols),
                        color_sev,
                        "^".repeat(caret_cols),
                        reset
                    ));
                } else {
                    out.push_str(&format!(
                        "\n{:>ancho$} | {}",
                        num_linea,
                        linea_norm,
                        ancho = ancho_num
                    ));
                    out.push_str(&format!(
                        "\n{} | {}{}",
                        margen_vacio,
                        " ".repeat(pad_cols),
                        "^".repeat(caret_cols)
                    ));
                }
            }
        }

        if let Some(ref sug) = self.sugerencia {
            if con_color {
                out.push_str(&format!(
                    "\n{}ayuda:{} ¿quisiste decir '{}'?",
                    color_ayuda, reset, sug
                ));
            } else {
                out.push_str(&format!("\nayuda: ¿quisiste decir '{}'?", sug));
            }
        }
        if let Some(ref nota) = self.ayuda {
            if con_color {
                out.push_str(&format!("\n{}ayuda:{} {}", color_ayuda, reset, nota));
            } else {
                out.push_str(&format!("\nayuda: {}", nota));
            }
        }

        out
    }
}

const ANCHO_TAB: usize = 4;

fn expandir_tabs(linea: &str) -> String {
    let mut out = String::with_capacity(linea.len());
    for c in linea.chars() {
        if c == '\t' {
            out.push_str("    ");
        } else {
            out.push(c);
        }
    }
    out
}

/// Normaliza `\t` a 4 espacios y calcula el desplazamiento visual (`pad_cols`) y
/// longitud (`caret_cols`) por conteo estricto de `.chars()` Unicode.
fn normalizar_tabs_y_calcular_span(
    linea_raw: &str,
    col_1based: usize,
    longitud: usize,
) -> (String, usize, usize) {
    let col_0 = col_1based.saturating_sub(1);
    let len_chars = longitud.max(1);
    let mut renderizada = String::with_capacity(linea_raw.len());
    let mut pad_cols = 0usize;
    let mut caret_cols = 0usize;
    let mut total_chars = 0usize;

    for (idx, ch) in linea_raw.chars().enumerate() {
        total_chars += 1;
        let ancho = if ch == '\t' { ANCHO_TAB } else { 1 };
        if ch == '\t' {
            renderizada.push_str("    ");
        } else {
            renderizada.push(ch);
        }
        if idx < col_0 {
            pad_cols += ancho;
        } else if idx < col_0 + len_chars {
            caret_cols += ancho;
        }
    }

    if col_0 >= total_chars {
        caret_cols = len_chars;
    }

    (renderizada, pad_cols, caret_cols.max(1))
}

/// Detecta si se deben emitir escapes ANSI en stderr según terminal, `NO_COLOR` y `TERM=dumb`.
pub fn usar_color_stderr() -> bool {
    if std::env::var_os("NO_COLOR").is_some() {
        return false;
    }
    if matches!(std::env::var("TERM").ok().as_deref(), Some("dumb")) {
        return false;
    }
    std::io::stderr().is_terminal()
}

/// Calcula la distancia de edición de Levenshtein sobre caracteres Unicode (`Vec<char>`).
pub fn distancia_levenshtein(a: &str, b: &str) -> usize {
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    let m = ca.len();
    let n = cb.len();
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
            let costo = usize::from(ca[i - 1] != cb[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + costo);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[n]
}

/// Sugiere el candidato más cercano usando Levenshtein con umbral conservador y desempate determinista.
pub fn sugerir_cercano<'a>(
    buscado: &str,
    candidatos: impl IntoIterator<Item = &'a str>,
) -> Option<&'a str> {
    let len_buscado = buscado.chars().count();
    if len_buscado == 0 {
        return None;
    }
    let umbral_buscado = if len_buscado <= 3 {
        1
    } else if len_buscado <= 8 {
        2
    } else {
        3
    };

    let mut mejor: Option<(usize, &'a str)> = None;
    for cand in candidatos {
        if cand.is_empty() || cand == buscado {
            continue;
        }
        let len_cand = cand.chars().count();
        let limite_cand = (len_cand / 2) + 1;
        let dist = distancia_levenshtein(buscado, cand);
        if dist <= umbral_buscado && dist < limite_cand {
            match mejor {
                None => mejor = Some((dist, cand)),
                Some((m_dist, m_cand)) => {
                    if dist < m_dist || (dist == m_dist && cand < m_cand) {
                        mejor = Some((dist, cand));
                    }
                }
            }
        }
    }

    mejor.map(|(_, c)| c)
}

/// Traduce traps comunes de `wasmi` a explicaciones claras en español con sugerencias accionables.
pub fn formatear_trap_wasm(err: &str) -> String {
    let lower = err.to_ascii_lowercase();

    if lower.contains("fuel") || lower.contains("combustible") {
        return "Límite de ejecución excedido: se agotó el combustible WASM.\nayuda: aumenta el límite con '--max-pasos <N>' o revisa si existe un bucle infinito.".to_string();
    }
    if lower.contains("out of bounds memory")
        || lower.contains("memory out of bounds")
        || lower.contains("growth operation limited")
        || lower.contains("out of system memory")
        || lower.contains("memoria")
    {
        return "Límite de memoria WASM alcanzado o acceso fuera de los límites de memoria.\nayuda: aumenta el límite con '--max-memoria <MB>' o revisa tamaños de listas, textos o índices.".to_string();
    }
    if lower.contains("divide by zero") || lower.contains("division by zero") {
        return "Error aritmético en tiempo de ejecución: división o módulo por cero.\nayuda: verifica que el divisor sea distinto de cero antes de dividir o calcular '%'.".to_string();
    }
    if lower.contains("integer overflow") || lower.contains("invalid conversion to integer") {
        return "Error aritmético en tiempo de ejecución: desbordamiento de entero o conversión numérica inválida.\nayuda: revisa los rangos de las operaciones enteras o conversiones con 'a_entero(...)'.".to_string();
    }
    if lower.contains("call stack exhausted") || lower.contains("stack overflow") {
        return "Desbordamiento de la pila de llamadas (stack overflow).\nayuda: revisa si existe una recursión infinita o demasiado profunda sin caso base.".to_string();
    }
    if lower.contains("unreachable") {
        return "La ejecución alcanzó una instrucción inalcanzable ('unreachable') en WebAssembly.\nayuda: revisa ramas no contempladas, índices o errores lanzados fuera de un bloque 'intentar/capturar'.".to_string();
    }

    format!("Error en tiempo de ejecución WASM: {}", err)
}

/// Indica si un mensaje ya fue renderizado como diagnóstico visual completo.
pub fn es_diagnostico_renderizado(texto: &str) -> bool {
    let limpio = texto.trim_start_matches('\x1b');
    (texto.starts_with("Error [")
        || texto.starts_with("Advertencia [")
        || texto.starts_with("\x1b[1;31mError")
        || texto.starts_with("\x1b[1;33mAdvertencia")
        || limpio != texto)
        && (texto.contains("\n |") || texto.contains("\n  |") || texto.contains(" | "))
}

fn tiene_prefijo_diagnostico(texto: &str) -> bool {
    let limpio = texto.trim_start_matches('\x1b');
    texto.starts_with("Error [")
        || texto.starts_with("Advertencia [")
        || texto.starts_with("Error:")
        || texto.starts_with("Advertencia:")
        || texto.starts_with("\x1b[1;31mError")
        || texto.starts_with("\x1b[1;33mAdvertencia")
        || limpio != texto
}

fn colorizar_prefijo_diagnostico(err: &str) -> String {
    const PREFIJOS: [(&str, &str); 4] = [
        ("Error ", "\x1b[1;31mError\x1b[0m "),
        ("Error:", "\x1b[1;31mError:\x1b[0m"),
        ("Advertencia ", "\x1b[1;33mAdvertencia\x1b[0m "),
        ("Advertencia:", "\x1b[1;33mAdvertencia:\x1b[0m"),
    ];
    for (prefijo, reemplazo) in PREFIJOS {
        if let Some(resto) = err.strip_prefix(prefijo) {
            return format!("{}{}", reemplazo, resto);
        }
    }
    err.to_string()
}

/// Formatea un error para stderr evitando duplicar `Error:` cuando ya tiene encabezado.
pub fn formatear_error_stderr(err: &str, con_color: bool) -> String {
    if tiene_prefijo_diagnostico(err) {
        if con_color {
            colorizar_prefijo_diagnostico(err)
        } else {
            err.to_string()
        }
    } else if con_color {
        format!("\x1b[1;31mError:\x1b[0m {}", err)
    } else {
        format!("Error: {}", err)
    }
}

/// Imprime un error hacia stderr aplicando color ANSI solo si la terminal lo soporta.
pub fn imprimir_error_stderr(err: &str) {
    eprintln!("{}", formatear_error_stderr(err, usar_color_stderr()));
}

/// Construye un `Diagnostico` estructurado a partir de un error textual del parser, cargador o verificador.
pub fn desde_error_compilacion(
    err: &str,
    archivo: Option<&str>,
    fuente: Option<&str>,
) -> Diagnostico {
    let (linea_opt, col_opt, len_opt, msg_sin_pos) = extraer_ubicacion_y_mensaje(err);
    let (msg_limpio, sugerencia) = extraer_sugerencia_inline(&msg_sin_pos);

    let (columna, longitud) = match (col_opt, linea_opt, fuente) {
        (Some(c), _, _) => (Some(c), len_opt.unwrap_or(1).max(1)),
        (None, Some(l), Some(src)) => match ubicar_token_en_linea(src, l, &msg_limpio) {
            Some((c, len)) => (Some(c), len),
            None => (None, 1),
        },
        _ => (None, 1),
    };

    let mut diag = Diagnostico::error(msg_limpio);
    if let Some(arch) = archivo {
        diag = diag.con_archivo(arch);
    }
    if let Some(l) = linea_opt {
        diag = diag.con_ubicacion(l, columna, longitud);
    } else {
        diag.columna = columna;
        diag.longitud = longitud.max(1);
    }
    if let Some(sug) = sugerencia {
        diag = diag.con_sugerencia(sug);
    }
    diag
}

/// Formatea un error de compilación con contexto visual (sin ANSI por defecto para uso interno/CLI).
pub fn formatear_error_cli(
    err: &str,
    archivo: Option<&str>,
    fuente: Option<&str>,
    con_color: bool,
) -> String {
    if es_diagnostico_renderizado(err) {
        return err.to_string();
    }
    let diag = desde_error_compilacion(err, archivo, fuente);
    diag.renderizar(fuente, con_color)
}

fn extraer_ubicacion_y_mensaje(err: &str) -> (Option<usize>, Option<usize>, Option<usize>, String) {
    let trimmed = err.trim();

    // 1. Formato "[archivo:L:C]: msg" o "[Línea L:C]: msg"
    if let Some(sin_pref) = trimmed
        .strip_prefix("Error [")
        .or_else(|| trimmed.strip_prefix("Advertencia ["))
    {
        if let Some(cierre) = sin_pref.find("]:") {
            let dentro = &sin_pref[..cierre];
            let resto = sin_pref[cierre + 2..].trim().to_string();
            let partes: Vec<&str> = dentro.rsplitn(3, ':').collect();
            if partes.len() >= 2 {
                if let (Ok(c), Ok(l)) = (partes[0].parse::<usize>(), partes[1].parse::<usize>()) {
                    return (Some(l), Some(c), None, resto);
                }
                if let Ok(l) = partes[0].parse::<usize>() {
                    return (Some(l), None, None, resto);
                }
            }
        }
    }

    // 2. Formato parser/pest: "... --> L:C[:LEN]: mensaje" o "... --> L:C\n..."
    if let Some(pos) = trimmed.find("-->") {
        let antes = trimmed[..pos].trim();
        let despues = trimmed[pos + 3..].trim_start();
        let token_ubic = despues.split_whitespace().next().unwrap_or("");
        let token_limpio = token_ubic.trim_end_matches(':');
        let nums: Vec<&str> = token_limpio.split(':').collect();
        if nums.len() >= 2 {
            if let (Ok(l), Ok(c)) = (nums[0].parse::<usize>(), nums[1].parse::<usize>()) {
                let len_span = nums.get(2).and_then(|s| s.parse::<usize>().ok());
                let cola = despues[token_ubic.len()..]
                    .trim_start_matches(|c: char| {
                        c == ':' || c == '|' || c == '-' || c.is_whitespace()
                    })
                    .trim();
                let mensaje = if !cola.is_empty() && !cola.contains("\n  |") {
                    if antes.is_empty() {
                        cola.to_string()
                    } else {
                        format!("{}: {}", antes.trim_end_matches(':'), cola)
                    }
                } else {
                    let primera_linea_cola = cola
                        .lines()
                        .find(|line| line.trim_start().starts_with('='))
                        .map(|line| line.trim_start().trim_start_matches('=').trim())
                        .unwrap_or("");
                    if !primera_linea_cola.is_empty() {
                        format!("{}: {}", antes.trim_end_matches(':'), primera_linea_cola)
                    } else {
                        antes.trim_end_matches(':').to_string()
                    }
                };
                return (Some(l), Some(c), len_span, mensaje);
            }
        }
    }

    // 3. Formato verificador/cargador: "Línea N: mensaje" o "... línea N: mensaje"
    let lower = trimmed.to_lowercase();
    for patron in ["línea ", "linea "] {
        if let Some(pos) = lower.find(patron) {
            let inicio_nums = pos + patron.len();
            let resto_lower = &lower[inicio_nums..];
            let digitos: String = resto_lower
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(l) = digitos.parse::<usize>() {
                // Buscar dónde termina el número en `trimmed` usando longitud de caracteres
                let prefix_chars = lower[..inicio_nums].chars().count() + digitos.chars().count();
                let byte_fin = trimmed
                    .char_indices()
                    .nth(prefix_chars)
                    .map(|(i, _)| i)
                    .unwrap_or(trimmed.len());
                let cola = trimmed[byte_fin..].trim_start_matches(':').trim();
                let mensaje = if cola.is_empty() {
                    trimmed.to_string()
                } else {
                    cola.to_string()
                };
                return (Some(l), None, None, mensaje);
            }
        }
    }

    (None, None, None, trimmed.to_string())
}

fn extraer_sugerencia_inline(mensaje: &str) -> (String, Option<String>) {
    let marca = "(¿quisiste decir '";
    if let Some(pos) = mensaje.rfind(marca) {
        let resto = &mensaje[pos + marca.len()..];
        if let Some(fin) = resto.find("'?)") {
            let sug = resto[..fin].to_string();
            let limpio = format!("{}{}", mensaje[..pos].trim_end(), &resto[fin + 3..]);
            return (limpio.trim().to_string(), Some(sug));
        }
    }
    (mensaje.to_string(), None)
}

/// Busca el identificador o token citado del mensaje en la línea `linea_1based` para obtener `(col_1based, len_chars)`.
pub fn ubicar_token_en_linea(
    fuente: &str,
    linea_1based: usize,
    mensaje: &str,
) -> Option<(usize, usize)> {
    if linea_1based == 0 {
        return None;
    }
    let linea_raw = fuente
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .nth(linea_1based - 1)?;

    // Extraer tokens entre comillas simples `'...'` presentes en el mensaje
    let mut tokens = Vec::new();
    let mut rest = mensaje;
    while let Some(i) = rest.find('\'') {
        let despues = &rest[i + 1..];
        if let Some(j) = despues.find('\'') {
            let tok = despues[..j].trim_end_matches("()");
            if !tok.is_empty() {
                tokens.push(tok);
            }
            rest = &despues[j + 1..];
        } else {
            break;
        }
    }

    let es_primitivo_o_kw = |t: &str| {
        matches!(
            t,
            "entero"
                | "decimal"
                | "booleano"
                | "texto"
                | "bytes"
                | "vacio"
                | "fijo"
                | "sea"
                | "pide"
                | "mientras"
                | "coincidir"
                | "intentar/capturar"
        ) || t.starts_with("pide ")
    };

    // Prioridad 1: tokens específicos (ej. campo/variable/función) que no son nombres de tipos primitivos
    // Recorremos en orden inverso para preferir el campo en "la estructura 'X' no tiene el campo 'Y'"
    // salvo en "el campo 'X' de 'Y' espera..." donde el primero es 'X'.
    let orden: Vec<&str> = if mensaje.contains("el campo '") && mensaje.contains("' de '") {
        tokens.clone()
    } else {
        tokens.iter().copied().rev().collect()
    };

    for tok in orden.iter().copied().filter(|t| !es_primitivo_o_kw(t)) {
        if let Some(pos) = buscar_identificador_en_linea(linea_raw, tok) {
            return Some(pos);
        }
    }
    for tok in orden {
        if let Some(pos) = buscar_identificador_en_linea(linea_raw, tok) {
            return Some(pos);
        }
    }

    // Respaldo: primer token no blanco de la línea
    let inicio_chars = linea_raw.chars().take_while(|c| c.is_whitespace()).count();
    let len_tok = linea_raw
        .chars()
        .skip(inicio_chars)
        .take_while(|c| !c.is_whitespace())
        .count();
    if len_tok > 0 {
        Some((inicio_chars + 1, len_tok))
    } else {
        None
    }
}

fn es_char_id(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn buscar_identificador_en_linea(linea: &str, token: &str) -> Option<(usize, usize)> {
    if token.is_empty() {
        return None;
    }
    let len_chars = token.chars().count();
    let token_es_id = token.chars().all(es_char_id);

    // Pasada 1: coincidencia respetando límites de identificador (fuera de comillas si es posible)
    let mut inicio_byte = 0usize;
    while let Some(rel) = linea[inicio_byte..].find(token) {
        let abs = inicio_byte + rel;
        let fin = abs + token.len();
        let borde_izq_ok = !token_es_id
            || linea[..abs]
                .chars()
                .next_back()
                .map(|c| !es_char_id(c))
                .unwrap_or(true);
        let borde_der_ok = !token_es_id
            || linea[fin..]
                .chars()
                .next()
                .map(|c| !es_char_id(c))
                .unwrap_or(true);
        if borde_izq_ok && borde_der_ok {
            let col_1based = linea[..abs].chars().count() + 1;
            return Some((col_1based, len_chars));
        }
        let paso = linea[abs..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(1);
        inicio_byte = abs + paso;
    }

    // Pasada 2: cualquier aparición literal
    if let Some(abs) = linea.find(token) {
        let col_1based = linea[..abs].chars().count() + 1;
        return Some((col_1based, len_chars));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_levenshtein_ascii_y_unicode() {
        assert_eq!(distancia_levenshtein("funcion", "funcion"), 0);
        assert_eq!(distancia_levenshtein("función", "funcion"), 1);
        assert_eq!(distancia_levenshtein("tamaño", "tamano"), 1);
        assert_eq!(distancia_levenshtein("mqtt_conectra", "mqtt_conectar"), 2);
        assert_eq!(distancia_levenshtein("muetsra", "muestra"), 2);
        assert_eq!(distancia_levenshtein("", "abc"), 3);
    }

    #[test]
    fn test_sugerir_cercano_casos_y_determinismo() {
        let candidatas = [
            "mqtt_conectar",
            "mqtt_cerrar",
            "muestra",
            "leer",
            "leer_todo",
            "casa",
            "caso",
        ];

        assert_eq!(
            sugerir_cercano("mqtt_conectra", candidatas),
            Some("mqtt_conectar")
        );
        assert_eq!(sugerir_cercano("muetsra", candidatas), Some("muestra"));
        assert_eq!(
            sugerir_cercano("identificador_totalmente_distinto", candidatas),
            None
        );
        // Empate: distancia 1 a "casa" y "caso" -> orden alfabético elige "casa"
        assert_eq!(sugerir_cercano("casu", ["caso", "casa"]), Some("casa"));
        // Umbral conservador evita falsos positivos cortos
        assert_eq!(sugerir_cercano("x", ["y", "z"]), None);
        assert_eq!(sugerir_cercano("abc", ["xyz"]), None);
    }

    #[test]
    fn test_renderizar_alineacion_unicode_y_tabs_sin_y_con_ansi() {
        let fuente = "pide consola\n\tsea año = número + 1\n";
        let col_numero = "\tsea año = ".chars().count() + 1;
        let diag = Diagnostico::error("variable 'número' no declarada")
            .con_archivo("prueba.lux")
            .con_ubicacion(2, Some(col_numero), "número".chars().count())
            .con_sugerencia("numero");

        let sin_ansi = diag.renderizar(Some(fuente), false);
        assert!(
            !sin_ansi.contains('\x1b'),
            "no debe tener ANSI: {}",
            sin_ansi
        );
        assert!(sin_ansi.contains("Error [prueba.lux:2:12]: variable 'número' no declarada"));
        assert!(sin_ansi.contains("2 |     sea año = número + 1"));
        assert!(sin_ansi.contains("  |               ^^^^^^"));
        assert!(sin_ansi.contains("ayuda: ¿quisiste decir 'numero'?"));

        // Verificar que la columna visual de '^^^^^^' coincide exactamente con 'número'
        let lineas: Vec<&str> = sin_ansi.lines().collect();
        let linea_src = lineas.iter().find(|l| l.starts_with("2 |")).unwrap();
        let linea_caret = lineas.iter().find(|l| l.starts_with("  |   ")).unwrap();
        let pos_src_chars = linea_src
            .find("número")
            .map(|b| linea_src[..b].chars().count())
            .unwrap();
        let pos_caret_chars = linea_caret
            .find("^^^^^^")
            .map(|b| linea_caret[..b].chars().count())
            .unwrap();
        assert_eq!(pos_src_chars, pos_caret_chars);

        let con_ansi = diag.renderizar(Some(fuente), true);
        assert!(con_ansi.contains("\x1b[1;31mError\x1b[0m"));
        assert!(con_ansi.contains("^^^^^^"));
    }

    #[test]
    fn test_formatear_trap_wasm_casos_principales() {
        let fuel = formatear_trap_wasm("all fuel consumed by WebAssembly");
        assert!(fuel.contains("combustible") && fuel.contains("--max-pasos"));

        let div0 = formatear_trap_wasm("integer divide by zero");
        assert!(div0.contains("cero"));

        let mem = formatear_trap_wasm("out of bounds memory access");
        assert!(mem.contains("memoria") && mem.contains("--max-memoria"));

        let stack = formatear_trap_wasm("call stack exhausted");
        assert!(stack.contains("pila") || stack.contains("recursión"));

        let ovf = formatear_trap_wasm("integer overflow");
        assert!(ovf.contains("desbordamiento"));

        let unreach = formatear_trap_wasm("wasm `unreachable` instruction executed");
        assert!(unreach.contains("unreachable"));
    }

    #[test]
    fn test_formatear_error_stderr_sin_duplicar_prefijo_con_y_sin_color() {
        // Sin recorte de fuente pero con encabezado ya presente
        let err_ubic = "Error [-e]: No se pudo leer '-e'";
        assert_eq!(formatear_error_stderr(err_ubic, false), err_ubic);
        assert_eq!(
            formatear_error_stderr(err_ubic, true),
            "\x1b[1;31mError\x1b[0m [-e]: No se pudo leer '-e'"
        );

        let err_simple = "Error: fallo en archivo";
        assert_eq!(formatear_error_stderr(err_simple, false), err_simple);
        assert_eq!(
            formatear_error_stderr(err_simple, true),
            "\x1b[1;31mError:\x1b[0m fallo en archivo"
        );

        let adv = "Advertencia [main.lux:1:1]: variable sin usar";
        assert_eq!(formatear_error_stderr(adv, false), adv);
        assert_eq!(
            formatear_error_stderr(adv, true),
            "\x1b[1;33mAdvertencia\x1b[0m [main.lux:1:1]: variable sin usar"
        );

        // Ya renderizado con ANSI
        let ya_ansi = "\x1b[1;31mError\x1b[0m [-e]: No se pudo leer '-e'";
        assert_eq!(formatear_error_stderr(ya_ansi, false), ya_ansi);
        assert_eq!(formatear_error_stderr(ya_ansi, true), ya_ansi);

        // Error plano sin prefijo debe recibir Error:
        assert_eq!(
            formatear_error_stderr("archivo inexistente", false),
            "Error: archivo inexistente"
        );
        assert_eq!(
            formatear_error_stderr("archivo inexistente", true),
            "\x1b[1;31mError:\x1b[0m archivo inexistente"
        );
    }
}
