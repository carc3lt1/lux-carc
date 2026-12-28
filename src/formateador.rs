use crate::ast::{Expr, OpBinario, OpUnario, SegmentoTexto};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
enum ContextoCadenaFmt {
    Cadena,
    Interpolacion { llaves_extra: usize },
}

#[derive(Debug, Default, Clone)]
struct EstadoLexicoFmt {
    en_comentario_bloque: bool,
    pila_cadenas: Vec<ContextoCadenaFmt>,
}

impl EstadoLexicoFmt {
    fn en_texto_literal(&self) -> bool {
        matches!(self.pila_cadenas.last(), Some(ContextoCadenaFmt::Cadena))
    }

    fn en_texto_o_interp(&self) -> bool {
        !self.pila_cadenas.is_empty()
    }
}

/// Formatea código fuente `.lux` preservando comentarios `//`, cadenas multilínea e interpolaciones `${...}`.
pub fn formatear_codigo(codigo: &str, sangria: usize) -> String {
    let unidad = " ".repeat(sangria.clamp(1, 8));
    let mut salida: Vec<String> = Vec::new();
    let mut nivel: usize = 0;
    let mut anterior_vacia = false;
    let mut estado = EstadoLexicoFmt::default();

    for linea_raw in codigo.lines() {
        // Si venimos dentro de un literal de texto multilínea (fuera de `${...}`),
        // preservamos la línea tal cual hasta cerrar el literal.
        if estado.en_texto_literal() {
            let mut res = String::new();
            let (_, cierres_bloque, abiertas_bloque) =
                procesar_linea_con_estado(linea_raw, &mut estado, &mut res, false);
            salida.push(res);
            nivel = nivel
                .saturating_add(abiertas_bloque)
                .saturating_sub(cierres_bloque);
            anterior_vacia = false;
            continue;
        }

        let linea = linea_raw.trim();

        if linea.is_empty() {
            if !salida.is_empty() && !anterior_vacia {
                salida.push(String::new());
                anterior_vacia = true;
            }
            continue;
        }
        anterior_vacia = false;

        let cierres_iniciales = if estado.en_comentario_bloque || estado.en_texto_o_interp() {
            0
        } else {
            contar_cierres_iniciales(linea)
        };
        let mut normalizada = String::with_capacity(linea.len() + 2);
        let (_, cierres_bloque, abiertas_bloque) =
            procesar_linea_con_estado(linea, &mut estado, &mut normalizada, true);
        let normalizada = normalizada.trim_end().to_string();

        let nivel_linea = nivel.saturating_sub(cierres_iniciales);
        salida.push(format!("{}{}", unidad.repeat(nivel_linea), normalizada));

        nivel = nivel
            .saturating_add(abiertas_bloque)
            .saturating_sub(cierres_bloque);
    }

    while salida.last().map(|l| l.is_empty()).unwrap_or(false) {
        salida.pop();
    }

    if salida.is_empty() {
        String::new()
    } else {
        let mut res = salida.join("\n");
        res.push('\n');
        res
    }
}

fn contar_cierres_iniciales(linea: &str) -> usize {
    let mut n = 0;
    for ch in linea.chars() {
        if ch == '}' {
            n += 1;
        } else if ch.is_whitespace() {
            continue;
        } else {
            break;
        }
    }
    n
}

fn procesar_linea_con_estado(
    linea: &str,
    estado: &mut EstadoLexicoFmt,
    out: &mut String,
    normalizar_llaves: bool,
) -> (bool, usize, usize) {
    let chars: Vec<char> = linea.chars().collect();
    let mut i = 0usize;
    let mut abiertas_bloque = 0usize;
    let mut cierres_bloque = 0usize;
    let mut escapado = false;

    while i < chars.len() {
        if estado.en_comentario_bloque {
            let c = chars[i];
            out.push(c);
            if c == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                out.push('/');
                estado.en_comentario_bloque = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if estado.en_texto_literal() {
            let c = chars[i];
            out.push(c);
            if escapado {
                escapado = false;
                i += 1;
                continue;
            }
            if c == '\\' {
                escapado = true;
                i += 1;
                continue;
            }
            if c == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
                out.push('{');
                estado
                    .pila_cadenas
                    .push(ContextoCadenaFmt::Interpolacion { llaves_extra: 0 });
                i += 2;
                continue;
            }
            if c == '"' {
                estado.pila_cadenas.pop();
            }
            i += 1;
            continue;
        }

        let c = chars[i];
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            for rest in &chars[i..] {
                out.push(*rest);
            }
            break;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            out.push('/');
            out.push('*');
            estado.en_comentario_bloque = true;
            i += 2;
            continue;
        }
        if c == '"' {
            out.push('"');
            estado.pila_cadenas.push(ContextoCadenaFmt::Cadena);
            i += 1;
            continue;
        }

        if let Some(ContextoCadenaFmt::Interpolacion { llaves_extra }) =
            estado.pila_cadenas.last_mut()
        {
            match c {
                '{' => {
                    *llaves_extra += 1;
                    out.push('{');
                }
                '}' => {
                    if *llaves_extra > 0 {
                        *llaves_extra -= 1;
                    } else {
                        estado.pila_cadenas.pop();
                    }
                    out.push('}');
                }
                _ => out.push(c),
            }
            i += 1;
            continue;
        }

        // Código de bloque normal (fuera de cadenas, interpolaciones y comentarios)
        if c == '{' {
            if normalizar_llaves {
                if let Some(p) = out.chars().last() {
                    if !p.is_whitespace()
                        && p != '('
                        && p != '['
                        && p != '{'
                        && p != '='
                        && p != ':'
                    {
                        out.push(' ');
                    }
                }
            }
            abiertas_bloque += 1;
        } else if c == '}' {
            cierres_bloque += 1;
        }
        out.push(c);
        i += 1;
    }

    (estado.en_texto_literal(), cierres_bloque, abiertas_bloque)
}

fn escribir_literal_escapado(s: &str, out: &mut String) {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' if chars.get(i + 1) == Some(&'{') => {
                out.push_str("\\${");
                i += 2;
                continue;
            }
            c => out.push(c),
        }
        i += 1;
    }
}

/// Renderiza una expresión `Expr::TextoInterpolado` (segmentos) preservando `"texto ${expr}"`
/// y re-escapando `\${` en segmentos literales para garantizar round-trip idempotente.
#[allow(dead_code)]
pub fn formatear_texto_interpolado(segmentos: &[SegmentoTexto]) -> String {
    let mut out = String::from("\"");
    for seg in segmentos {
        match seg {
            SegmentoTexto::Literal(lit) => escribir_literal_escapado(lit, &mut out),
            SegmentoTexto::Expresion(expr) => {
                out.push_str("${");
                out.push_str(&formatear_expr(expr));
                out.push('}');
            }
        }
    }
    out.push('"');
    out
}

fn precedencia_op(op: OpBinario) -> u8 {
    match op {
        OpBinario::O => 1,
        OpBinario::Y => 2,
        OpBinario::BitO => 3,
        OpBinario::BitXor => 4,
        OpBinario::BitY => 5,
        OpBinario::Igual | OpBinario::Diferente => 6,
        OpBinario::Menor | OpBinario::MenorIgual | OpBinario::Mayor | OpBinario::MayorIgual => 7,
        OpBinario::DespIzq | OpBinario::DespDer => 8,
        OpBinario::Suma | OpBinario::Resta => 9,
        OpBinario::Mult | OpBinario::Div | OpBinario::Mod => 10,
    }
}

fn op_como_str(op: OpBinario) -> &'static str {
    match op {
        OpBinario::Suma => "+",
        OpBinario::Resta => "-",
        OpBinario::Mult => "*",
        OpBinario::Div => "/",
        OpBinario::Mod => "%",
        OpBinario::Igual => "==",
        OpBinario::Diferente => "!=",
        OpBinario::Menor => "<",
        OpBinario::MenorIgual => "<=",
        OpBinario::Mayor => ">",
        OpBinario::MayorIgual => ">=",
        OpBinario::Y => "y",
        OpBinario::O => "o",
        OpBinario::BitY => "&",
        OpBinario::BitO => "|",
        OpBinario::BitXor => "^",
        OpBinario::DespIzq => "<<",
        OpBinario::DespDer => ">>",
    }
}

fn formatear_subexpr_binaria(expr: &Expr, prec_padre: u8, es_derecha: bool) -> String {
    let s = formatear_expr(expr);
    if let Expr::Binaria { op, .. } = expr {
        let p = precedencia_op(*op);
        if p < prec_padre || (es_derecha && p == prec_padre) {
            return format!("({})", s);
        }
    }
    s
}

/// Renderiza una expresión AST de Lux a código fuente canónico (incluyendo `Expr::TextoInterpolado`).
#[allow(dead_code)]
pub fn formatear_expr(expr: &Expr) -> String {
    match expr {
        Expr::Entero(n, _) => n.to_string(),
        Expr::Decimal(n, _) => {
            if n.is_finite() && n.fract() == 0.0 {
                format!("{:.1}", n)
            } else {
                n.to_string()
            }
        }
        Expr::Booleano(b, _) => if *b { "verdadero" } else { "falso" }.to_string(),
        Expr::Texto(s, _) => {
            let mut out = String::from("\"");
            escribir_literal_escapado(s, &mut out);
            out.push('"');
            out
        }
        Expr::TextoInterpolado(segmentos, _) => formatear_texto_interpolado(segmentos),
        Expr::Variable(n, _) => n.clone(),
        Expr::Lista(elems, _) => {
            let items: Vec<String> = elems.iter().map(formatear_expr).collect();
            format!("[{}]", items.join(", "))
        }
        Expr::Mapa(pares, _) => {
            let items: Vec<String> = pares
                .iter()
                .map(|(k, v)| format!("{}: {}", formatear_expr(k), formatear_expr(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Expr::CrearEstructura { nombre, campos, .. } => {
            let items: Vec<String> = campos
                .iter()
                .map(|(c, v)| format!("{}: {}", c, formatear_expr(v)))
                .collect();
            format!("{} {{ {} }}", nombre, items.join(", "))
        }
        Expr::Indice {
            objetivo, indice, ..
        } => {
            let base = if matches!(
                objetivo.as_ref(),
                Expr::Binaria { .. } | Expr::Unaria { .. }
            ) {
                format!("({})", formatear_expr(objetivo))
            } else {
                formatear_expr(objetivo)
            };
            format!("{}[{}]", base, formatear_expr(indice))
        }
        Expr::Campo {
            objetivo, campo, ..
        } => {
            let base = if matches!(
                objetivo.as_ref(),
                Expr::Binaria { .. } | Expr::Unaria { .. }
            ) {
                format!("({})", formatear_expr(objetivo))
            } else {
                formatear_expr(objetivo)
            };
            format!("{}.{}", base, campo)
        }
        Expr::Unaria { op, expr, .. } => {
            let pref = match op {
                OpUnario::Negar => "-",
                OpUnario::BitNo => "~",
                OpUnario::No => "no ",
            };
            let sub = if matches!(expr.as_ref(), Expr::Binaria { .. }) {
                format!("({})", formatear_expr(expr))
            } else {
                formatear_expr(expr)
            };
            format!("{}{}", pref, sub)
        }
        Expr::Binaria { izq, op, der, .. } => {
            let p = precedencia_op(*op);
            let s_izq = formatear_subexpr_binaria(izq, p, false);
            let s_der = formatear_subexpr_binaria(der, p, true);
            format!("{} {} {}", s_izq, op_como_str(*op), s_der)
        }
        Expr::Llamada {
            nombre, argumentos, ..
        } => {
            let args: Vec<String> = argumentos.iter().map(formatear_expr).collect();
            format!("{}({})", nombre, args.join(", "))
        }
        Expr::LlamadaMetodo {
            objetivo,
            metodo,
            argumentos,
            ..
        } => {
            let base = if matches!(
                objetivo.as_ref(),
                Expr::Binaria { .. } | Expr::Unaria { .. }
            ) {
                format!("({})", formatear_expr(objetivo))
            } else {
                formatear_expr(objetivo)
            };
            let args: Vec<String> = argumentos.iter().map(formatear_expr).collect();
            format!("{}.{}({})", base, metodo, args.join(", "))
        }
    }
}

/// Recolecta un archivo `.lux` o todos los `.lux` dentro de un directorio de forma recursiva.
pub fn recolectar_archivos_lux(ruta: &Path) -> Result<Vec<PathBuf>, String> {
    if !ruta.exists() {
        return Err(format!("No existe la ruta '{}'", ruta.display()));
    }
    if ruta.is_file() {
        return Ok(vec![ruta.to_path_buf()]);
    }
    let mut archivos = Vec::new();
    recolectar_rec(ruta, &mut archivos)?;
    archivos.sort();
    Ok(archivos)
}

fn recolectar_rec(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entradas = fs::read_dir(dir)
        .map_err(|e| format!("No se pudo leer directorio '{}': {}", dir.display(), e))?;
    for entrada in entradas {
        let entrada = entrada.map_err(|e| format!("Error leyendo entrada: {}", e))?;
        let path = entrada.path();
        if path.is_dir() {
            let nombre = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if nombre == ".git" || nombre == "target" || nombre == "node_modules" {
                continue;
            }
            recolectar_rec(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("lux") {
            out.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_formatear_idempotente_y_preserva_comentarios() {
        let sucio = "pide consola\n\n\n// Comentario con { llaves }\nsea x = 1\nsi x == 1{\nmuestra \"hola ${x} {sin tocar}\"\n} sino{\nmuestra \"otro\"\n}\n\n";
        let esperado = "pide consola\n\n// Comentario con { llaves }\nsea x = 1\nsi x == 1 {\n    muestra \"hola ${x} {sin tocar}\"\n} sino {\n    muestra \"otro\"\n}\n";
        let f1 = formatear_codigo(sucio, 4);
        assert_eq!(f1, esperado);
        let f2 = formatear_codigo(&f1, 4);
        assert_eq!(f1, f2);
    }

    #[test]
    fn test_formatear_interpolacion_multilinea_escapes_y_roundtrip_ast() {
        let src = concat!(
            "pide consola\n",
            "si verdadero{\n",
            "muestra \"precio \\${x} y ${mapa[\"k\"]} {literal}\"\n",
            "muestra \"multi\n",
            "} no cierra bloque\n",
            "fin\"\n",
            "muestra \"expr ${\n",
            "a + b\n",
            "}\"\n",
            "}\n",
        );
        let f1 = formatear_codigo(src, 4);
        let f2 = formatear_codigo(&f1, 4);
        assert_eq!(f1, f2, "formatear_codigo debe ser idempotente:\n{}", f1);
        assert!(f1.contains("muestra \"precio \\${x} y ${mapa[\"k\"]} {literal}\""));
        assert!(f1.contains("\n} no cierra bloque\nfin\"\n"));

        // Round-trip AST sobre Expr::TextoInterpolado y re-escape de \${
        let expr_raw = "\"precio \\${x} $100 y ${a + (b * 2)} / ${(a + b) * 2} \\\"fin\\\"\"";
        let ast1 = crate::parser::parsear_expresion(expr_raw).unwrap();
        let render1 = formatear_expr(&ast1);
        assert!(
            render1.contains("\\${x}"),
            "debe re-escapar \\${{}}: {}",
            render1
        );
        assert!(
            render1.contains("$100"),
            "no debe escapar $100: {}",
            render1
        );
        let ast2 = crate::parser::parsear_expresion(&render1).unwrap();
        let render2 = formatear_expr(&ast2);
        assert_eq!(render1, render2, "round-trip AST debe ser idempotente");
    }

    #[test]
    fn test_idempotencia_y_integridad_sobre_todos_los_ejemplos() {
        fn recolectar_lux(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            let mut entradas: Vec<_> = std::fs::read_dir(dir)
                .expect("leer carpeta ejemplos")
                .filter_map(|e| e.ok())
                .collect();
            entradas.sort_by_key(|e| e.path());
            for entrada in entradas {
                let ruta = entrada.path();
                if ruta.is_dir() {
                    recolectar_lux(&ruta, out);
                } else if ruta.extension().and_then(|e| e.to_str()) == Some("lux") {
                    out.push(ruta);
                }
            }
        }

        let raiz = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("ejemplos");
        let mut archivos = Vec::new();
        recolectar_lux(&raiz, &mut archivos);
        assert!(
            archivos.len() >= 30,
            "Se esperaban al menos 30 ejemplos .lux, encontrados {}",
            archivos.len()
        );

        let mut verificados_ast = 0usize;
        for ruta in &archivos {
            let src = std::fs::read_to_string(ruta)
                .unwrap_or_else(|e| panic!("No se pudo leer {:?}: {}", ruta, e));

            for sangria in [4usize, 2usize] {
                let f1 = formatear_codigo(&src, sangria);
                let f2 = formatear_codigo(&f1, sangria);
                assert_eq!(
                    f1, f2,
                    "Formateador no idempotente (sangría {}) en {:?}",
                    sangria, ruta
                );
            }

            let f1 = formatear_codigo(&src, 4);

            // Todos los comentarios de línea completa deben conservarse intactos
            for linea in src.lines() {
                let t = linea.trim();
                if t.starts_with("//") {
                    assert!(
                        f1.lines().any(|l| l.trim() == t),
                        "Comentario perdido tras formatear {:?}: {}",
                        ruta,
                        t
                    );
                }
            }

            // Si el original compila y verifica sin imports relativos externos, el formateado también
            if let Ok(prog1) = crate::cargador::cargar_desde_codigo(&src, None) {
                let prog2 = crate::cargador::cargar_desde_codigo(&f1, None).unwrap_or_else(|e| {
                    panic!("El código formateado dejó de parsear en {:?}: {}", ruta, e)
                });
                if crate::verificador::verificar(&prog1).is_ok() {
                    crate::verificador::verificar(&prog2).unwrap_or_else(|e| {
                        panic!(
                            "El código formateado rompió la verificación en {:?}: {}",
                            ruta, e
                        )
                    });
                }
                verificados_ast += 1;
            }
        }

        assert!(
            verificados_ast > 0,
            "Ningún ejemplo pudo verificarse en el round-trip AST"
        );
    }

    #[test]
    fn formatea_identificadores_unicode_espanol_idempotente() {
        let codigo = "pide consola

sea año = 2026
sea oído = 5

funcion cálculo(número: entero) -> entero {
    retorna número + año + oído
}

muestra cálculo(1)
";
        let f1 = formatear_codigo(codigo, 4);
        let f2 = formatear_codigo(&f1, 4);
        assert_eq!(f1, f2);
        assert!(f1.contains("sea año = 2026"));
        assert!(f1.contains("funcion cálculo(número: entero) -> entero"));
    }
}
