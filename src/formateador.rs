use std::fs;
use std::path::{Path, PathBuf};

/// Formatea código fuente `.lux` preservando comentarios `//`, cadenas e interpolaciones `${...}`.
pub fn formatear_codigo(codigo: &str, sangria: usize) -> String {
    let unidad = " ".repeat(sangria.clamp(1, 8));
    let mut salida: Vec<String> = Vec::new();
    let mut nivel: usize = 0;
    let mut anterior_vacia = false;

    for linea_raw in codigo.lines() {
        let linea = linea_raw.trim();

        if linea.is_empty() {
            if !salida.is_empty() && !anterior_vacia {
                salida.push(String::new());
                anterior_vacia = true;
            }
            continue;
        }
        anterior_vacia = false;

        let normalizada = normalizar_espacio_llave(linea);
        let cierres_iniciales = contar_cierres_iniciales(&normalizada);
        let nivel_linea = nivel.saturating_sub(cierres_iniciales);

        salida.push(format!("{}{}", unidad.repeat(nivel_linea), normalizada));

        let (abiertas, cerradas) = contar_llaves_efectivas(&normalizada);
        nivel = nivel.saturating_add(abiertas).saturating_sub(cerradas);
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

/// Recorre una cadena `"..."` incluyendo interpolaciones `${...}` con comillas anidadas.
fn avanzar_cadena(chars: &[char], inicio: usize) -> usize {
    let mut i = inicio + 1;
    let mut escape = false;
    while i < chars.len() {
        let c = chars[i];
        if escape {
            escape = false;
            i += 1;
            continue;
        }
        if c == '\\' {
            escape = true;
            i += 1;
            continue;
        }
        if c == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            i += 2;
            let mut prof = 1usize;
            while i < chars.len() && prof > 0 {
                match chars[i] {
                    '"' => i = avanzar_cadena(chars, i),
                    '{' => {
                        prof += 1;
                        i += 1;
                    }
                    '}' => {
                        prof -= 1;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        if c == '"' {
            return i + 1;
        }
        i += 1;
    }
    i
}

/// Cuenta llaves `{` y `}` fuera de cadenas `"..."` y comentarios `//`.
fn contar_llaves_efectivas(linea: &str) -> (usize, usize) {
    let chars: Vec<char> = linea.chars().collect();
    let mut i = 0;
    let mut abiertas = 0usize;
    let mut cerradas = 0usize;

    while i < chars.len() {
        let c = chars[i];
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            break;
        }
        if c == '"' {
            i = avanzar_cadena(&chars, i);
            continue;
        }
        if c == '{' {
            abiertas += 1;
        } else if c == '}' {
            cerradas += 1;
        }
        i += 1;
    }

    (abiertas, cerradas)
}

/// Inserta un espacio antes de `{` de apertura de bloque si viene pegado (ej. `si x{` -> `si x {`),
/// sin tocar cadenas, interpolaciones ni comentarios `//`.
fn normalizar_espacio_llave(linea: &str) -> String {
    let chars: Vec<char> = linea.chars().collect();
    let mut out = String::with_capacity(linea.len() + 2);
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            for rest in &chars[i..] {
                out.push(*rest);
            }
            break;
        }
        if c == '"' {
            let fin = avanzar_cadena(&chars, i);
            for ch in &chars[i..fin] {
                out.push(*ch);
            }
            i = fin;
            continue;
        }
        if c == '{' {
            let prev = out.chars().last();
            if let Some(p) = prev {
                if !p.is_whitespace() && p != '(' && p != '[' && p != '{' && p != '=' && p != ':' {
                    out.push(' ');
                }
            }
        }
        out.push(c);
        i += 1;
    }

    out.trim_end().to_string()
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
}
