use crate::ast::{Programa, Sentencia};
use crate::manifiesto::{capacidades_solicitadas, DependenciaResuelta};
use crate::{cripto, parser, verificador};
use std::collections::{BTreeMap, HashSet};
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
    let vacio = BTreeMap::new();
    cargar_desde_archivo_con_dependencias(ruta, &vacio)
}

/// Carga y fusiona módulos desde `ruta`, resolviendo alias de `[dependencias.<alias>]`
/// (vía `importar "@<alias>"` o `importar "<alias>"`) con verificación SHA-256 y
/// aislamiento estricto de capacidades (`permisos`) por dependencia antes de fusionar el AST.
pub fn cargar_desde_archivo_con_dependencias(
    ruta: &str,
    dependencias: &BTreeMap<String, DependenciaResuelta>,
) -> Result<ProgramaCargado, ErrorCarga> {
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
        dependencias,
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
    let vacio = BTreeMap::new();
    procesar_fuente(
        codigo,
        None,
        base,
        &mut importados,
        &mut pila,
        &mut salida,
        &vacio,
    )
    .map_err(|e| e.mensaje)?;
    Ok(Programa { sentencias: salida })
}

fn resolver_alias_dependencia<'a>(
    ruta: &'a str,
    dependencias: &'a BTreeMap<String, DependenciaResuelta>,
    linea: usize,
    archivo_actual: Option<&str>,
    codigo: &str,
) -> Result<Option<&'a DependenciaResuelta>, ErrorCarga> {
    if let Some(alias) = ruta.strip_prefix('@') {
        if alias.is_empty() {
            return Err(ErrorCarga {
                mensaje: format!("Línea {}: alias de dependencia vacío '@'", linea),
                archivo: archivo_actual.map(|s| s.to_string()),
                fuente: Some(codigo.to_string()),
            });
        }
        return match dependencias.get(alias) {
            Some(dep) => Ok(Some(dep)),
            None => Err(ErrorCarga {
                mensaje: format!(
                    "Línea {}: dependencia '@{}' no declarada en [dependencias] de lux.toml",
                    linea, alias
                ),
                archivo: archivo_actual.map(|s| s.to_string()),
                fuente: Some(codigo.to_string()),
            }),
        };
    }

    if !ruta.contains('/') && !ruta.contains('\\') && !ruta.ends_with(".lux") {
        if let Some(dep) = dependencias.get(ruta) {
            return Ok(Some(dep));
        }
    }

    Ok(None)
}

struct OrigenImportacion<'a> {
    linea: usize,
    archivo_actual: Option<&'a str>,
    codigo_padre: &'a str,
}

fn cargar_bytes_dependencia(
    dep: &DependenciaResuelta,
    origen: &OrigenImportacion<'_>,
) -> Result<Vec<u8>, ErrorCarga> {
    if dep.archivo_local.is_file() {
        return fs::read(&dep.archivo_local).map_err(|e| ErrorCarga {
            mensaje: format!(
                "Línea {}: no se pudo leer la dependencia '{}' en '{}': {}",
                origen.linea,
                dep.alias,
                dep.archivo_local.display(),
                e
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        });
    }

    let Some(ref url) = dep.url else {
        return Err(ErrorCarga {
            mensaje: format!(
                "Línea {}: no se encontró el módulo local de la dependencia '{}' en '{}'",
                origen.linea,
                dep.alias,
                dep.archivo_local.display()
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        });
    };

    let mut gestor = crate::red::GestorRed::default();
    let resp = gestor
        .http_obtener(url, &["*".to_string()])
        .map_err(|e| ErrorCarga {
            mensaje: format!(
                "Línea {}: no se pudo descargar la dependencia '{}' desde '{}' (ni existe caché en '{}'): {}",
                origen.linea,
                dep.alias,
                url,
                dep.archivo_local.display(),
                e
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        })?;
    if !(200..300).contains(&resp.estado) {
        return Err(ErrorCarga {
            mensaje: format!(
                "Línea {}: descarga HTTP de dependencia '{}' devolvió estado {} desde '{}'",
                origen.linea, dep.alias, resp.estado, url
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        });
    }

    let bytes = resp.cuerpo.into_bytes();
    if let Some(ref esperado) = dep.sha256 {
        let actual_hex = cripto::sha256_hex(&bytes);
        if !cripto::comparar_constante(actual_hex.as_bytes(), esperado.as_bytes()) {
            return Err(ErrorCarga {
                mensaje: format!(
                    "Línea {}: Integridad comprometida en dependencia '{}' al descargar '{}': SHA-256 esperado '{}', obtenido '{}'",
                    origen.linea, dep.alias, url, esperado, actual_hex
                ),
                archivo: origen.archivo_actual.map(|s| s.to_string()),
                fuente: Some(origen.codigo_padre.to_string()),
            });
        }
    }

    if let Some(padre) = dep.archivo_local.parent() {
        let _ = fs::create_dir_all(padre);
    }
    let _ = fs::write(&dep.archivo_local, &bytes);
    Ok(bytes)
}

fn cargar_dependencia_aislada(
    dep: &DependenciaResuelta,
    origen: &OrigenImportacion<'_>,
    importados: &mut HashSet<PathBuf>,
    pila: &mut Vec<PathBuf>,
    salida: &mut Vec<Sentencia>,
    dependencias: &BTreeMap<String, DependenciaResuelta>,
) -> Result<(), ErrorCarga> {
    let raw_bytes = cargar_bytes_dependencia(dep, origen)?;

    if let Some(ref esperado) = dep.sha256 {
        let actual_hex = cripto::sha256_hex(&raw_bytes);
        if !cripto::comparar_constante(actual_hex.as_bytes(), esperado.as_bytes()) {
            return Err(ErrorCarga {
                mensaje: format!(
                    "Línea {}: Integridad comprometida en dependencia '{}': SHA-256 esperado '{}', obtenido '{}'",
                    origen.linea, dep.alias, esperado, actual_hex
                ),
                archivo: origen.archivo_actual.map(|s| s.to_string()),
                fuente: Some(origen.codigo_padre.to_string()),
            });
        }
    }

    let canon = fs::canonicalize(&dep.archivo_local).map_err(|e| ErrorCarga {
        mensaje: format!(
            "Línea {}: no se pudo resolver la dependencia '{}' en '{}': {}",
            origen.linea,
            dep.alias,
            dep.archivo_local.display(),
            e
        ),
        archivo: origen.archivo_actual.map(|s| s.to_string()),
        fuente: Some(origen.codigo_padre.to_string()),
    })?;

    if pila.contains(&canon) {
        return Err(ErrorCarga {
            mensaje: format!(
                "Línea {}: importación circular detectada en dependencia '{}'",
                origen.linea, dep.alias
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        });
    }

    let mod_codigo = String::from_utf8(raw_bytes).map_err(|_| ErrorCarga {
        mensaje: format!(
            "Línea {}: la dependencia '{}' en '{}' no es UTF-8 válido",
            origen.linea,
            dep.alias,
            dep.archivo_local.display()
        ),
        archivo: origen.archivo_actual.map(|s| s.to_string()),
        fuente: Some(origen.codigo_padre.to_string()),
    })?;

    let mut dep_importados = HashSet::new();
    dep_importados.insert(canon.clone());
    pila.push(canon.clone());
    let sub_dir = canon.parent().unwrap_or_else(|| Path::new("."));
    let sub_nombre = canon.to_string_lossy().to_string();
    let mut dep_sentencias = Vec::new();
    let res_proc = procesar_fuente(
        &mod_codigo,
        Some(&sub_nombre),
        sub_dir,
        &mut dep_importados,
        pila,
        &mut dep_sentencias,
        dependencias,
    );
    pila.pop();
    res_proc?;

    let prog_dep = Programa {
        sentencias: dep_sentencias,
    };
    let caps_dep = verificador::verificar(&prog_dep).map_err(|e| ErrorCarga {
        mensaje: format!("Error en dependencia '{}': {}", dep.alias, e),
        archivo: Some(sub_nombre),
        fuente: Some(mod_codigo),
    })?;

    let solicitadas = capacidades_solicitadas(&caps_dep);
    let no_autorizadas: Vec<&str> = solicitadas
        .into_iter()
        .filter(|cap| !dep.permisos.iter().any(|p| p == cap))
        .collect();
    if !no_autorizadas.is_empty() {
        return Err(ErrorCarga {
            mensaje: format!(
                "Línea {}: Permiso denegado en dependencia '{}': usa capacidades no autorizadas [{}] (permitidas en [dependencias.{}].permisos: [{}])",
                origen.linea,
                dep.alias,
                no_autorizadas.join(", "),
                dep.alias,
                dep.permisos.join(", ")
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        });
    }

    if importados.insert(canon) {
        salida.extend(prog_dep.sentencias);
    }
    Ok(())
}

fn procesar_fuente(
    codigo: &str,
    archivo_actual: Option<&str>,
    dir_base: &Path,
    importados: &mut HashSet<PathBuf>,
    pila: &mut Vec<PathBuf>,
    salida: &mut Vec<Sentencia>,
    dependencias: &BTreeMap<String, DependenciaResuelta>,
) -> Result<(), ErrorCarga> {
    let prog = parser::parsear(codigo).map_err(|e| ErrorCarga {
        mensaje: e,
        archivo: archivo_actual.map(|s| s.to_string()),
        fuente: Some(codigo.to_string()),
    })?;
    for s in prog.sentencias {
        match s {
            Sentencia::Importar { ruta, linea } => {
                if let Some(dep) =
                    resolver_alias_dependencia(&ruta, dependencias, linea, archivo_actual, codigo)?
                {
                    let origen = OrigenImportacion {
                        linea,
                        archivo_actual,
                        codigo_padre: codigo,
                    };
                    cargar_dependencia_aislada(
                        dep,
                        &origen,
                        importados,
                        pila,
                        salida,
                        dependencias,
                    )?;
                    continue;
                }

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
                let res_sub = procesar_fuente(
                    &mod_codigo,
                    Some(&sub_nombre),
                    sub_dir,
                    importados,
                    pila,
                    salida,
                    dependencias,
                );
                pila.pop();
                res_sub?;
            }
            otra => salida.push(otra),
        }
    }
    Ok(())
}
