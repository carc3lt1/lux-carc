use crate::ast::{Programa, Sentencia};
use crate::parser;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub fn cargar_desde_archivo(ruta: &str) -> Result<Programa, String> {
    let path = Path::new(ruta);
    let canon = fs::canonicalize(path)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
    let codigo = fs::read_to_string(&canon)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;

    let mut importados = HashSet::new();
    importados.insert(canon.clone());
    let mut pila = vec![canon.clone()];

    let dir_base = canon.parent().unwrap_or_else(|| Path::new("."));
    let mut salida = Vec::new();
    procesar_fuente(&codigo, dir_base, &mut importados, &mut pila, &mut salida)?;
    Ok(Programa { sentencias: salida })
}

#[allow(dead_code)]
pub fn cargar_desde_codigo(codigo: &str, dir_base: Option<&Path>) -> Result<Programa, String> {
    let mut importados = HashSet::new();
    let mut pila = Vec::new();
    let base = dir_base.unwrap_or_else(|| Path::new("."));
    let mut salida = Vec::new();
    procesar_fuente(codigo, base, &mut importados, &mut pila, &mut salida)?;
    Ok(Programa { sentencias: salida })
}

fn procesar_fuente(
    codigo: &str,
    dir_base: &Path,
    importados: &mut HashSet<PathBuf>,
    pila: &mut Vec<PathBuf>,
    salida: &mut Vec<Sentencia>,
) -> Result<(), String> {
    let prog = parser::parsear(codigo)?;
    for s in prog.sentencias {
        match s {
            Sentencia::Importar { ruta, linea } => {
                let destino = dir_base.join(&ruta);
                let canon = fs::canonicalize(&destino).map_err(|_| {
                    format!("Línea {}: no se encontró el módulo '{}'", linea, ruta)
                })?;

                if pila.contains(&canon) {
                    return Err(format!(
                        "Línea {}: importación circular detectada en '{}'",
                        linea, ruta
                    ));
                }
                if importados.contains(&canon) {
                    continue;
                }

                let mod_codigo = fs::read_to_string(&canon).map_err(|e| {
                    format!("Línea {}: no se pudo leer '{}': {}", linea, ruta, e)
                })?;

                importados.insert(canon.clone());
                pila.push(canon.clone());
                let sub_dir = canon.parent().unwrap_or_else(|| Path::new("."));
                procesar_fuente(&mod_codigo, sub_dir, importados, pila, salida)?;
                pila.pop();
            }
            otra => salida.push(otra),
        }
    }
    Ok(())
}
