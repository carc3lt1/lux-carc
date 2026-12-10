use crate::ast::{Programa, Sentencia};
use crate::parser;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ErrorCarga {
    pub mensaje: String,
    pub archivo: Option<String>,
    pub fuente: Option<String>,
}

pub struct ProgramaCargado {
    pub programa: Programa,
    pub fuente_raiz: String,
}

#[allow(dead_code)]
pub fn cargar_desde_archivo(ruta: &str) -> Result<Programa, String> {
    cargar_desde_archivo_detallado(ruta)
        .map(|c| c.programa)
        .map_err(|e| e.mensaje)
}

pub fn cargar_desde_archivo_detallado(ruta: &str) -> Result<ProgramaCargado, ErrorCarga> {
    let path = Path::new(ruta);
    let canon = fs::canonicalize(path).map_err(|e| ErrorCarga {
        mensaje: format!("No se pudo leer '{}': {}", ruta, e),
        archivo: Some(ruta.to_string()),
        fuente: None,
    })?;
    let codigo = fs::read_to_string(&canon).map_err(|e| ErrorCarga {
        mensaje: format!("No se pudo leer '{}': {}", ruta, e),
        archivo: Some(ruta.to_string()),
        fuente: None,
    })?;

    let mut importados = HashSet::new();
    importados.insert(canon.clone());
    let mut pila = vec![canon.clone()];

    let dir_base = canon.parent().unwrap_or_else(|| Path::new("."));
    let mut salida = Vec::new();
    procesar_fuente(
        &codigo,
        Some(ruta),
        dir_base,
        &mut importados,
        &mut pila,
        &mut salida,
    )?;
    Ok(ProgramaCargado {
        programa: Programa { sentencias: salida },
        fuente_raiz: codigo,
    })
}

#[allow(dead_code)]
pub fn cargar_desde_codigo(codigo: &str, dir_base: Option<&Path>) -> Result<Programa, String> {
    let mut importados = HashSet::new();
    let mut pila = Vec::new();
    let base = dir_base.unwrap_or_else(|| Path::new("."));
    let mut salida = Vec::new();
    procesar_fuente(codigo, None, base, &mut importados, &mut pila, &mut salida)
        .map_err(|e| e.mensaje)?;
    Ok(Programa { sentencias: salida })
}

fn procesar_fuente(
    codigo: &str,
    archivo_actual: Option<&str>,
    dir_base: &Path,
    importados: &mut HashSet<PathBuf>,
    pila: &mut Vec<PathBuf>,
    salida: &mut Vec<Sentencia>,
) -> Result<(), ErrorCarga> {
    let prog = parser::parsear(codigo).map_err(|e| ErrorCarga {
        mensaje: e,
        archivo: archivo_actual.map(|s| s.to_string()),
        fuente: Some(codigo.to_string()),
    })?;
    for s in prog.sentencias {
        match s {
            Sentencia::Importar { ruta, linea } => {
                let destino = dir_base.join(&ruta);
                let canon = fs::canonicalize(&destino).map_err(|_| ErrorCarga {
                    mensaje: format!("Línea {}: no se encontró el módulo '{}'", linea, ruta),
                    archivo: archivo_actual.map(|s| s.to_string()),
                    fuente: Some(codigo.to_string()),
                })?;

                if pila.contains(&canon) {
                    return Err(ErrorCarga {
                        mensaje: format!(
                            "Línea {}: importación circular detectada en '{}'",
                            linea, ruta
                        ),
                        archivo: archivo_actual.map(|s| s.to_string()),
                        fuente: Some(codigo.to_string()),
                    });
                }
                if importados.contains(&canon) {
                    continue;
                }

                let mod_codigo = fs::read_to_string(&canon).map_err(|e| ErrorCarga {
                    mensaje: format!("Línea {}: no se pudo leer '{}': {}", linea, ruta, e),
                    archivo: archivo_actual.map(|s| s.to_string()),
                    fuente: Some(codigo.to_string()),
                })?;

                importados.insert(canon.clone());
                pila.push(canon.clone());
                let sub_dir = canon.parent().unwrap_or_else(|| Path::new("."));
                let sub_nombre = canon.to_string_lossy().to_string();
                procesar_fuente(
                    &mod_codigo,
                    Some(&sub_nombre),
                    sub_dir,
                    importados,
                    pila,
                    salida,
                )?;
                pila.pop();
            }
            otra => salida.push(otra),
        }
    }
    Ok(())
}
