use crate::{ast, cargador, codegen, diagnostico, ejecutor, formateador, verificador};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone)]
#[derive(Default)]
pub struct ConfigProbar {
    pub filtro: Option<String>,
    pub grabar_fallos: bool,
    pub limites: ejecutor::LimitesEjecucion,
}


#[derive(Debug, Clone)]
pub struct ResultadoPrueba {
    pub archivo: String,
    pub nombre: String,
    pub ok: bool,
    pub error: Option<String>,
    pub duracion_ms: u128,
    pub grabacion_fallo: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ResumenPruebas {
    pub resultados: Vec<ResultadoPrueba>,
    pub aprobadas: usize,
    pub fallidas: usize,
    pub duracion_total_ms: u128,
}

/// Descubre un archivo `.lux` específico o todos los archivos de prueba en un directorio.
pub fn recolectar_archivos_prueba(ruta: &Path) -> Result<Vec<PathBuf>, String> {
    if !ruta.exists() {
        return Err(format!("No existe la ruta '{}'", ruta.display()));
    }
    if ruta.is_file() {
        return Ok(vec![ruta.to_path_buf()]);
    }
    let todos = formateador::recolectar_archivos_lux(ruta)?;
    let mut seleccionados = Vec::new();
    for archivo in todos {
        let nombre = archivo
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let es_nombre_prueba = nombre.ends_with("_prueba.lux")
            || nombre.ends_with("_test.lux")
            || nombre.starts_with("prueba_");
        if es_nombre_prueba {
            seleccionados.push(archivo);
            continue;
        }
        if let Ok(contenido) = fs::read_to_string(&archivo) {
            if contenido.contains("funcion prueba_") {
                seleccionados.push(archivo);
            }
        }
    }
    Ok(seleccionados)
}

/// Extrae todas las funciones `funcion prueba_*()` del AST.
pub fn extraer_nombres_pruebas(programa: &ast::Programa) -> Result<Vec<(String, usize)>, String> {
    let mut pruebas = Vec::new();
    for sent in &programa.sentencias {
        if let ast::Sentencia::Funcion {
            nombre,
            parametros,
            linea,
            ..
        } = sent
        {
            if nombre.starts_with("prueba_") {
                if !parametros.is_empty() {
                    return Err(format!(
                        "Línea {}: la prueba '{}' no debe recibir parámetros",
                        linea, nombre
                    ));
                }
                pruebas.push((nombre.clone(), *linea));
            }
        }
    }
    Ok(pruebas)
}

fn ejecutar_pruebas_programa(
    etiqueta_archivo: &str,
    ruta_disco: Option<&Path>,
    fuente: Option<&str>,
    programa: &ast::Programa,
    cfg: &ConfigProbar,
) -> Result<Vec<ResultadoPrueba>, String> {
    let pruebas = extraer_nombres_pruebas(programa)?;
    let mut resultados = Vec::new();

    for (nombre, linea) in pruebas {
        if let Some(ref f) = cfg.filtro {
            if !nombre.contains(f.as_str()) {
                continue;
            }
        }

        let mut sentencias = programa.sentencias.clone();
        sentencias.push(ast::Sentencia::Expresion {
            expr: ast::Expr::Llamada {
                nombre: nombre.clone(),
                argumentos: Vec::new(),
                linea,
            },
            linea,
        });
        let prog_aislado = ast::Programa { sentencias };

        let t0 = Instant::now();
        let caps = match verificador::verificar(&prog_aislado) {
            Ok(c) => c,
            Err(e) => {
                let err_fmt =
                    diagnostico::formatear_error_cli(&e, Some(etiqueta_archivo), fuente, false);
                resultados.push(ResultadoPrueba {
                    archivo: etiqueta_archivo.to_string(),
                    nombre,
                    ok: false,
                    error: Some(err_fmt),
                    duracion_ms: t0.elapsed().as_millis(),
                    grabacion_fallo: None,
                });
                continue;
            }
        };

        let wasm_bytes = match codegen::compilar(&prog_aislado, &caps) {
            Ok(w) => w,
            Err(e) => {
                resultados.push(ResultadoPrueba {
                    archivo: etiqueta_archivo.to_string(),
                    nombre,
                    ok: false,
                    error: Some(e),
                    duracion_ms: t0.elapsed().as_millis(),
                    grabacion_fallo: None,
                });
                continue;
            }
        };

        let id_prog = format!("{}::{}", etiqueta_archivo, nombre);
        match ejecutor::ejecutar_wasm_grabando(
            &id_prog,
            &wasm_bytes,
            &caps,
            Vec::new(),
            cfg.limites,
            true,
        ) {
            Ok(grab) => {
                let duracion_ms = t0.elapsed().as_millis();
                if let Some(err) = grab.error_final.clone() {
                    let mut grabacion_fallo = None;
                    if cfg.grabar_fallos {
                        let ruta_rec = if let Some(p) = ruta_disco {
                            let dir = p.parent().unwrap_or_else(|| Path::new("."));
                            let stem = p
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("prueba");
                            dir.join(format!("{}.{}.fallo.luxrec", stem, nombre))
                        } else {
                            PathBuf::from(format!("{}.fallo.luxrec", nombre))
                        };
                        if grab.guardar_archivo(&ruta_rec).is_ok() {
                            grabacion_fallo = Some(ruta_rec);
                        }
                    }
                    resultados.push(ResultadoPrueba {
                        archivo: etiqueta_archivo.to_string(),
                        nombre,
                        ok: false,
                        error: Some(err),
                        duracion_ms,
                        grabacion_fallo,
                    });
                } else {
                    resultados.push(ResultadoPrueba {
                        archivo: etiqueta_archivo.to_string(),
                        nombre,
                        ok: true,
                        error: None,
                        duracion_ms,
                        grabacion_fallo: None,
                    });
                }
            }
            Err(e) => {
                resultados.push(ResultadoPrueba {
                    archivo: etiqueta_archivo.to_string(),
                    nombre,
                    ok: false,
                    error: Some(e),
                    duracion_ms: t0.elapsed().as_millis(),
                    grabacion_fallo: None,
                });
            }
        }
    }

    Ok(resultados)
}

#[allow(dead_code)]
pub fn ejecutar_pruebas_en_codigo(
    etiqueta: &str,
    codigo: &str,
    cfg: &ConfigProbar,
) -> Result<ResumenPruebas, String> {
    let inicio = Instant::now();
    let programa = cargador::cargar_desde_codigo(codigo, None)
        .map_err(|e| diagnostico::formatear_error_cli(&e, Some(etiqueta), Some(codigo), false))?;
    let resultados = ejecutar_pruebas_programa(etiqueta, None, Some(codigo), &programa, cfg)?;
    let aprobadas = resultados.iter().filter(|r| r.ok).count();
    let fallidas = resultados.len() - aprobadas;
    Ok(ResumenPruebas {
        resultados,
        aprobadas,
        fallidas,
        duracion_total_ms: inicio.elapsed().as_millis(),
    })
}

pub fn ejecutar_pruebas_en_ruta(ruta: &Path, cfg: &ConfigProbar) -> Result<ResumenPruebas, String> {
    let inicio = Instant::now();
    let archivos = recolectar_archivos_prueba(ruta)?;
    if archivos.is_empty() {
        return Err(format!(
            "No se encontraron archivos de prueba (.lux con 'funcion prueba_*') en '{}'",
            ruta.display()
        ));
    }

    let mut todos = Vec::new();
    for archivo in &archivos {
        let ruta_str = archivo.to_string_lossy().to_string();
        let cargado = cargador::cargar_desde_archivo_detallado(&ruta_str).map_err(|e| {
            diagnostico::formatear_error_cli(
                &e.mensaje,
                e.archivo.as_deref().or(Some(&ruta_str)),
                e.fuente.as_deref(),
                false,
            )
        })?;
        let res = ejecutar_pruebas_programa(
            &ruta_str,
            Some(archivo),
            Some(&cargado.fuente_raiz),
            &cargado.programa,
            cfg,
        )?;
        todos.extend(res);
    }

    let aprobadas = todos.iter().filter(|r| r.ok).count();
    let fallidas = todos.len() - aprobadas;
    Ok(ResumenPruebas {
        resultados: todos,
        aprobadas,
        fallidas,
        duracion_total_ms: inicio.elapsed().as_millis(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_v25_afirmar_y_aislamiento_de_pruebas() {
        let codigo = r#"
pide consola
pide estado

funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}

funcion prueba_aritmetica() {
    afirmar(sumar(2, 3) == 5, "la suma debe dar 5")
    afirmar_igual(sumar(10, 20), 30)
    afirmar_igual("lux", "lux")
    afirmar_igual(verdadero, verdadero)
    afirmar_igual(1.5, 1.5)
}

funcion prueba_aislamiento_1() {
    afirmar(no estado_existe("clave"), "estado debía iniciar limpio")
    estado_guardar("clave", "uno")
    afirmar_igual(estado_leer("clave"), "uno")
}

funcion prueba_aislamiento_2() {
    // Cada prueba corre en una instancia WASM aislada
    afirmar(no estado_existe("clave"), "no debía filtrarse estado de otra prueba")
}

funcion prueba_captura_error() {
    sea atrapado = falso
    intentar {
        afirmar_igual(1, 2)
    } capturar e {
        atrapado = contiene_texto(e, "actual='1'") y contiene_texto(e, "esperado='2'")
    }
    afirmar(atrapado, "afirmar_igual debía poder capturarse con intentar/capturar")
}

funcion prueba_que_falla() {
    afirmar_igual("azul", "rojo")
}
"#;

        let resumen = ejecutar_pruebas_en_codigo("suite.lux", codigo, &ConfigProbar::default())
            .expect("ejecutar suite");
        assert_eq!(resumen.aprobadas, 4);
        assert_eq!(resumen.fallidas, 1);

        let fallo = resumen.resultados.iter().find(|r| !r.ok).unwrap();
        assert_eq!(fallo.nombre, "prueba_que_falla");
        let msg = fallo.error.as_deref().unwrap_or("");
        assert!(msg.contains("actual='azul'") && msg.contains("esperado='rojo'"), "msg: {}", msg);

        // Validar filtro
        let cfg_filtro = ConfigProbar {
            filtro: Some("aislamiento".to_string()),
            ..ConfigProbar::default()
        };
        let filtrado = ejecutar_pruebas_en_codigo("suite.lux", codigo, &cfg_filtro)
            .expect("ejecutar suite filtrada");
        assert_eq!(filtrado.resultados.len(), 2);
        assert_eq!(filtrado.aprobadas, 2);
        assert_eq!(filtrado.fallidas, 0);
    }

    #[test]
    fn test_v25_probar_archivo_y_grabar_fallo_luxrec() {
        let dir = std::env::temp_dir().join(format!(
            "lux_test_v25_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        let archivo = dir.join("calc_prueba.lux");
        fs::write(
            &archivo,
            "funcion prueba_ok() {\n    afirmar(verdadero)\n}\nfuncion prueba_rota() {\n    afirmar(falso, \"boom_test\")\n}\n",
        )
        .unwrap();

        let cfg = ConfigProbar {
            grabar_fallos: true,
            ..ConfigProbar::default()
        };
        let res = ejecutar_pruebas_en_ruta(&dir, &cfg).expect("ejecutar en dir");
        assert_eq!(res.aprobadas, 1);
        assert_eq!(res.fallidas, 1);

        let fallo = res.resultados.iter().find(|r| !r.ok).unwrap();
        let rec = fallo
            .grabacion_fallo
            .as_ref()
            .expect("debía guardar archivo .luxrec del fallo");
        assert!(rec.exists());
        let grab = crate::caja_negra::GrabacionCajaNegra::cargar_archivo(rec)
            .expect("el .luxrec generado debía ser válido");
        assert!(grab
            .error_final
            .as_deref()
            .unwrap_or("")
            .contains("boom_test"));

        let _ = fs::remove_dir_all(&dir);
    }
}
