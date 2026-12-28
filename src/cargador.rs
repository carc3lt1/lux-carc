use crate::ast::{Acceso, Expr, Programa, SegmentoTexto, Sentencia, Tipo};
use crate::manifiesto::{capacidades_solicitadas, DependenciaResuelta};
use crate::{cripto, parser, verificador};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Default)]
struct ExportacionesModulo {
    funciones: HashSet<String>,
    estructuras: HashSet<String>,
    variables: HashSet<String>,
}

#[derive(Default)]
struct EstadoModulosAlias {
    siguiente_id: usize,
    por_ruta: HashMap<PathBuf, (String, ExportacionesModulo)>,
}

fn calificar_simbolo(prefijo: &str, nombre: &str) -> String {
    format!("{}::{}", prefijo, nombre)
}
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
    let mut modulos_alias = EstadoModulosAlias::default();
    procesar_fuente(
        &codigo,
        Some(ruta),
        dir_base,
        &mut importados,
        &mut pila,
        &mut salida,
        dependencias,
        None,
        &mut modulos_alias,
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
    let mut modulos_alias = EstadoModulosAlias::default();
    procesar_fuente(
        codigo,
        None,
        base,
        &mut importados,
        &mut pila,
        &mut salida,
        &vacio,
        None,
        &mut modulos_alias,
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

fn canonicalizar_en_raiz_dependencia(
    dep: &DependenciaResuelta,
    ruta_objetivo: &Path,
    origen: &OrigenImportacion<'_>,
) -> Result<(PathBuf, PathBuf), ErrorCarga> {
    let raiz_canon = fs::canonicalize(&dep.raiz_proyecto).map_err(|e| ErrorCarga {
        mensaje: format!(
            "Línea {}: no se pudo resolver la raíz del proyecto '{}' para la dependencia '{}': {}",
            origen.linea,
            dep.raiz_proyecto.display(),
            dep.alias,
            e
        ),
        archivo: origen.archivo_actual.map(|s| s.to_string()),
        fuente: Some(origen.codigo_padre.to_string()),
    })?;
    let canon = fs::canonicalize(ruta_objetivo).map_err(|e| ErrorCarga {
        mensaje: format!(
            "Línea {}: no se pudo resolver la dependencia '{}' en '{}': {}",
            origen.linea,
            dep.alias,
            ruta_objetivo.display(),
            e
        ),
        archivo: origen.archivo_actual.map(|s| s.to_string()),
        fuente: Some(origen.codigo_padre.to_string()),
    })?;
    if !canon.starts_with(&raiz_canon) {
        return Err(ErrorCarga {
            mensaje: format!(
                "Línea {}: Escape de sandbox bloqueado en dependencia '{}': '{}' apunta fuera de la raíz del proyecto",
                origen.linea,
                dep.alias,
                dep.archivo_local.display()
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        });
    }
    Ok((canon, raiz_canon))
}

fn cargar_bytes_dependencia(
    dep: &DependenciaResuelta,
    origen: &OrigenImportacion<'_>,
) -> Result<(Vec<u8>, PathBuf, PathBuf), ErrorCarga> {
    if let Ok(meta) = fs::symlink_metadata(&dep.archivo_local) {
        if dep.url.is_some() && meta.file_type().is_symlink() {
            return Err(ErrorCarga {
                mensaje: format!(
                    "Línea {}: Escape de sandbox bloqueado en dependencia '{}': ruta de caché '{}' es un symlink",
                    origen.linea,
                    dep.alias,
                    dep.archivo_local.display()
                ),
                archivo: origen.archivo_actual.map(|s| s.to_string()),
                fuente: Some(origen.codigo_padre.to_string()),
            });
        }
        let (canon, raiz_canon) =
            canonicalizar_en_raiz_dependencia(dep, &dep.archivo_local, origen)?;
        let bytes = fs::read(&canon).map_err(|e| ErrorCarga {
            mensaje: format!(
                "Línea {}: no se pudo leer la dependencia '{}' en '{}': {}",
                origen.linea,
                dep.alias,
                dep.archivo_local.display(),
                e
            ),
            archivo: origen.archivo_actual.map(|s| s.to_string()),
            fuente: Some(origen.codigo_padre.to_string()),
        })?;
        return Ok((bytes, canon, raiz_canon));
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
    if let Ok(meta) = fs::symlink_metadata(&dep.archivo_local) {
        if meta.file_type().is_symlink() {
            return Err(ErrorCarga {
                mensaje: format!(
                    "Línea {}: Escape de sandbox bloqueado en dependencia '{}': destino '{}' es un symlink",
                    origen.linea,
                    dep.alias,
                    dep.archivo_local.display()
                ),
                archivo: origen.archivo_actual.map(|s| s.to_string()),
                fuente: Some(origen.codigo_padre.to_string()),
            });
        }
    }
    let _ = fs::write(&dep.archivo_local, &bytes);
    let (canon, raiz_canon) = canonicalizar_en_raiz_dependencia(dep, &dep.archivo_local, origen)?;
    Ok((bytes, canon, raiz_canon))
}

#[allow(clippy::too_many_arguments)]
fn cargar_dependencia_aislada(
    dep: &DependenciaResuelta,
    origen: &OrigenImportacion<'_>,
    importados: &mut HashSet<PathBuf>,
    pila: &mut Vec<PathBuf>,
    salida: &mut Vec<Sentencia>,
    dependencias: &BTreeMap<String, DependenciaResuelta>,
    modulos_alias: &mut EstadoModulosAlias,
    alias_destino: Option<&str>,
) -> Result<Option<(String, ExportacionesModulo)>, ErrorCarga> {
    let (raw_bytes, canon, raiz_canon) = cargar_bytes_dependencia(dep, origen)?;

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
        Some((&dep.alias, &raiz_canon)),
        modulos_alias,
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

    if let Some(alias) = alias_destino {
        if let Some(existente) = modulos_alias.por_ruta.get(&canon) {
            return Ok(Some(existente.clone()));
        }
        let (prefijo, exp, renombradas) =
            empaquetar_modulo_con_alias(alias, prog_dep.sentencias, modulos_alias);
        modulos_alias
            .por_ruta
            .insert(canon, (prefijo.clone(), exp.clone()));
        salida.extend(renombradas);
        return Ok(Some((prefijo, exp)));
    }

    if importados.insert(canon) {
        salida.extend(prog_dep.sentencias);
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
fn procesar_fuente(
    codigo: &str,
    archivo_actual: Option<&str>,
    dir_base: &Path,
    importados: &mut HashSet<PathBuf>,
    pila: &mut Vec<PathBuf>,
    salida: &mut Vec<Sentencia>,
    dependencias: &BTreeMap<String, DependenciaResuelta>,
    confinamiento: Option<(&str, &Path)>,
    modulos_alias: &mut EstadoModulosAlias,
) -> Result<(), ErrorCarga> {
    let prog = parser::parsear(codigo).map_err(|e| ErrorCarga {
        mensaje: e,
        archivo: archivo_actual.map(|s| s.to_string()),
        fuente: Some(codigo.to_string()),
    })?;
    let mut alias_locales: HashMap<String, (String, ExportacionesModulo)> = HashMap::new();
    let mut propias: Vec<Sentencia> = Vec::new();

    for s in prog.sentencias {
        match s {
            Sentencia::Importar { ruta, alias, linea } => {
                if let Some(ref a) = alias {
                    if alias_locales.contains_key(a) {
                        return Err(ErrorCarga {
                            mensaje: format!(
                                "Línea {}: el alias de módulo '{}' ya está en uso en este archivo",
                                linea, a
                            ),
                            archivo: archivo_actual.map(|s| s.to_string()),
                            fuente: Some(codigo.to_string()),
                        });
                    }
                }

                if let Some(dep) =
                    resolver_alias_dependencia(&ruta, dependencias, linea, archivo_actual, codigo)?
                {
                    let origen = OrigenImportacion {
                        linea,
                        archivo_actual,
                        codigo_padre: codigo,
                    };
                    let res = cargar_dependencia_aislada(
                        dep,
                        &origen,
                        importados,
                        pila,
                        salida,
                        dependencias,
                        modulos_alias,
                        alias.as_deref(),
                    )?;
                    if let (Some(a), Some(info)) = (alias, res) {
                        alias_locales.insert(a, info);
                    }
                    continue;
                }

                let destino = dir_base.join(&ruta);
                let canon = fs::canonicalize(&destino).map_err(|_| ErrorCarga {
                    mensaje: format!("Línea {}: no se encontró el módulo '{}'", linea, ruta),
                    archivo: archivo_actual.map(|s| s.to_string()),
                    fuente: Some(codigo.to_string()),
                })?;

                if let Some((alias_dep, raiz_canon)) = confinamiento {
                    if !canon.starts_with(raiz_canon) {
                        return Err(ErrorCarga {
                            mensaje: format!(
                                "Línea {}: Escape de sandbox bloqueado en dependencia '{}': la importación '{}' apunta fuera de la raíz del proyecto",
                                linea, alias_dep, ruta
                            ),
                            archivo: archivo_actual.map(|s| s.to_string()),
                            fuente: Some(codigo.to_string()),
                        });
                    }
                }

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

                if let Some(a) = alias {
                    if let Some(existente) = modulos_alias.por_ruta.get(&canon) {
                        alias_locales.insert(a, existente.clone());
                        continue;
                    }

                    let mod_codigo = fs::read_to_string(&canon).map_err(|e| ErrorCarga {
                        mensaje: format!("Línea {}: no se pudo leer '{}': {}", linea, ruta, e),
                        archivo: archivo_actual.map(|s| s.to_string()),
                        fuente: Some(codigo.to_string()),
                    })?;

                    let mut mod_importados = HashSet::new();
                    mod_importados.insert(canon.clone());
                    pila.push(canon.clone());
                    let sub_dir = canon.parent().unwrap_or_else(|| Path::new("."));
                    let sub_nombre = canon.to_string_lossy().to_string();
                    let mut mod_sentencias = Vec::new();
                    let res_sub = procesar_fuente(
                        &mod_codigo,
                        Some(&sub_nombre),
                        sub_dir,
                        &mut mod_importados,
                        pila,
                        &mut mod_sentencias,
                        dependencias,
                        confinamiento,
                        modulos_alias,
                    );
                    pila.pop();
                    res_sub?;

                    let (prefijo, exp, renombradas) =
                        empaquetar_modulo_con_alias(&a, mod_sentencias, modulos_alias);
                    modulos_alias
                        .por_ruta
                        .insert(canon, (prefijo.clone(), exp.clone()));
                    salida.extend(renombradas);
                    alias_locales.insert(a, (prefijo, exp));
                    continue;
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
                    confinamiento,
                    modulos_alias,
                );
                pila.pop();
                res_sub?;
            }
            otra => propias.push(otra),
        }
    }

    if !alias_locales.is_empty() {
        let mut sombras = vec![HashSet::new()];
        resolver_alias_en_sentencias(
            &mut propias,
            &alias_locales,
            &mut sombras,
            archivo_actual,
            codigo,
        )?;
    }

    salida.extend(propias);
    Ok(())
}

fn empaquetar_modulo_con_alias(
    alias: &str,
    mut sentencias: Vec<Sentencia>,
    estado: &mut EstadoModulosAlias,
) -> (String, ExportacionesModulo, Vec<Sentencia>) {
    estado.siguiente_id += 1;
    let prefijo = format!("{}#{}", alias, estado.siguiente_id);

    let mut exp = ExportacionesModulo::default();
    for s in &sentencias {
        match s {
            Sentencia::Funcion { nombre, .. } if !nombre.contains("::") => {
                exp.funciones.insert(nombre.clone());
            }
            Sentencia::Estructura { nombre, .. } if !nombre.contains("::") => {
                exp.estructuras.insert(nombre.clone());
            }
            Sentencia::Declaracion { nombre, .. } if !nombre.contains("::") => {
                exp.variables.insert(nombre.clone());
            }
            _ => {}
        }
    }

    let mut sombras = vec![HashSet::new()];
    renombrar_sentencias_modulo(&mut sentencias, &prefijo, &exp, &mut sombras, true);
    (prefijo, exp, sentencias)
}

fn esta_sombreado(nombre: &str, sombras: &[HashSet<String>]) -> bool {
    sombras.iter().any(|a| a.contains(nombre))
}

fn renombrar_tipo_modulo(tipo: &mut Tipo, prefijo: &str, exp: &ExportacionesModulo) {
    match tipo {
        Tipo::Lista(inner) | Tipo::Mapa(inner) => renombrar_tipo_modulo(inner, prefijo, exp),
        Tipo::Estructura(nom) if exp.estructuras.contains(nom.as_str()) => {
            *nom = calificar_simbolo(prefijo, nom);
        }
        _ => {}
    }
}

fn renombrar_sentencias_modulo(
    sentencias: &mut [Sentencia],
    prefijo: &str,
    exp: &ExportacionesModulo,
    sombras: &mut Vec<HashSet<String>>,
    es_raiz: bool,
) {
    for s in sentencias.iter_mut() {
        match s {
            Sentencia::Pide { .. } | Sentencia::Importar { .. } => {}
            Sentencia::Estructura {
                nombre,
                campos,
                metodos,
                ..
            } => {
                if es_raiz && exp.estructuras.contains(nombre.as_str()) {
                    *nombre = calificar_simbolo(prefijo, nombre);
                }
                for c in campos.iter_mut() {
                    renombrar_tipo_modulo(&mut c.tipo, prefijo, exp);
                }
                for m in metodos.iter_mut() {
                    let mut ambito = HashSet::new();
                    for p in m.parametros.iter_mut() {
                        renombrar_tipo_modulo(&mut p.tipo, prefijo, exp);
                        ambito.insert(p.nombre.clone());
                    }
                    if let Some(tr) = &mut m.tipo_retorno {
                        renombrar_tipo_modulo(tr, prefijo, exp);
                    }
                    sombras.push(ambito);
                    renombrar_sentencias_modulo(&mut m.cuerpo, prefijo, exp, sombras, false);
                    sombras.pop();
                }
            }
            Sentencia::Funcion {
                nombre,
                parametros,
                tipo_retorno,
                cuerpo,
                ..
            } => {
                if es_raiz && exp.funciones.contains(nombre.as_str()) {
                    *nombre = calificar_simbolo(prefijo, nombre);
                }
                let mut ambito = HashSet::new();
                for p in parametros.iter_mut() {
                    renombrar_tipo_modulo(&mut p.tipo, prefijo, exp);
                    ambito.insert(p.nombre.clone());
                }
                if let Some(tr) = tipo_retorno {
                    renombrar_tipo_modulo(tr, prefijo, exp);
                }
                sombras.push(ambito);
                renombrar_sentencias_modulo(cuerpo, prefijo, exp, sombras, false);
                sombras.pop();
            }
            Sentencia::Declaracion {
                nombre,
                tipo,
                valor,
                ..
            } => {
                if let Some(t) = tipo {
                    renombrar_tipo_modulo(t, prefijo, exp);
                }
                renombrar_expr_modulo(valor, prefijo, exp, sombras);
                if es_raiz && exp.variables.contains(nombre.as_str()) {
                    *nombre = calificar_simbolo(prefijo, nombre);
                } else if !es_raiz {
                    if let Some(top) = sombras.last_mut() {
                        top.insert(nombre.clone());
                    }
                }
            }
            Sentencia::Asignacion { nombre, valor, .. } => {
                renombrar_expr_modulo(valor, prefijo, exp, sombras);
                if !esta_sombreado(nombre, sombras) && exp.variables.contains(nombre.as_str()) {
                    *nombre = calificar_simbolo(prefijo, nombre);
                }
            }
            Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor,
                ..
            } => {
                if !esta_sombreado(nombre, sombras) && exp.variables.contains(nombre.as_str()) {
                    *nombre = calificar_simbolo(prefijo, nombre);
                }
                for acc in accesos.iter_mut() {
                    if let Acceso::Indice(idx, _) = acc {
                        renombrar_expr_modulo(idx, prefijo, exp, sombras);
                    }
                }
                renombrar_expr_modulo(valor, prefijo, exp, sombras);
            }
            Sentencia::Muestra { valor, .. } | Sentencia::Lanzar { mensaje: valor, .. } => {
                renombrar_expr_modulo(valor, prefijo, exp, sombras);
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                ..
            } => {
                renombrar_expr_modulo(condicion, prefijo, exp, sombras);
                sombras.push(HashSet::new());
                renombrar_sentencias_modulo(bloque_si, prefijo, exp, sombras, false);
                sombras.pop();
                for (c, b) in ramas_sino_si.iter_mut() {
                    renombrar_expr_modulo(c, prefijo, exp, sombras);
                    sombras.push(HashSet::new());
                    renombrar_sentencias_modulo(b, prefijo, exp, sombras, false);
                    sombras.pop();
                }
                if let Some(b) = bloque_sino {
                    sombras.push(HashSet::new());
                    renombrar_sentencias_modulo(b, prefijo, exp, sombras, false);
                    sombras.pop();
                }
            }
            Sentencia::Coincidir {
                valor,
                ramas,
                defecto,
                ..
            } => {
                renombrar_expr_modulo(valor, prefijo, exp, sombras);
                for (pats, b) in ramas.iter_mut() {
                    for p in pats.iter_mut() {
                        renombrar_expr_modulo(p, prefijo, exp, sombras);
                    }
                    sombras.push(HashSet::new());
                    renombrar_sentencias_modulo(b, prefijo, exp, sombras, false);
                    sombras.pop();
                }
                if let Some(b) = defecto {
                    sombras.push(HashSet::new());
                    renombrar_sentencias_modulo(b, prefijo, exp, sombras, false);
                    sombras.pop();
                }
            }
            Sentencia::Mientras {
                condicion, cuerpo, ..
            } => {
                renombrar_expr_modulo(condicion, prefijo, exp, sombras);
                sombras.push(HashSet::new());
                renombrar_sentencias_modulo(cuerpo, prefijo, exp, sombras, false);
                sombras.pop();
            }
            Sentencia::ParaRango {
                variable,
                inicio,
                fin,
                cuerpo,
                ..
            } => {
                renombrar_expr_modulo(inicio, prefijo, exp, sombras);
                renombrar_expr_modulo(fin, prefijo, exp, sombras);
                let mut ambito = HashSet::new();
                ambito.insert(variable.clone());
                sombras.push(ambito);
                renombrar_sentencias_modulo(cuerpo, prefijo, exp, sombras, false);
                sombras.pop();
            }
            Sentencia::ParaLista {
                variable,
                iterable,
                cuerpo,
                ..
            } => {
                renombrar_expr_modulo(iterable, prefijo, exp, sombras);
                let mut ambito = HashSet::new();
                ambito.insert(variable.clone());
                sombras.push(ambito);
                renombrar_sentencias_modulo(cuerpo, prefijo, exp, sombras, false);
                sombras.pop();
            }
            Sentencia::Retorna { valor, .. } => {
                if let Some(e) = valor {
                    renombrar_expr_modulo(e, prefijo, exp, sombras);
                }
            }
            Sentencia::Intentar {
                cuerpo,
                variable_error,
                capturar,
                ..
            } => {
                sombras.push(HashSet::new());
                renombrar_sentencias_modulo(cuerpo, prefijo, exp, sombras, false);
                sombras.pop();
                let mut ambito = HashSet::new();
                ambito.insert(variable_error.clone());
                sombras.push(ambito);
                renombrar_sentencias_modulo(capturar, prefijo, exp, sombras, false);
                sombras.pop();
            }
            Sentencia::Romper { .. } | Sentencia::Continuar { .. } => {}
            Sentencia::Expresion { expr, .. } => {
                renombrar_expr_modulo(expr, prefijo, exp, sombras);
            }
        }
    }
}

fn renombrar_expr_modulo(
    expr: &mut Expr,
    prefijo: &str,
    exp: &ExportacionesModulo,
    sombras: &[HashSet<String>],
) {
    match expr {
        Expr::Entero(_, _) | Expr::Decimal(_, _) | Expr::Booleano(_, _) | Expr::Texto(_, _) => {}
        Expr::TextoInterpolado(segs, _) => {
            for seg in segs.iter_mut() {
                if let SegmentoTexto::Expresion(e) = seg {
                    renombrar_expr_modulo(e, prefijo, exp, sombras);
                }
            }
        }
        Expr::Variable(nom, _) => {
            if !esta_sombreado(nom, sombras)
                && (exp.variables.contains(nom.as_str()) || exp.funciones.contains(nom.as_str()))
            {
                *nom = calificar_simbolo(prefijo, nom);
            }
        }
        Expr::Lista(elems, _) => {
            for e in elems.iter_mut() {
                renombrar_expr_modulo(e, prefijo, exp, sombras);
            }
        }
        Expr::Mapa(pares, _) => {
            for (k, v) in pares.iter_mut() {
                renombrar_expr_modulo(k, prefijo, exp, sombras);
                renombrar_expr_modulo(v, prefijo, exp, sombras);
            }
        }
        Expr::CrearEstructura { nombre, campos, .. } => {
            if exp.estructuras.contains(nombre.as_str()) {
                *nombre = calificar_simbolo(prefijo, nombre);
            }
            for (_, v) in campos.iter_mut() {
                renombrar_expr_modulo(v, prefijo, exp, sombras);
            }
        }
        Expr::Indice {
            objetivo, indice, ..
        } => {
            renombrar_expr_modulo(objetivo, prefijo, exp, sombras);
            renombrar_expr_modulo(indice, prefijo, exp, sombras);
        }
        Expr::Campo { objetivo, .. } => {
            renombrar_expr_modulo(objetivo, prefijo, exp, sombras);
        }
        Expr::Binaria { izq, der, .. } => {
            renombrar_expr_modulo(izq, prefijo, exp, sombras);
            renombrar_expr_modulo(der, prefijo, exp, sombras);
        }
        Expr::Unaria { expr, .. } => {
            renombrar_expr_modulo(expr, prefijo, exp, sombras);
        }
        Expr::Llamada {
            nombre, argumentos, ..
        } => {
            if exp.funciones.contains(nombre.as_str()) {
                *nombre = calificar_simbolo(prefijo, nombre);
            }
            for a in argumentos.iter_mut() {
                renombrar_expr_modulo(a, prefijo, exp, sombras);
            }
        }
        Expr::LlamadaMetodo {
            objetivo,
            argumentos,
            ..
        } => {
            renombrar_expr_modulo(objetivo, prefijo, exp, sombras);
            for a in argumentos.iter_mut() {
                renombrar_expr_modulo(a, prefijo, exp, sombras);
            }
        }
    }
}

fn resolver_tipo_alias(
    tipo: &mut Tipo,
    alias_locales: &HashMap<String, (String, ExportacionesModulo)>,
    linea: usize,
    archivo_actual: Option<&str>,
    codigo: &str,
) -> Result<(), ErrorCarga> {
    match tipo {
        Tipo::Lista(inner) | Tipo::Mapa(inner) => {
            resolver_tipo_alias(inner, alias_locales, linea, archivo_actual, codigo)
        }
        Tipo::Estructura(nom) => {
            if let Some((al, est)) = nom.split_once('.') {
                let Some((prefijo, exp)) = alias_locales.get(al) else {
                    return Err(ErrorCarga {
                        mensaje: format!(
                            "Línea {}: el alias de módulo '{}' no ha sido importado",
                            linea, al
                        ),
                        archivo: archivo_actual.map(|s| s.to_string()),
                        fuente: Some(codigo.to_string()),
                    });
                };
                if !exp.estructuras.contains(est) {
                    return Err(ErrorCarga {
                        mensaje: format!(
                            "Línea {}: el módulo '{}' no exporta la estructura '{}'",
                            linea, al, est
                        ),
                        archivo: archivo_actual.map(|s| s.to_string()),
                        fuente: Some(codigo.to_string()),
                    });
                }
                *nom = calificar_simbolo(prefijo, est);
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn resolver_alias_en_sentencias(
    sentencias: &mut [Sentencia],
    alias_locales: &HashMap<String, (String, ExportacionesModulo)>,
    sombras: &mut Vec<HashSet<String>>,
    archivo_actual: Option<&str>,
    codigo: &str,
) -> Result<(), ErrorCarga> {
    for s in sentencias.iter_mut() {
        match s {
            Sentencia::Pide { .. } | Sentencia::Importar { .. } => {}
            Sentencia::Estructura {
                campos,
                metodos,
                linea,
                ..
            } => {
                for c in campos.iter_mut() {
                    resolver_tipo_alias(
                        &mut c.tipo,
                        alias_locales,
                        *linea,
                        archivo_actual,
                        codigo,
                    )?;
                }
                for m in metodos.iter_mut() {
                    let mut ambito = HashSet::new();
                    for p in m.parametros.iter_mut() {
                        resolver_tipo_alias(
                            &mut p.tipo,
                            alias_locales,
                            m.linea,
                            archivo_actual,
                            codigo,
                        )?;
                        ambito.insert(p.nombre.clone());
                    }
                    if let Some(tr) = &mut m.tipo_retorno {
                        resolver_tipo_alias(tr, alias_locales, m.linea, archivo_actual, codigo)?;
                    }
                    sombras.push(ambito);
                    resolver_alias_en_sentencias(
                        &mut m.cuerpo,
                        alias_locales,
                        sombras,
                        archivo_actual,
                        codigo,
                    )?;
                    sombras.pop();
                }
            }
            Sentencia::Funcion {
                parametros,
                tipo_retorno,
                cuerpo,
                linea,
                ..
            } => {
                let mut ambito = HashSet::new();
                for p in parametros.iter_mut() {
                    resolver_tipo_alias(
                        &mut p.tipo,
                        alias_locales,
                        *linea,
                        archivo_actual,
                        codigo,
                    )?;
                    ambito.insert(p.nombre.clone());
                }
                if let Some(tr) = tipo_retorno {
                    resolver_tipo_alias(tr, alias_locales, *linea, archivo_actual, codigo)?;
                }
                sombras.push(ambito);
                resolver_alias_en_sentencias(
                    cuerpo,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
            }
            Sentencia::Declaracion {
                nombre,
                tipo,
                valor,
                linea,
                ..
            } => {
                if let Some(t) = tipo {
                    resolver_tipo_alias(t, alias_locales, *linea, archivo_actual, codigo)?;
                }
                resolver_alias_en_expr(valor, alias_locales, sombras, archivo_actual, codigo)?;
                if let Some(top) = sombras.last_mut() {
                    top.insert(nombre.clone());
                }
            }
            Sentencia::Asignacion { valor, .. } => {
                resolver_alias_en_expr(valor, alias_locales, sombras, archivo_actual, codigo)?;
            }
            Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor,
                linea,
            } => {
                for acc in accesos.iter_mut() {
                    if let Acceso::Indice(idx, _) = acc {
                        resolver_alias_en_expr(
                            idx,
                            alias_locales,
                            sombras,
                            archivo_actual,
                            codigo,
                        )?;
                    }
                }
                resolver_alias_en_expr(valor, alias_locales, sombras, archivo_actual, codigo)?;
                if !esta_sombreado(nombre, sombras) {
                    if let Some((prefijo, exp)) = alias_locales.get(nombre.as_str()) {
                        if let Some(Acceso::Campo(campo, _)) = accesos.first().cloned() {
                            if !exp.variables.contains(&campo) {
                                return Err(ErrorCarga {
                                    mensaje: format!(
                                        "Línea {}: el módulo '{}' no exporta la variable '{}'",
                                        linea, nombre, campo
                                    ),
                                    archivo: archivo_actual.map(|s| s.to_string()),
                                    fuente: Some(codigo.to_string()),
                                });
                            }
                            let calificado = calificar_simbolo(prefijo, &campo);
                            if accesos.len() == 1 {
                                let val = valor.clone();
                                let l = *linea;
                                *s = Sentencia::Asignacion {
                                    nombre: calificado,
                                    valor: val,
                                    linea: l,
                                };
                            } else {
                                *nombre = calificado;
                                accesos.remove(0);
                            }
                        }
                    }
                }
            }
            Sentencia::Muestra { valor, .. } | Sentencia::Lanzar { mensaje: valor, .. } => {
                resolver_alias_en_expr(valor, alias_locales, sombras, archivo_actual, codigo)?;
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                ..
            } => {
                resolver_alias_en_expr(condicion, alias_locales, sombras, archivo_actual, codigo)?;
                sombras.push(HashSet::new());
                resolver_alias_en_sentencias(
                    bloque_si,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
                for (c, b) in ramas_sino_si.iter_mut() {
                    resolver_alias_en_expr(c, alias_locales, sombras, archivo_actual, codigo)?;
                    sombras.push(HashSet::new());
                    resolver_alias_en_sentencias(
                        b,
                        alias_locales,
                        sombras,
                        archivo_actual,
                        codigo,
                    )?;
                    sombras.pop();
                }
                if let Some(b) = bloque_sino {
                    sombras.push(HashSet::new());
                    resolver_alias_en_sentencias(
                        b,
                        alias_locales,
                        sombras,
                        archivo_actual,
                        codigo,
                    )?;
                    sombras.pop();
                }
            }
            Sentencia::Coincidir {
                valor,
                ramas,
                defecto,
                ..
            } => {
                resolver_alias_en_expr(valor, alias_locales, sombras, archivo_actual, codigo)?;
                for (pats, b) in ramas.iter_mut() {
                    for p in pats.iter_mut() {
                        resolver_alias_en_expr(p, alias_locales, sombras, archivo_actual, codigo)?;
                    }
                    sombras.push(HashSet::new());
                    resolver_alias_en_sentencias(
                        b,
                        alias_locales,
                        sombras,
                        archivo_actual,
                        codigo,
                    )?;
                    sombras.pop();
                }
                if let Some(b) = defecto {
                    sombras.push(HashSet::new());
                    resolver_alias_en_sentencias(
                        b,
                        alias_locales,
                        sombras,
                        archivo_actual,
                        codigo,
                    )?;
                    sombras.pop();
                }
            }
            Sentencia::Mientras {
                condicion, cuerpo, ..
            } => {
                resolver_alias_en_expr(condicion, alias_locales, sombras, archivo_actual, codigo)?;
                sombras.push(HashSet::new());
                resolver_alias_en_sentencias(
                    cuerpo,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
            }
            Sentencia::ParaRango {
                variable,
                inicio,
                fin,
                cuerpo,
                ..
            } => {
                resolver_alias_en_expr(inicio, alias_locales, sombras, archivo_actual, codigo)?;
                resolver_alias_en_expr(fin, alias_locales, sombras, archivo_actual, codigo)?;
                let mut ambito = HashSet::new();
                ambito.insert(variable.clone());
                sombras.push(ambito);
                resolver_alias_en_sentencias(
                    cuerpo,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
            }
            Sentencia::ParaLista {
                variable,
                iterable,
                cuerpo,
                ..
            } => {
                resolver_alias_en_expr(iterable, alias_locales, sombras, archivo_actual, codigo)?;
                let mut ambito = HashSet::new();
                ambito.insert(variable.clone());
                sombras.push(ambito);
                resolver_alias_en_sentencias(
                    cuerpo,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
            }
            Sentencia::Retorna { valor, .. } => {
                if let Some(e) = valor {
                    resolver_alias_en_expr(e, alias_locales, sombras, archivo_actual, codigo)?;
                }
            }
            Sentencia::Intentar {
                cuerpo,
                variable_error,
                capturar,
                ..
            } => {
                sombras.push(HashSet::new());
                resolver_alias_en_sentencias(
                    cuerpo,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
                let mut ambito = HashSet::new();
                ambito.insert(variable_error.clone());
                sombras.push(ambito);
                resolver_alias_en_sentencias(
                    capturar,
                    alias_locales,
                    sombras,
                    archivo_actual,
                    codigo,
                )?;
                sombras.pop();
            }
            Sentencia::Romper { .. } | Sentencia::Continuar { .. } => {}
            Sentencia::Expresion { expr, .. } => {
                resolver_alias_en_expr(expr, alias_locales, sombras, archivo_actual, codigo)?;
            }
        }
    }
    Ok(())
}

fn resolver_alias_en_expr(
    expr: &mut Expr,
    alias_locales: &HashMap<String, (String, ExportacionesModulo)>,
    sombras: &[HashSet<String>],
    archivo_actual: Option<&str>,
    codigo: &str,
) -> Result<(), ErrorCarga> {
    match expr {
        Expr::Entero(_, _)
        | Expr::Decimal(_, _)
        | Expr::Booleano(_, _)
        | Expr::Texto(_, _)
        | Expr::Variable(_, _) => Ok(()),
        Expr::TextoInterpolado(segs, _) => {
            for seg in segs.iter_mut() {
                if let SegmentoTexto::Expresion(e) = seg {
                    resolver_alias_en_expr(e, alias_locales, sombras, archivo_actual, codigo)?;
                }
            }
            Ok(())
        }
        Expr::Lista(elems, _) => {
            for e in elems.iter_mut() {
                resolver_alias_en_expr(e, alias_locales, sombras, archivo_actual, codigo)?;
            }
            Ok(())
        }
        Expr::Mapa(pares, _) => {
            for (k, v) in pares.iter_mut() {
                resolver_alias_en_expr(k, alias_locales, sombras, archivo_actual, codigo)?;
                resolver_alias_en_expr(v, alias_locales, sombras, archivo_actual, codigo)?;
            }
            Ok(())
        }
        Expr::CrearEstructura {
            nombre,
            campos,
            linea,
        } => {
            if let Some((al, est)) = nombre.split_once('.') {
                let Some((prefijo, exp)) = alias_locales.get(al) else {
                    return Err(ErrorCarga {
                        mensaje: format!(
                            "Línea {}: el alias de módulo '{}' no ha sido importado",
                            linea, al
                        ),
                        archivo: archivo_actual.map(|s| s.to_string()),
                        fuente: Some(codigo.to_string()),
                    });
                };
                if !exp.estructuras.contains(est) {
                    return Err(ErrorCarga {
                        mensaje: format!(
                            "Línea {}: el módulo '{}' no exporta la estructura '{}'",
                            linea, al, est
                        ),
                        archivo: archivo_actual.map(|s| s.to_string()),
                        fuente: Some(codigo.to_string()),
                    });
                }
                *nombre = calificar_simbolo(prefijo, est);
            }
            for (_, v) in campos.iter_mut() {
                resolver_alias_en_expr(v, alias_locales, sombras, archivo_actual, codigo)?;
            }
            Ok(())
        }
        Expr::Indice {
            objetivo, indice, ..
        } => {
            resolver_alias_en_expr(objetivo, alias_locales, sombras, archivo_actual, codigo)?;
            resolver_alias_en_expr(indice, alias_locales, sombras, archivo_actual, codigo)
        }
        Expr::Campo {
            objetivo,
            campo,
            linea,
        } => {
            if let Expr::Variable(al, _) = objetivo.as_ref() {
                if !esta_sombreado(al, sombras) {
                    if let Some((prefijo, exp)) = alias_locales.get(al.as_str()) {
                        let c = campo.clone();
                        let l = *linea;
                        if exp.variables.contains(&c) || exp.funciones.contains(&c) {
                            *expr = Expr::Variable(calificar_simbolo(prefijo, &c), l);
                            return Ok(());
                        }
                        return Err(ErrorCarga {
                            mensaje: format!("Línea {}: el módulo '{}' no exporta '{}'", l, al, c),
                            archivo: archivo_actual.map(|s| s.to_string()),
                            fuente: Some(codigo.to_string()),
                        });
                    }
                }
            }
            resolver_alias_en_expr(objetivo, alias_locales, sombras, archivo_actual, codigo)
        }
        Expr::Binaria { izq, der, .. } => {
            resolver_alias_en_expr(izq, alias_locales, sombras, archivo_actual, codigo)?;
            resolver_alias_en_expr(der, alias_locales, sombras, archivo_actual, codigo)
        }
        Expr::Unaria { expr: sub, .. } => {
            resolver_alias_en_expr(sub, alias_locales, sombras, archivo_actual, codigo)
        }
        Expr::Llamada { argumentos, .. } => {
            for a in argumentos.iter_mut() {
                resolver_alias_en_expr(a, alias_locales, sombras, archivo_actual, codigo)?;
            }
            Ok(())
        }
        Expr::LlamadaMetodo {
            objetivo,
            metodo,
            argumentos,
            linea,
        } => {
            for a in argumentos.iter_mut() {
                resolver_alias_en_expr(a, alias_locales, sombras, archivo_actual, codigo)?;
            }
            if let Expr::Variable(al, _) = objetivo.as_ref() {
                if !esta_sombreado(al, sombras) {
                    if let Some((prefijo, exp)) = alias_locales.get(al.as_str()) {
                        let m = metodo.clone();
                        let l = *linea;
                        if !exp.funciones.contains(&m) {
                            return Err(ErrorCarga {
                                mensaje: format!(
                                    "Línea {}: el módulo '{}' no exporta la función '{}'",
                                    l, al, m
                                ),
                                archivo: archivo_actual.map(|s| s.to_string()),
                                fuente: Some(codigo.to_string()),
                            });
                        }
                        let args = std::mem::take(argumentos);
                        *expr = Expr::Llamada {
                            nombre: calificar_simbolo(prefijo, &m),
                            argumentos: args,
                            linea: l,
                        };
                        return Ok(());
                    }
                }
            }
            resolver_alias_en_expr(objetivo, alias_locales, sombras, archivo_actual, codigo)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifiesto;

    #[test]
    fn test_v500_audit_dep_aislamiento_transitivo_y_escape_fuera_de_raiz() {
        let base = std::env::temp_dir().join(format!("lux_v500_audit_deps_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proyecto = base.join("proyecto");
        let libs = proyecto.join("libs");
        let sub = libs.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(proyecto.join(".lux_cache")).unwrap();

        let externo = base.join("secreto_externo.lux");
        fs::write(&externo, "funcion f() -> entero { retorna 7 }\n").unwrap();

        // 1. Dependencia acotada (permisos = []) que importa "../privilegiado.lux" con pide entorno
        let priv_path = libs.join("privilegiado.lux");
        fs::write(
            &priv_path,
            "pide entorno\nfuncion leer_dep() -> texto { retorna var_entorno(\"SECRET\") }\n",
        )
        .unwrap();
        let dep_transitiva = sub.join("dep_priv.lux");
        fs::write(
            &dep_transitiva,
            "importar \"../privilegiado.lux\"\nfuncion ok() -> entero { retorna 1 }\n",
        )
        .unwrap();

        // 2. Dependencia acotada que intenta escapar de raíz vía "../"
        let dep_escape = libs.join("dep_escape.lux");
        fs::write(
            &dep_escape,
            "importar \"../../secreto_externo.lux\"\nfuncion ok() -> entero { retorna 2 }\n",
        )
        .unwrap();

        // 3. Symlink en .lux_cache apuntando fuera de la raíz:
        //    (a) antes de resolver manifiesto -> rechazado en resolver_dependencias_manifiesto
        //    (b) después de resolver manifiesto (TOCTOU) -> rechazado en cargador
        let link_cache = proyecto.join(".lux_cache/remota_symlink.lux");

        let toml = r#"
[proyecto]
nombre = "audit-deps"
version = "0.1.0"
entrada = "main.lux"

[dependencias.trans]
ruta = "libs/sub/dep_priv.lux"
permisos = []

[dependencias.escape]
ruta = "libs/dep_escape.lux"
permisos = []

[dependencias.remota_symlink]
url = "https://example.invalid/mod.lux"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
permisos = []
"#;
        let man = manifiesto::parsear_manifiesto(toml).expect("debe parsear lux.toml");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&externo, &link_cache).unwrap();
            let err_res =
                manifiesto::resolver_dependencias_manifiesto(&man, &proyecto).unwrap_err();
            assert!(
                err_res.contains("escapa fuera de la raíz"),
                "debe bloquear symlink previo en .lux_cache: {}",
                err_res
            );
            let _ = fs::remove_file(&link_cache);
        }

        let deps =
            manifiesto::resolver_dependencias_manifiesto(&man, &proyecto).expect("resolver deps");

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&externo, &link_cache).unwrap();
        }

        let main_trans = proyecto.join("main_trans.lux");
        fs::write(
            &main_trans,
            "pide entorno\nimportar \"@trans\"\nsea x = ok()\n",
        )
        .unwrap();
        let err_trans =
            match cargar_desde_archivo_con_dependencias(main_trans.to_str().unwrap(), &deps) {
                Ok(_) => panic!("debe bloquear permiso en importación transitiva"),
                Err(e) => e.mensaje,
            };
        assert!(
            err_trans.contains("Permiso denegado en dependencia 'trans'")
                && err_trans.contains("entorno"),
            "error inesperado: {}",
            err_trans
        );

        let main_esc = proyecto.join("main_esc.lux");
        fs::write(&main_esc, "importar \"@escape\"\nsea x = ok()\n").unwrap();
        let err_esc = match cargar_desde_archivo_con_dependencias(main_esc.to_str().unwrap(), &deps)
        {
            Ok(_) => panic!("debe bloquear escape ../ fuera de raíz"),
            Err(e) => e.mensaje,
        };
        assert!(
            err_esc.contains("Escape de sandbox bloqueado"),
            "error inesperado: {}",
            err_esc
        );

        #[cfg(unix)]
        {
            let main_sym = proyecto.join("main_sym.lux");
            fs::write(&main_sym, "importar \"@remota_symlink\"\nsea x = f()\n").unwrap();
            let err_sym =
                match cargar_desde_archivo_con_dependencias(main_sym.to_str().unwrap(), &deps) {
                    Ok(_) => panic!("debe bloquear symlink en .lux_cache fuera de raíz"),
                    Err(e) => e.mensaje,
                };
            assert!(
                err_sym.contains("Escape de sandbox bloqueado"),
                "error inesperado: {}",
                err_sym
            );
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn importar_con_alias_evita_colisiones_y_soporta_estructuras_y_constantes() {
        let base = std::env::temp_dir().join(format!("lux_alias_mod_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        fs::write(
            base.join("a.lux"),
            r#"
fijo BASE = 10
estructura Punto {
    x: entero,
    funcion valor() -> entero {
        retorna yo.x + BASE
    }
}
funcion calcular(n: entero) -> entero {
    retorna n + BASE
}
"#,
        )
        .unwrap();

        fs::write(
            base.join("b.lux"),
            r#"
fijo BASE = 100
estructura Punto {
    x: entero,
    funcion valor() -> entero {
        retorna yo.x + BASE
    }
}
funcion calcular(n: entero) -> entero {
    retorna n * BASE
}
"#,
        )
        .unwrap();

        let main_path = base.join("main.lux");
        fs::write(
            &main_path,
            r#"
pide consola
importar "a.lux" como mod_a
importar "b.lux" como mod_b

sea pa: mod_a.Punto = mod_a.Punto { x: 5 }
sea pb: mod_b.Punto = mod_b.Punto { x: 5 }
sea total = mod_a.calcular(2) + mod_b.calcular(2) + pa.valor() + pb.valor() + mod_a.BASE + mod_b.BASE
muestra total
"#,
        )
        .unwrap();

        let prog = cargar_desde_archivo(main_path.to_str().unwrap())
            .expect("debe cargar ambos módulos con alias sin colisión");
        verificador::verificar(&prog).expect("debe verificar sin colisiones");
        let _ = fs::remove_dir_all(&base);
    }
}
