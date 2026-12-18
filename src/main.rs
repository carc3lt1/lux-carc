mod ast;
mod bd;
mod boveda;
mod boveda_remota;
mod cache;
mod caja_negra;
mod capsula;
mod cargador;
mod codegen;
mod colas;
mod cripto;
mod cronos;
mod diagnostico;
#[cfg(feature = "diccionario")]
mod diccionario;
mod docker;
mod edge;
mod ejecutor;
mod empaquetar;
mod enjambre;
mod enrutador;
mod firewall;
mod formateador;
#[cfg(test)]
mod fuzz_parsers;
mod herramientas;
mod kernel;
mod lsp;
mod luxnet;
mod lxp;
mod manifiesto;
mod mqtt;
mod observabilidad;
mod optimizador;
mod parser;
mod plantillas;
mod probador;
mod puente;
mod red;
mod relay;
mod repl;
mod runtime;
mod runtime_json;
mod runtime_mapa;
mod runtime_texto;
mod sanar;
mod sandbox_fs;
mod espectro;
mod sello;
mod servicio;
mod sidecar;
mod verificador;
mod vigilar;
mod vnc;
mod workers;

use std::env;
use std::fs;
use std::process;

fn main() {
    match ejecutar_si_embebido() {
        Ok(true) => return,
        Ok(false) => {}
        Err(e) => {
            diagnostico::imprimir_error_stderr(&e);
            process::exit(1);
        }
    }
    if let Err(e) = ejecutar_cli() {
        diagnostico::imprimir_error_stderr(&e);
        process::exit(1);
    }
}

fn validar_caps_binario_autonomo(
    ruta_desc: &str,
    wasm_bytes: &[u8],
    caps: &ast::Capacidades,
) -> Result<(), String> {
    let rep = inspeccionar_wasm(wasm_bytes)?;
    if !rep.inconsistencias_permisos.is_empty() {
        return Err(format!(
            "Inconsistencia/manipulación de capacidades detectada en binario autónomo '{}': {}",
            ruta_desc,
            rep.inconsistencias_permisos.join("; ")
        ));
    }
    let caps_wasm = permisos_a_capacidades(rep.permisos_lux.as_deref());
    if let Err(violaciones) = caps.es_subconjunto_de(&caps_wasm) {
        return Err(format!(
            "Manipulación de capacidades detectada en binario autónomo '{}': {}",
            ruta_desc,
            violaciones.join("; ")
        ));
    }
    Ok(())
}

fn ejecutar_si_embebido() -> Result<bool, String> {
    let Ok(exe_raw) = env::current_exe() else {
        return Ok(false);
    };
    let exe = fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
    let Some((wasm_bytes, caps)) = empaquetar::detectar_payload_embebido(&exe)? else {
        return Ok(false);
    };
    validar_caps_binario_autonomo(&exe.display().to_string(), &wasm_bytes, &caps)?;
    let prog_args: Vec<String> = env::args().skip(1).collect();
    let limites = ejecutor::LimitesEjecucion::desde_entorno();
    ejecutor::ejecutar_wasm_con_limites(&wasm_bytes, &caps, prog_args, limites)?;
    Ok(true)
}

pub(crate) fn compilar_fuente(codigo: &str) -> Result<(Vec<u8>, ast::Capacidades), String> {
    let programa = cargador::cargar_desde_codigo(codigo, None)
        .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(codigo), false))?;
    let caps = verificador::verificar(&programa)
        .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(codigo), false))?;
    let wasm_bytes = codegen::compilar(&programa, &caps)?;
    Ok((wasm_bytes, caps))
}

pub(crate) fn compilar_desde_archivo(ruta: &str) -> Result<(Vec<u8>, ast::Capacidades), String> {
    let (wasm_bytes, caps, _) =
        compilar_desde_archivo_con_target(ruta, codegen::TargetCompilacion::Wasm)?;
    Ok((wasm_bytes, caps))
}

fn descubrir_dependencias_cercanas(
    ruta: &str,
) -> (
    std::collections::BTreeMap<String, manifiesto::DependenciaResuelta>,
    Option<String>,
) {
    let abs = fs::canonicalize(ruta).unwrap_or_else(|_| std::path::PathBuf::from(ruta));
    let mut candidatos = Vec::new();
    if let Some(p1) = abs.parent() {
        candidatos.push(p1);
        if let Some(p2) = p1.parent() {
            candidatos.push(p2);
        }
    }
    for dir in candidatos {
        if let Some(ruta_man) = manifiesto::buscar_manifiesto(dir) {
            return match manifiesto::cargar_manifiesto_desde_archivo(&ruta_man) {
                Ok((man, ruta_man_abs)) => {
                    let raiz = ruta_man_abs
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| std::path::Path::new("."));
                    match manifiesto::resolver_dependencias_manifiesto(&man, raiz) {
                        Ok(deps) => (deps, None),
                        Err(e) => (std::collections::BTreeMap::new(), Some(e)),
                    }
                }
                Err(e) => (std::collections::BTreeMap::new(), Some(e)),
            };
        }
    }
    (std::collections::BTreeMap::new(), None)
}

pub(crate) fn compilar_desde_archivo_con_target(
    ruta: &str,
    target: codegen::TargetCompilacion,
) -> Result<(Vec<u8>, ast::Capacidades, ast::Programa), String> {
    let (deps, err_manifiesto) = descubrir_dependencias_cercanas(ruta);
    match compilar_desde_archivo_con_dependencias(ruta, target, &deps) {
        Ok(ok) => Ok(ok),
        Err(err) => {
            if let Some(err_man) = err_manifiesto {
                if err.contains("no se encontró el módulo")
                    || err.contains("alias de dependencia")
                    || err.contains("dependencia '@")
                {
                    return Err(format!(
                        "{}\nNota: además falló la carga del manifiesto cercano: {}",
                        err, err_man
                    ));
                }
            }
            Err(err)
        }
    }
}

pub(crate) fn compilar_desde_archivo_con_dependencias(
    ruta: &str,
    target: codegen::TargetCompilacion,
    dependencias: &std::collections::BTreeMap<String, manifiesto::DependenciaResuelta>,
) -> Result<(Vec<u8>, ast::Capacidades, ast::Programa), String> {
    let cargado =
        cargador::cargar_desde_archivo_con_dependencias(ruta, dependencias).map_err(|e| {
            diagnostico::formatear_error_cli(
                &e.mensaje,
                e.archivo.as_deref().or(Some(ruta)),
                e.fuente.as_deref(),
                false,
            )
        })?;
    let caps = verificador::verificar(&cargado.programa).map_err(|e| {
        diagnostico::formatear_error_cli(&e, Some(ruta), Some(&cargado.fuente_raiz), false)
    })?;
    let wasm_bytes = codegen::compilar_con_target(&cargado.programa, &caps, target)?;
    Ok((wasm_bytes, caps, cargado.programa))
}

fn ruta_puente_edge(destino_wasm: &std::path::Path) -> std::path::PathBuf {
    destino_wasm.with_extension("mjs")
}

fn emitir_puente_edge_si_aplica(
    target: codegen::TargetCompilacion,
    destino_wasm: &std::path::Path,
    programa: &ast::Programa,
    caps: &ast::Capacidades,
    escribir: bool,
) -> Result<Option<(std::path::PathBuf, usize)>, String> {
    if target != codegen::TargetCompilacion::Edge {
        return Ok(None);
    }
    let nombre_wasm = destino_wasm
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("app.wasm");
    let mjs = edge::generar_puente_esm(programa, caps, nombre_wasm);
    let ruta_mjs = ruta_puente_edge(destino_wasm);
    if escribir {
        if let Some(padre) = ruta_mjs.parent() {
            if !padre.as_os_str().is_empty() {
                fs::create_dir_all(padre).map_err(|e| {
                    format!(
                        "No se pudo crear el directorio '{}': {}",
                        padre.display(),
                        e
                    )
                })?;
            }
        }
        escribir_archivo_atomico(&ruta_mjs, mjs.as_bytes())?;
    }
    Ok(Some((ruta_mjs, mjs.len())))
}

fn ejecutar_cli() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();

    match args.get(1).map(|s| s.as_str()) {
        Some("version" | "--version" | "-V") => {
            println!("lux {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("probar") => {
            let mut cfg = probador::ConfigProbar {
                limites: ejecutor::LimitesEjecucion::desde_entorno(),
                ..probador::ConfigProbar::default()
            };
            let mut en_json = false;
            let mut ruta: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--json" => {
                        en_json = true;
                        i += 1;
                    }
                    "--filtro" | "-f" => {
                        cfg.filtro = Some(
                            args.get(i + 1)
                                .cloned()
                                .ok_or("Falta el patrón de texto tras --filtro")?,
                        );
                        i += 2;
                    }
                    "--grabar-fallos" => {
                        cfg.grabar_fallos = true;
                        i += 1;
                    }
                    "--max-memoria" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor en MB para --max-memoria")?;
                        let mb = ejecutor::parsear_max_memoria_mb(val, "--max-memoria")?;
                        cfg.limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                        i += 2;
                    }
                    "--max-pasos" | "--max-combustible" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor numérico para --max-pasos")?;
                        cfg.limites.max_combustible =
                            ejecutor::parsear_max_pasos(val, "--max-pasos")?;
                        i += 2;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!("Opción desconocida para 'lux probar': '{}'", arg));
                    }
                    arg => {
                        if ruta.is_none() {
                            ruta = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let objetivo = ruta.unwrap_or_else(|| ".".to_string());
            let modo_aislado_estricto = cfg.filtro.is_some() || cfg.grabar_fallos;

            match probador::ejecutar_pruebas_en_ruta(std::path::Path::new(&objetivo), &cfg) {
                Ok(resumen) if !resumen.resultados.is_empty() => {
                    if en_json {
                        let items: Vec<String> = resumen
                            .resultados
                            .iter()
                            .map(|r| {
                                let err_json = match &r.error {
                                    Some(e) => format!("\"{}\"", escapar_json(e)),
                                    None => "null".to_string(),
                                };
                                let rec_json = match &r.grabacion_fallo {
                                    Some(p) => format!("\"{}\"", escapar_json(&p.display().to_string())),
                                    None => "null".to_string(),
                                };
                                format!(
                                    "    {{\"archivo\": \"{}\", \"nombre\": \"{}\", \"ok\": {}, \"duracion_ms\": {}, \"error\": {}, \"grabacion_fallo\": {}}}",
                                    escapar_json(&r.archivo),
                                    escapar_json(&r.nombre),
                                    r.ok,
                                    r.duracion_ms,
                                    err_json,
                                    rec_json
                                )
                            })
                            .collect();
                        println!(
                            "{{\n  \"total\": {},\n  \"pasaron\": {},\n  \"fallaron\": {},\n  \"duracion_total_ms\": {},\n  \"pruebas\": [\n{}\n  ]\n}}",
                            resumen.resultados.len(),
                            resumen.aprobadas,
                            resumen.fallidas,
                            resumen.duracion_total_ms,
                            items.join(",\n")
                        );
                    } else {
                        for r in &resumen.resultados {
                            if r.ok {
                                println!(
                                    "  [OK] {}::{} ({} ms)",
                                    r.archivo, r.nombre, r.duracion_ms
                                );
                            } else {
                                println!(
                                    "  [FALLO] {}::{} ({} ms): {}",
                                    r.archivo,
                                    r.nombre,
                                    r.duracion_ms,
                                    r.error.as_deref().unwrap_or("error desconocido")
                                );
                                if let Some(ref rec) = r.grabacion_fallo {
                                    println!("          Caja Negra guardada: {}", rec.display());
                                }
                            }
                        }
                        println!(
                            "\nResultado: {} aprobadas, {} fallidas ({} ms)",
                            resumen.aprobadas, resumen.fallidas, resumen.duracion_total_ms
                        );
                    }
                    if resumen.fallidas > 0 {
                        Err(format!("{} prueba(s) fallaron", resumen.fallidas))
                    } else {
                        Ok(())
                    }
                }
                Ok(_) if modo_aislado_estricto => Err(format!(
                    "No se ejecutó ninguna función 'prueba_*' en '{}'",
                    objetivo
                )),
                Err(e) if modo_aislado_estricto => Err(e),
                _ => probar_ruta(&objetivo, en_json, cfg.limites),
            }
        }
        Some("lsp") => {
            let mut cfg_lsp = lsp::ConfigLsp::default();
            for arg in args.iter().skip(2) {
                match arg.as_str() {
                    "--sin-diccionario" => cfg_lsp.diccionario = false,
                    "--sin-auditoria" => cfg_lsp.auditoria = false,
                    "--sin-snippets" => cfg_lsp.snippets = false,
                    _ => {}
                }
            }
            lsp::ejecutar_servidor_stdio_con_config(cfg_lsp)
        }
        Some("formatear") => {
            let mut verificar = false;
            let mut stdout = false;
            let mut sangria: usize = 4;
            let mut ruta: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--verificar" | "--check" => {
                        verificar = true;
                        i += 1;
                    }
                    "--stdout" => {
                        stdout = true;
                        i += 1;
                    }
                    "--sangria" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el número de espacios tras --sangria")?;
                        sangria = val
                            .parse()
                            .map_err(|_| format!("Valor inválido para --sangria: '{}'", val))?;
                        i += 2;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!(
                            "Opción desconocida para 'lux formatear': '{}'",
                            arg
                        ));
                    }
                    arg => {
                        if ruta.is_none() {
                            ruta = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let objetivo = ruta.ok_or(
                "Uso: lux formatear [--verificar | --stdout] [--sangria N] <archivo.lux | carpeta>",
            )?;
            formatear_ruta(&objetivo, sangria, verificar, stdout)
        }
        Some("nuevo") => {
            let mut nombre: Option<String> = None;
            let mut plantilla = plantillas::TipoPlantilla::Basico;
            let mut forzar = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--plantilla" | "-p" => {
                        let val = args.get(i + 1).ok_or(
                            "Falta el tipo tras --plantilla (basico, api, enjambre, edge)",
                        )?;
                        plantilla = plantillas::TipoPlantilla::desde_str(val)?;
                        i += 2;
                    }
                    "--forzar" | "-f" => {
                        forzar = true;
                        i += 1;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!("Opción desconocida para 'lux nuevo': '{}'", arg));
                    }
                    arg => {
                        if nombre.is_none() {
                            nombre = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let dir = nombre.ok_or(
                "Uso: lux nuevo <nombre> [--plantilla basico|api|enjambre|edge] [--forzar]",
            )?;
            let creados = plantillas::crear_proyecto(&dir, plantilla, forzar)?;
            println!("Proyecto Lux '{}' creado:", dir);
            for p in creados {
                println!("  + {}", p.display());
            }
            println!(
                "Siguiente paso: cd {} && lux ejecutar {}",
                dir,
                plantilla.archivo_principal()
            );
            Ok(())
        }
        Some("sanar") => {
            let mut cfg = sanar::ConfigSanar::default();
            let mut archivo_rec: Option<String> = None;
            let mut archivo_lux: Option<String> = None;
            let mut verificar_manual: Option<String> = None;
            let mut aplicar = false;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--verificar" => {
                        verificar_manual = Some(
                            args.get(i + 1)
                                .cloned()
                                .ok_or("Falta el archivo .lux tras --verificar")?,
                        );
                        i += 2;
                    }
                    "--aplicar" => {
                        aplicar = true;
                        i += 1;
                    }
                    "--endpoint" => {
                        cfg.endpoint = args
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la URL tras --endpoint")?;
                        i += 2;
                    }
                    "--modelo" => {
                        cfg.modelo = args
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta el nombre de modelo tras --modelo")?;
                        i += 2;
                    }
                    "--api-key" => {
                        cfg.api_key = Some(
                            args.get(i + 1)
                                .cloned()
                                .ok_or("Falta el valor tras --api-key")?,
                        );
                        i += 2;
                    }
                    "--intentos" => {
                        let val = args.get(i + 1).ok_or("Falta el número tras --intentos")?;
                        cfg.max_intentos = val
                            .parse()
                            .map_err(|_| format!("Valor inválido para --intentos: '{}'", val))?;
                        i += 2;
                    }
                    "--max-memoria" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor en MB para --max-memoria")?;
                        let mb = ejecutor::parsear_max_memoria_mb(val, "--max-memoria")?;
                        cfg.limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                        i += 2;
                    }
                    "--max-pasos" | "--max-combustible" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor numérico para --max-pasos")?;
                        cfg.limites.max_combustible =
                            ejecutor::parsear_max_pasos(val, "--max-pasos")?;
                        i += 2;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!("Opción desconocida para 'lux sanar': '{}'", arg));
                    }
                    arg => {
                        if archivo_rec.is_none() {
                            archivo_rec = Some(arg.to_string());
                        } else if archivo_lux.is_none() {
                            archivo_lux = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let rec = archivo_rec.ok_or(
                "Uso: lux sanar <fallo.luxrec> <archivo.lux> [--verificar parche.lux] [--aplicar]",
            )?;
            let src = archivo_lux.ok_or(
                "Indica el archivo fuente .lux a sanar (ej: lux sanar fallo.luxrec app.lux)",
            )?;
            sanar_archivo(&rec, &src, verificar_manual.as_deref(), aplicar, cfg)
        }
        Some("nodo") => {
            let mut limites = ejecutor::LimitesEjecucion::desde_entorno();
            let mut direccion: Option<String> = None;
            let mut clave: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--clave" | "-k" => {
                        clave = Some(
                            args.get(i + 1)
                                .cloned()
                                .ok_or("Falta el secreto tras --clave")?,
                        );
                        i += 2;
                    }
                    "--max-memoria" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor en MB para --max-memoria")?;
                        let mb = ejecutor::parsear_max_memoria_mb(val, "--max-memoria")?;
                        limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                        i += 2;
                    }
                    "--max-pasos" | "--max-combustible" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor numérico para --max-pasos")?;
                        limites.max_combustible = ejecutor::parsear_max_pasos(val, "--max-pasos")?;
                        i += 2;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!("Opción desconocida para 'lux nodo': '{}'", arg));
                    }
                    arg => {
                        if direccion.is_none() {
                            direccion = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let dir = direccion.unwrap_or_else(|| "127.0.0.1:9443".to_string());
            let secreto = clave
                .or_else(|| env::var("LUX_ENJAMBRE_CLAVE").ok())
                .ok_or(
                    "Indica --clave <secreto> o define LUX_ENJAMBRE_CLAVE para autenticar el nodo",
                )?;
            iniciar_nodo_enjambre(&dir, &secreto, limites)
        }
        Some("migrar") => {
            let mut entrada: Option<String> = None;
            let mut destino: Option<String> = None;
            let mut clave: Option<String> = None;
            let mut politica = PoliticaFirmaWasm::default();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--clave" | "-k" => {
                        clave = Some(
                            args.get(i + 1)
                                .cloned()
                                .ok_or("Falta el secreto tras --clave")?,
                        );
                        i += 2;
                    }
                    "--exigir-firma" => {
                        politica.exigir_firma = true;
                        i += 1;
                    }
                    "--clave-publica" => {
                        let spec = args
                            .get(i + 1)
                            .ok_or("Falta la clave pública o ruta tras --clave-publica")?;
                        politica.clave_publica = Some(sello::parsear_clave_publica(spec)?);
                        politica.exigir_firma = true;
                        i += 2;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!("Opción desconocida para 'lux migrar': '{}'", arg));
                    }
                    arg => {
                        if entrada.is_none() {
                            entrada = Some(arg.to_string());
                        } else if destino.is_none() {
                            destino = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let ruta = entrada
                .ok_or("Uso: lux migrar <archivo.lux|.wasm> <ip:puerto> --clave <secreto>")?;
            let dest = destino.ok_or("Indica el nodo destino (ej: 127.0.0.1:9443)")?;
            let secreto = clave
                .or_else(|| env::var("LUX_ENJAMBRE_CLAVE").ok())
                .ok_or("Indica --clave <secreto> o define LUX_ENJAMBRE_CLAVE")?;
            let (wasm_bytes, caps) = if ruta.ends_with(".wasm") {
                let bytes =
                    fs::read(&ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
                validar_sello_antes_de_cargar_wasm(&bytes, &politica, &ruta)?;
                let rep = inspeccionar_wasm(&bytes)?;
                let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
                (bytes, caps)
            } else {
                let (bytes, caps) = compilar_desde_archivo(&ruta)?;
                if politica.requiere_firma() {
                    validar_sello_antes_de_cargar_wasm(&bytes, &politica, &ruta)?;
                }
                (bytes, caps)
            };
            let paquete = enjambre::PaqueteMigracion::nuevo(
                &ruta,
                "cli-local",
                wasm_bytes,
                &caps,
                Vec::new(),
                Vec::new(),
                None,
            );
            let resp = enjambre::enviar_migracion(&dest, &secreto, &paquete)?;
            println!("[Enjambre] Migración confirmada por {}: {}", dest, resp);
            Ok(())
        }
        Some("vigilar") => vigilar::ejecutar_cli_vigilar(&args[2..]),
        Some("grabar") => {
            let mut limites = ejecutor::LimitesEjecucion::desde_entorno();
            let mut salida = "caja_negra.luxrec".to_string();
            let mut politica = PoliticaFirmaWasm::default();
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--salida" | "-o" => {
                        salida = args
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta de archivo tras --salida")?;
                        i += 2;
                    }
                    "--max-memoria" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor en MB para --max-memoria")?;
                        let mb = ejecutor::parsear_max_memoria_mb(val, "--max-memoria")?;
                        limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                        i += 2;
                    }
                    "--max-pasos" | "--max-combustible" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor numérico para --max-pasos")?;
                        limites.max_combustible = ejecutor::parsear_max_pasos(val, "--max-pasos")?;
                        i += 2;
                    }
                    "--exigir-firma" => {
                        politica.exigir_firma = true;
                        i += 1;
                    }
                    "--clave-publica" => {
                        let spec = args
                            .get(i + 1)
                            .ok_or("Falta la clave pública o ruta tras --clave-publica")?;
                        politica.clave_publica = Some(sello::parsear_clave_publica(spec)?);
                        politica.exigir_firma = true;
                        i += 2;
                    }
                    _ => break,
                }
            }
            let entrada = args.get(i).cloned().ok_or(
                "Indica un archivo .lux o .wasm (ej: lux grabar app.lux --salida fallo.luxrec)",
            )?;
            let prog_args = if args.len() > i + 1 {
                args[i + 1..].to_vec()
            } else {
                Vec::new()
            };
            let (wasm_bytes, caps) = if entrada.ends_with(".wasm") {
                let bytes = fs::read(&entrada)
                    .map_err(|e| format!("No se pudo leer '{}': {}", entrada, e))?;
                validar_sello_antes_de_cargar_wasm(&bytes, &politica, &entrada)?;
                let rep = inspeccionar_wasm(&bytes)?;
                if !rep.inconsistencias_permisos.is_empty() {
                    return Err(format!(
                        "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                        entrada,
                        rep.inconsistencias_permisos.join("; ")
                    ));
                }
                let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
                (bytes, caps)
            } else {
                let (bytes, caps) = compilar_desde_archivo(&entrada)?;
                if politica.requiere_firma() {
                    validar_sello_antes_de_cargar_wasm(&bytes, &politica, &entrada)?;
                }
                (bytes, caps)
            };
            let grab = ejecutor::ejecutar_wasm_grabando(
                &entrada,
                &wasm_bytes,
                &caps,
                prog_args,
                limites,
                false,
            )?;
            grab.guardar_archivo(std::path::Path::new(&salida))?;
            eprintln!(
                "\n[Caja Negra] Grabación guardada en '{}' ({} eventos, {} snapshots).",
                salida,
                grab.eventos.len(),
                grab.snapshots.len()
            );
            if let Some(err) = grab.error_final {
                eprintln!(
                    "[Caja Negra] El programa falló: {}\nRebobina con: lux rebobinar {} --reproducir",
                    err, salida
                );
                return Err(err);
            }
            Ok(())
        }
        Some("rebobinar") => {
            let mut limites = ejecutor::LimitesEjecucion::desde_entorno();
            let mut archivo: Option<String> = None;
            let mut reproducir = false;
            let mut hasta: Option<usize> = None;
            let mut i = 2;
            while i < args.len() {
                match args[i].as_str() {
                    "--reproducir" | "-r" => {
                        reproducir = true;
                        i += 1;
                    }
                    "--hasta" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el número de paso tras --hasta")?;
                        let n: usize = val
                            .parse()
                            .map_err(|_| format!("Valor inválido para --hasta: '{}'", val))?;
                        hasta = Some(n);
                        reproducir = true;
                        i += 2;
                    }
                    "--max-memoria" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor en MB para --max-memoria")?;
                        let mb = ejecutor::parsear_max_memoria_mb(val, "--max-memoria")?;
                        limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                        i += 2;
                    }
                    "--max-pasos" | "--max-combustible" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el valor numérico para --max-pasos")?;
                        limites.max_combustible = ejecutor::parsear_max_pasos(val, "--max-pasos")?;
                        i += 2;
                    }
                    arg if arg.starts_with("--") => {
                        return Err(format!(
                            "Opción desconocida para 'lux rebobinar': '{}'",
                            arg
                        ));
                    }
                    arg => {
                        if archivo.is_none() {
                            archivo = Some(arg.to_string());
                        }
                        i += 1;
                    }
                }
            }
            let ruta = archivo.ok_or(
                "Indica un archivo .luxrec (ej: lux rebobinar caja_negra.luxrec --reproducir)",
            )?;
            let grab = caja_negra::GrabacionCajaNegra::cargar_archivo(std::path::Path::new(&ruta))?;
            print!("{}", grab.formatear_linea_tiempo());
            if reproducir {
                println!("\n--- Reproducción determinista offline ---");
                let res = ejecutor::rebobinar_wasm(&grab, hasta, limites, false)?;
                if res.detenido_en_corte {
                    println!(
                        "\n[Rebobinado] Detenido limpiamente en el paso #{}.",
                        res.pasos_ejecutados
                    );
                } else if let Some(err) = res.error_final {
                    println!(
                        "\n[Rebobinado] Fallo reproducido exactamente en paso #{}: {}",
                        res.pasos_ejecutados, err
                    );
                } else {
                    println!(
                        "\n[Rebobinado] Completado de forma determinista ({} pasos).",
                        res.pasos_ejecutados
                    );
                }
            }
            Ok(())
        }
        Some("identidad") => {
            let cli_args: Vec<String> = std::env::args().collect();
            ejecutar_cli_identidad(&cli_args[2..])
        }
        Some("libreta") => {
            let cli_args: Vec<String> = std::env::args().collect();
            ejecutar_cli_libreta(&cli_args[2..])
        }
        Some("relay") => {
            let cli_args: Vec<String> = std::env::args().collect();
            ejecutar_cli_relay(&cli_args[2..])
        }
        Some("publicar") => {
            let cli_args: Vec<String> = std::env::args().collect();
            ejecutar_cli_publicar(&cli_args[2..])
        }
        Some("vnc") => {
            let destino = args.get(2).map(|s| s.as_str()).unwrap_or("");
            if destino.is_empty() || destino == "--ayuda" || destino == "-h" {
                println!("Uso: lux vnc <destino>");
                println!("  Ejemplos:");
                println!("    lux vnc 127.0.0.1:9443");
                println!("    lux vnc lux://carc3lt.lux/");
                println!("    lux vnc relay://host:9555/@id_hex");
                println!("  Controles: flechas/teclado/ratón SGR; Ctrl+Q o Ctrl+C para salir.");
                return Ok(());
            }
            vnc::ejecutar_visor_vnc(destino).map_err(|e| format!("Error en visor LVNC/1: {}", e))
        }
        Some("empaquetar") => {
            let mut usar_docker = false;
            let mut archivo: Option<String> = None;
            let mut dir_salida: Option<String> = None;
            let mut puerto: Option<u16> = None;
            let mut i = 2usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--docker" => {
                        usar_docker = true;
                        i += 1;
                    }
                    "--salida" | "-o" => {
                        let val = args.get(i + 1).ok_or("Falta el directorio para --salida")?;
                        dir_salida = Some(val.clone());
                        i += 2;
                    }
                    "--puerto" | "-p" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el número de puerto para --puerto")?;
                        let p: u16 = val
                            .parse()
                            .map_err(|_| format!("Puerto inválido en --puerto: '{}'", val))?;
                        puerto = Some(p);
                        i += 2;
                    }
                    "--ayuda" | "-h" => {
                        println!("Uso:");
                        println!("  lux empaquetar <archivo.lux|.wasm> [-o <salida>]");
                        println!("    Empaqueta un programa en un binario nativo autónomo con verificación SHA-256.");
                        println!("  lux empaquetar --docker <archivo.lux> [--salida <dir>] [--puerto <p>]");
                        println!("    Compila a .wasm auditable y genera Dockerfile multi-etapa + .dockerignore.");
                        return Ok(());
                    }
                    otro if !otro.starts_with('-') && archivo.is_none() => {
                        archivo = Some(otro.to_string());
                        i += 1;
                    }
                    otro => {
                        return Err(format!(
                            "Argumento desconocido en 'lux empaquetar': '{}'",
                            otro
                        ));
                    }
                }
            }
            if !usar_docker {
                if puerto.is_some() {
                    return Err(
                        "La opción --puerto en 'lux empaquetar' solo aplica con '--docker'"
                            .to_string(),
                    );
                }
                return ejecutar_cli_empaquetar_autonomo(archivo, dir_salida);
            }
            let ruta_str = archivo.ok_or(
                "Falta el archivo fuente .lux. Uso: lux empaquetar --docker <archivo.lux>",
            )?;
            let ruta_fuente = std::path::Path::new(&ruta_str);
            let codigo = std::fs::read_to_string(ruta_fuente)
                .map_err(|e| format!("No se pudo leer '{}': {}", ruta_str, e))?;
            let (wasm, caps) = compilar_fuente(&codigo)?;
            let salida_dir = dir_salida.map(std::path::PathBuf::from).unwrap_or_else(|| {
                let stem = ruta_fuente
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("app_lux");
                std::path::PathBuf::from(format!("dist-docker-{}", stem))
            });
            let pkg =
                docker::generar_paquete_docker(ruta_fuente, &wasm, &caps, &salida_dir, puerto)?;
            println!("Paquete OCI generado en: {}", pkg.directorio.display());
            println!("  WASM        : {}", pkg.ruta_wasm.display());
            println!("  Dockerfile  : {}", pkg.ruta_dockerfile.display());
            println!("  .dockerignore: {}", pkg.ruta_dockerignore.display());
            println!("  lux.permisos: {}", pkg.permisos);
            println!(
                "Construir     : docker build -t {} {}",
                pkg.nombre_imagen,
                pkg.directorio.display()
            );
            Ok(())
        }
        Some("puente") => {
            let mut modo_sdk: Option<String> = None;
            let mut dir_salida: Option<String> = None;
            let mut ruta_socket: Option<String> = None;
            let mut i = 2usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--sdk" => {
                        let val = args.get(i + 1).ok_or(
                            "Falta el lenguaje para --sdk (python, php, bash, java o todos)",
                        )?;
                        modo_sdk = Some(val.clone());
                        i += 2;
                    }
                    "--salida" | "-o" => {
                        let val = args.get(i + 1).ok_or("Falta el directorio para --salida")?;
                        dir_salida = Some(val.clone());
                        i += 2;
                    }
                    "--socket" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta la ruta del socket Unix para --socket")?;
                        ruta_socket = Some(val.clone());
                        i += 2;
                    }
                    "--ayuda" | "-h" => {
                        println!("Uso:");
                        println!("  lux puente                                            Inicia el sidecar NDJSON en stdin/stdout");
                        println!("  lux puente --socket <ruta.sock>                       Inicia el sidecar NDJSON en socket Unix");
                        println!("  lux puente --sdk <python|php|bash|java|todos> [-o dir] Genera conectores de cero dependencias");
                        return Ok(());
                    }
                    otro => {
                        return Err(format!("Argumento desconocido en 'lux puente': '{}'", otro));
                    }
                }
            }
            if let Some(sdk) = modo_sdk {
                let dir = dir_salida
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from("lux_sdk"));
                let generados = sidecar::generar_sdks(&sdk, &dir)?;
                println!(
                    "SDKs de cero dependencias generados en '{}':",
                    dir.display()
                );
                for ruta in generados {
                    println!("  - {}", ruta.display());
                }
                Ok(())
            } else if let Some(sock) = ruta_socket {
                sidecar::ejecutar_sidecar_socket(&sock)
            } else {
                sidecar::ejecutar_sidecar_stdio()
            }
        }
        Some("navegar") => {
            let cli_args: Vec<String> = std::env::args().collect();
            ejecutar_cli_navegar(&cli_args[2..])
        }
        Some("ayuda" | "--help" | "-h") => {
            mostrar_ayuda();
            Ok(())
        }
        Some("espectro") => espectro::ejecutar_cli_espectro(&args[2..]),
        Some("cronos") => ejecutar_cli_cronos(&args[2..]),
        Some("firmar") => ejecutar_cli_firmar(&args[2..]),
        Some("verificar") => ejecutar_cli_verificar(&args[2..]),
        Some("boveda") => ejecutar_cli_boveda(&args[2..]),
        Some("construir") => ejecutar_cli_construir(&args[2..]),
        Some("repl") => repl::ejecutar_cli_repl(&args[2..]),
        Some("servicio") => servicio::ejecutar_cli_servicio(&args[2..]),
        Some("buscar") => herramientas::ejecutar_cli_buscar(&args[2..]),
        Some("parchar") => herramientas::ejecutar_cli_parchar(&args[2..]),
        Some("ejecutar" | "correr") => {
            ejecutar_cli_ejecutar_en(&args[2..], std::path::Path::new("."))
        }
        Some("auditar") => {
            let mut en_json = false;
            let mut entrada: Option<String> = None;
            for arg in args.iter().skip(2) {
                if arg == "--json" {
                    en_json = true;
                } else if arg.starts_with("--") {
                    return Err(format!("Opción desconocida para 'lux auditar': '{}'", arg));
                } else if entrada.is_none() {
                    entrada = Some(arg.clone());
                } else {
                    return Err(format!("Argumento inesperado en 'lux auditar': '{}'", arg));
                }
            }
            let ruta = entrada.ok_or(
                "Indica un archivo .lux, .wasm o .luxb para auditar (ej: lux auditar programa.lux --json)",
            )?;
            auditar_archivo(&ruta, en_json)
        }
        Some("inspeccionar") => {
            let ruta = args
                .get(2)
                .cloned()
                .unwrap_or_else(|| "salida.wasm".to_string());
            let bytes =
                fs::read(&ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
            if boveda::es_boveda_lux(&bytes) {
                let rep = boveda::inspeccionar_boveda(&bytes, None)?;
                println!("=== Inspección de bóveda binaria (.luxb): {} ===", ruta);
                imprimir_reporte_boveda_texto(&ruta, &rep, None);
                let caps = permisos_a_capacidades(Some(&rep.permisos_aad));
                imprimir_capacidades_y_advertencias_texto(&caps);
                Ok(())
            } else if ruta.ends_with(".luxb") {
                Err(format!(
                    "El archivo '{}' no tiene cabecera válida .luxb",
                    ruta
                ))
            } else {
                let reporte = inspeccionar_wasm(&bytes)?;
                imprimir_reporte(&ruta, &reporte);
                if !reporte.inconsistencias_permisos.is_empty() {
                    return Err(format!(
                        "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                        ruta,
                        reporte.inconsistencias_permisos.join("; ")
                    ));
                }
                Ok(())
            }
        }
        Some("web") => {
            let entrada = args
                .get(2)
                .cloned()
                .unwrap_or_else(|| "programa.lux".to_string());
            compilar_archivo(&entrada, "salida.wasm", true)
        }
        Some("compilar") => ejecutar_cli_compilar(&args[2..]),
        Some(archivo) => {
            if !archivo.ends_with(".lux")
                && !archivo.contains('/')
                && !archivo.contains('\\')
                && !std::path::Path::new(archivo).exists()
            {
                const SUBCOMANDOS_CLI: &[&str] = &[
                    "probar",
                    "lsp",
                    "formatear",
                    "nuevo",
                    "sanar",
                    "nodo",
                    "migrar",
                    "vigilar",
                    "grabar",
                    "rebobinar",
                    "identidad",
                    "libreta",
                    "relay",
                    "publicar",
                    "vnc",
                    "empaquetar",
                    "puente",
                    "navegar",
                    "ayuda",
                    "espectro",
                    "cronos",
                    "firmar",
                    "verificar",
                    "boveda",
                    "construir",
                    "repl",
                    "servicio",
                    "buscar",
                    "parchar",
                    "ejecutar",
                    "correr",
                    "auditar",
                    "inspeccionar",
                    "web",
                    "compilar",
                    "--help",
                    "--version",
                ];
                if let Some(sug) =
                    diagnostico::sugerir_cercano(archivo, SUBCOMANDOS_CLI.iter().copied())
                {
                    return Err(format!(
                        "Subcomando desconocido '{}'. ¿Quisiste decir 'lux {}'? (usa 'lux ayuda' para ver todos los comandos)",
                        archivo, sug
                    ));
                }
            }
            compilar_archivo(archivo, "salida.wasm", false)
        }
        None => compilar_archivo("programa.lux", "salida.wasm", false),
    }
}

fn mostrar_ayuda() {
    println!(
        "Lux v{} [CARC3LT] - Lenguaje independiente y compilador seguro a WebAssembly\n\n\
         Uso:\n\
           lux construir [--manifiesto <ruta>] [--perfil <nombre>] [--salida <ruta>] [--target <wasm|edge>] [--verificar] [--firmar|--sin-firma] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave <ruta>] [--autor <texto>]\n\
                                                      Compila, valida y opcionalmente firma (.wasm) o blinda (.luxb) según lux.toml\n\
           lux boveda generar-llave [-o <ruta>]       Genera llave simétrica de 256 bits (stdout hex o archivo 0600)\n\
           lux boveda sellar <app.wasm> -o <app.luxb> (--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>) [--clave <key>] [--autor <txt>]\n\
                                                      Empaqueta un .wasm en bóveda binaria .luxb cifrada y firmada\n\
           lux boveda servir [--escuchar <host:p>] [--relay <host:p>] --llave-archivo <ruta> (--permitir <@hex|ruta>)+ [--huella <sha256>|--boveda <app.luxb>] [--clave <key>]\n\
                                                      Sirve llaves de bóveda en RAM por LXP/2 (X25519 + Ed25519 mutuo)\n\
           lux buscar <patron> [rutas...] [--ext rs,lux] [-i] [-C N] [--contar] [--json] | --lineas <ini:fin> <archivo>\n\
                                                      Busca texto en el proyecto o lee rangos de líneas sin ruido\n\
           lux parchar <archivo> --buscar <txt> --reemplazar <txt> [--esperado N|--todos] [--simular]\n\
                                                      Reemplazo estricto y atómico (o --buscar-archivo/--reemplazar-archivo)\n\
           lux servicio <iniciar|estado|detener|reiniciar|recargar|logs> [opciones]\n\
                                                      Supervisor nativo de servicios en segundo plano\n\
           lux servicio logs <nombre> [--lineas N] [--seguir | -f]\n\
                                                      Muestra últimas líneas o sigue en vivo el log de un servicio\n\
           lux ejecutar [--manifiesto <ruta>] [--perfil <nombre>] [--max-memoria MB] [--max-pasos N] [--exigir-firma] [--clave-publica <@hex|ruta>] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>|--llave-remota <h:p> --servidor-pub <@hex|ruta> [--identidad-nodo <key>] [--relay-boveda <h:p>]] [archivo.lux|.wasm|.luxb] [args...]\n\
                                                      Ejecuta en sandbox WASM (archivo .lux/.wasm/.luxb o desde lux.toml)\n\
           lux correr [opciones] [archivo] [args...]  Alias de 'lux ejecutar'\n\
           lux auditar <archivo.lux|.wasm|.luxb> [--json]\n\
                                                      Audita permisos, riesgo y firma sin descifrar ni ejecutar\n\
           lux probar [ruta] [--json] [--filtro txt]  Ejecuta pruebas en sandbox y funciones prueba_*()\n\
           lux compilar <archivo.lux> [salida] [-o <salida>] [--target <wasm|edge>] [--firmar] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave ruta] [--autor texto]\n\
                                                      Compila a WebAssembly nativo (.wasm), edge ESM (.wasm + .mjs) o bóveda (.luxb)\n\
           lux empaquetar <archivo.lux|.wasm> [-o <salida>]\n\
                                                      Empaqueta un programa en ejecutable nativo autónomo (LUXPACK1)\n\
           lux firmar <archivo.wasm> [--clave ruta] [--autor texto] [--salida ruta]\n\
                                                      Firma criptográficamente un .wasm con Ed25519 (lux.sello)\n\
           lux verificar <archivo.wasm|.luxb> [--clave-publica <@hex|hex|ruta>]\n\
                                                      Verifica sello Ed25519 e integridad SHA-256 sin descifrar\n\
           lux web <archivo.lux>                      Compila y genera index.html autocontenido\n\
           lux inspeccionar <archivo.wasm|.luxb>      Audita permisos, imports/exports o cabecera .luxb\n\
           lux vigilar <archivo.lux> [--auto-sanar] [--espera-ms N] [--limpiar] [args...]\n\
                                                      Hot-Swapping en caliente (preserva sockets/estado) e Inmunidad\n\
           lux vigilar --reiniciar <archivo.lux> [--espera-ms N] [--limpiar] [-- args...]\n\
                                                      Reinicio completo por subproceso (aislado en grupo Unix)\n\
           lux vigilar --probar [ruta] [--filtro txt] [--espera-ms N] [--limpiar]\n\
                                                      Ejecuta pruebas en vivo ante cambios en .lux\n\
           lux vigilar --servicio [--manifiesto <ruta>] [--perfil <nombre>] [--espera-ms N]\n\
                                                      Valida proyecto/servicios y recarga solo si pasa en verde\n\
           lux nodo <ip:puerto> --clave <sec>         Inicia nodo receptor de Enjambre (HMAC-SHA256)\n\
           lux migrar <app.lux> <ip:p> --clave <sec>  Envía programa/estado firmado a otro nodo\n\
           lux grabar [--salida f.luxrec] <app.lux>   Graba ejecución y snapshots WASM (Caja Negra)\n\
           lux sanar <f.luxrec> <app.lux> [--aplicar] Auto-sanación verificada (3 candados + Replay)\n\
           lux formatear [--verificar] <ruta>        Formateador oficial de código .lux\n\
           lux nuevo <nombre> [--plantilla tipo]     Crea proyecto (basico, api, enjambre, edge)\n\
           lux lsp                                   Servidor LSP JSON-RPC (diagnósticos, hover, formato)\n\
           lux repl [-e \"<expr>\"] [--manifiesto <ruta>] [--perfil <nombre>] [--pide <cap>]\n\
                                                      REPL interactivo o evaluación rápida en sandbox WASM\n\
           lux rebobinar <f.luxrec> [--hasta N]       Inspecciona o rebobina offline paso a paso\n\
           lux --version                              Muestra la versión instalada\n\
           lux ayuda                                  Muestra esta ayuda\n\n\
         Variables de entorno de límites:\n\
           LUX_MAX_MEMORIA_MB=<N>                     Límite de memoria WASM (> 0 MiB; por defecto 64 MiB)\n\
           LUX_MAX_PASOS=<N>                          Límite de pasos WASM (> 0; por defecto 500000000)\n\
           LUX_PERMITIR_SIN_LIMITES=1                 Habilita LUX_MAX_PASOS=0 explícito en desarrollo",
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("LuxNet v3.6.0 (protocolo soberano LXP/1 + relay ciego):");
    println!("  lux identidad <crear|mostrar|firmar>                    Gestiona identidad Ed25519 soberana");
    println!(
        "  lux libreta <registrar|importar|listar|resolver|borrar> DNS soberano local (.luxdns)"
    );
    println!("  lux relay [--escuchar host:puerto]                      Inicia un relay ciego E2E (LUXRLY01)");
    println!("  lux publicar <ruta> [--escuchar|--relay] [--nombre ...] Publica sitio y cápsulas WASM por LXP/1");
    println!("  lux navegar <lux://...> [--solo-auditar|--confiar]      Audita y abre sitios/cápsulas LuxNet");
    println!();
    println!("Lux Espectro v4.1 (capa física acústica OFDM/M-FSK + RLNC GF(256) + Ed25519):");
    println!("  lux espectro emitir <archivo> [--perfil ...] (-o f.wav|--stdout)   Modula .wasm o datos a audio");
    println!("  lux espectro pulso [--lat --lon --bpm --sos] (-o f.wav|--stdout)   Emite telemetría compacta");
    println!("  lux espectro escuchar <f.wav> [--exigir-firma] [--ejecutar]        Decodifica y ejecuta desde WAV");
    println!("  lux espectro escuchar-vivo [--rate Hz] [--exigir-firma] [--ejecutar] Escucha PCM en vivo por stdin");
    println!();
    println!("Lux Cronos v5.2.0 (multiversos y backtracking determinista sobre WASM):");
    println!("  lux cronos <app.lux|.wasm> [--modo primero|mejor|todos] [--json]   Explora líneas temporales con poda determinista");
    println!("  lux cronos --ayuda                                                 Muestra todas las opciones y límites de Cronos");
    println!();
    println!("Ecosistema Políglota y OCI v4.0.0:");
    println!("  lux vnc <destino>                                       Visor gráfico LVNC/1 (celdas + RGBA 24-bit)");
    println!("  lux empaquetar <app.lux|.wasm> [-o salida]          Genera binario nativo autónomo con SHA-256");
    println!("  lux empaquetar --docker <app.lux> [-o dir] [-p puerto]  Genera .wasm auditable + Dockerfile OCI");
    println!("  lux puente [--socket ruta.sock]                         Sidecar NDJSON para Python, PHP, Bash y Java");
    println!("  lux puente --sdk <python|php|bash|java|todos> [-o dir]  Genera conectores de cero dependencias");
}

fn mostrar_ayuda_cronos() {
    println!("Uso: lux cronos <archivo.lux|.wasm> [opciones] [-- args_programa...]");
    println!();
    println!("Opciones:");
    println!("  --modo <primero|mejor|todos>  Estrategia de exploración (defecto: primero)");
    println!("  --max-universos <N>           Límite máximo de líneas temporales a explorar (defecto: 10000)");
    println!("  --max-profundidad <N>         Máximo de bifurcaciones anidadas (defecto: 64)");
    println!("  --max-ramas <N>               Rango máximo permitido por cronos_elegir (defecto: 1024)");
    println!("  --max-soluciones <N>          Máximo de soluciones en --modo todos (defecto: 128)");
    println!("  --max-pasos <N>               Límite de pasos WASM (fuel) por universo (defecto: 5000000)");
    println!("  --memoria-max <MB>            Límite de RAM por universo en MB (defecto: 16)");
    println!("  --json                        Imprime el reporte estructurado en JSON");
    println!("  --solo-salida                 Imprime únicamente la salida de consola de las soluciones");
    println!("  --ayuda, -h                   Muestra esta ayuda");
}

fn formatear_reporte_cronos_json(rep: &cronos::ReporteCronos) -> String {
    let limite_json = match &rep.limite_alcanzado {
        Some(l) => format!("\"{}\"", escapar_json(l)),
        None => "null".to_string(),
    };
    let mut sols = Vec::with_capacity(rep.soluciones.len());
    for s in &rep.soluciones {
        let decs: Vec<String> = s.decisiones.iter().map(|d| d.to_string()).collect();
        let punt = match s.puntuacion {
            Some(p) => p.to_string(),
            None => "null".to_string(),
        };
        sols.push(format!(
            "    {{\"id_universo\": {}, \"decisiones\": [{}], \"puntuacion\": {}, \"salida\": \"{}\", \"pasos_consumidos\": {}}}",
            s.id_universo,
            decs.join(", "),
            punt,
            escapar_json(&s.salida),
            s.pasos_consumidos
        ));
    }
    let sols_bloque = if sols.is_empty() {
        "[]".to_string()
    } else {
        format!("[\n{}\n  ]", sols.join(",\n"))
    };
    format!(
        concat!(
            "{{\n",
            "  \"modo\": \"{}\",\n",
            "  \"universos_explorados\": {},\n",
            "  \"universos_colapsados\": {},\n",
            "  \"universos_sin_combustible\": {},\n",
            "  \"espacio_agotado\": {},\n",
            "  \"limite_alcanzado\": {},\n",
            "  \"soluciones\": {}\n",
            "}}"
        ),
        rep.modo.como_str(),
        rep.universos_explorados,
        rep.universos_colapsados,
        rep.universos_sin_combustible,
        rep.espacio_agotado,
        limite_json,
        sols_bloque
    )
}

fn ejecutar_cli_cronos(args: &[String]) -> Result<(), String> {
    if args.is_empty()
        || args
            .first()
            .is_some_and(|a| matches!(a.as_str(), "--ayuda" | "-h" | "--help" | "ayuda"))
    {
        mostrar_ayuda_cronos();
        return Ok(());
    }

    const FLAGS_CRONOS: &[&str] = &[
        "--modo",
        "--max-universos",
        "--max-profundidad",
        "--max-ramas",
        "--max-soluciones",
        "--max-pasos",
        "--memoria-max",
        "--json",
        "--solo-salida",
        "--ayuda",
        "--help",
        "-h",
    ];
    const MODOS_CRONOS: &[&str] = &["primero", "mejor", "todos"];

    let mut cfg = cronos::ConfigCronos::default();
    let mut archivo: Option<String> = None;
    let mut formato_json = false;
    let mut solo_salida = false;
    let mut args_programa: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            args_programa.extend_from_slice(&args[i + 1..]);
            break;
        }
        match a.as_str() {
            "--ayuda" | "-h" | "--help" => {
                mostrar_ayuda_cronos();
                return Ok(());
            }
            "--json" => {
                formato_json = true;
                i += 1;
            }
            "--solo-salida" => {
                solo_salida = true;
                i += 1;
            }
            "--modo" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta el valor después de '--modo' (primero|mejor|todos)".to_string())?;
                cfg.modo = cronos::ModoCronos::desde_str(val).ok_or_else(|| {
                    if let Some(sug) =
                        diagnostico::sugerir_cercano(val, MODOS_CRONOS.iter().copied())
                    {
                        format!(
                            "Modo Cronos desconocido '{}'. ¿Quisiste decir '{}'? Opciones válidas: primero, mejor, todos",
                            val, sug
                        )
                    } else {
                        format!(
                            "Modo Cronos desconocido '{}'. Opciones válidas: primero, mejor, todos",
                            val
                        )
                    }
                })?;
                i += 2;
            }
            "--max-universos" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta un entero positivo después de '--max-universos'".to_string())?;
                cfg.max_universos = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para '--max-universos': '{}'", val))?;
                i += 2;
            }
            "--max-profundidad" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta un entero positivo después de '--max-profundidad'".to_string())?;
                cfg.max_profundidad = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para '--max-profundidad': '{}'", val))?;
                i += 2;
            }
            "--max-ramas" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta un entero positivo después de '--max-ramas'".to_string())?;
                cfg.max_ramas_por_eleccion = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para '--max-ramas': '{}'", val))?;
                i += 2;
            }
            "--max-soluciones" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta un entero positivo después de '--max-soluciones'".to_string())?;
                cfg.max_soluciones = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para '--max-soluciones': '{}'", val))?;
                i += 2;
            }
            "--max-pasos" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta un entero positivo después de '--max-pasos'".to_string())?;
                cfg.max_pasos_por_universo = val
                    .parse::<u64>()
                    .map_err(|_| format!("Valor inválido para '--max-pasos': '{}'", val))?;
                i += 2;
            }
            "--memoria-max" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "Falta un entero positivo en MB después de '--memoria-max'".to_string())?;
                cfg.memoria_max_mb = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para '--memoria-max': '{}'", val))?;
                i += 2;
            }
            otro if otro.starts_with('-') => {
                if let Some(sug) =
                    diagnostico::sugerir_cercano(otro, FLAGS_CRONOS.iter().copied())
                {
                    return Err(format!(
                        "Bandera desconocida '{}' en 'lux cronos'. ¿Quisiste decir '{}'?",
                        otro, sug
                    ));
                }
                return Err(format!(
                    "Bandera desconocida '{}' en 'lux cronos' (usa 'lux cronos --ayuda')",
                    otro
                ));
            }
            posicional => {
                if archivo.is_none() {
                    archivo = Some(posicional.to_string());
                } else {
                    args_programa.push(posicional.to_string());
                }
                i += 1;
            }
        }
    }

    let ruta_str = archivo.ok_or_else(|| {
        "Falta el archivo fuente .lux o .wasm. Uso: lux cronos <archivo.lux|.wasm> [opciones]"
            .to_string()
    })?;
    let ruta_entrada = std::path::Path::new(&ruta_str);
    let es_wasm = ruta_entrada
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wasm"));

    let (wasm_bytes, caps) = if es_wasm {
        let bytes =
            fs::read(ruta_entrada).map_err(|e| format!("No se pudo leer '{}': {}", ruta_str, e))?;
        let rep = inspeccionar_wasm(&bytes)?;
        if !rep.inconsistencias_permisos.is_empty() {
            return Err(format!(
                "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                ruta_str,
                rep.inconsistencias_permisos.join("; ")
            ));
        }
        let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
        (bytes, caps)
    } else {
        compilar_desde_archivo(&ruta_str)?
    };

    let reporte = ejecutor::ejecutar_wasm_cronos(
        &wasm_bytes,
        &caps,
        args_programa,
        ejecutor::ConfigEjecucion::default(),
        &cfg,
    )?;

    if formato_json {
        println!("{}", formatear_reporte_cronos_json(&reporte));
        return Ok(());
    }

    if solo_salida {
        for sol in &reporte.soluciones {
            print!("{}", sol.salida);
        }
        return Ok(());
    }

    println!("=== Lux Cronos (modo: {}) ===", reporte.modo);
    println!(
        "Universos : {} explorados | {} colapsados | {} sin combustible | {} soluciones",
        reporte.universos_explorados,
        reporte.universos_colapsados,
        reporte.universos_sin_combustible,
        reporte.soluciones.len()
    );
    if let Some(lim) = &reporte.limite_alcanzado {
        println!("Límite    : exploración detenida por '{}'", lim);
    } else if reporte.espacio_agotado {
        println!("Estado    : espacio completo explorado");
    }

    if reporte.soluciones.is_empty() {
        println!("Resultado : sin líneas temporales válidas");
    } else {
        for (idx, sol) in reporte.soluciones.iter().enumerate() {
            let punt = sol
                .puntuacion
                .map(|p| format!(" | puntos={}", p))
                .unwrap_or_default();
            println!(
                "\n[Solución #{} | universo #{}{} | decisiones={:?} | pasos={}]",
                idx + 1,
                sol.id_universo,
                punt,
                sol.decisiones,
                sol.pasos_consumidos
            );
            if !sol.salida.is_empty() {
                print!("{}", sol.salida);
                if !sol.salida.ends_with('\n') {
                    println!();
                }
            }
        }
    }

    Ok(())
}

fn ejecutar_cli_empaquetar_autonomo(
    archivo: Option<String>,
    salida_opt: Option<String>,
) -> Result<(), String> {
    let ruta_str = archivo.ok_or_else(|| {
        "Falta el archivo fuente .lux o .wasm. Uso: lux empaquetar <archivo.lux|.wasm> [-o <salida>]"
            .to_string()
    })?;
    let ruta_entrada = std::path::Path::new(&ruta_str);
    let es_wasm = ruta_entrada
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wasm"));

    let (wasm_bytes, caps) = if es_wasm {
        let bytes =
            fs::read(ruta_entrada).map_err(|e| format!("No se pudo leer '{}': {}", ruta_str, e))?;
        let rep = inspeccionar_wasm(&bytes)?;
        if !rep.inconsistencias_permisos.is_empty() {
            return Err(format!(
                "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                ruta_str,
                rep.inconsistencias_permisos.join("; ")
            ));
        }
        let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
        (bytes, caps)
    } else {
        compilar_desde_archivo(&ruta_str)?
    };

    let ruta_salida = match salida_opt {
        Some(s) => std::path::PathBuf::from(s),
        None => {
            let stem = ruta_entrada
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("app_lux");
            #[cfg(windows)]
            let nombre = format!("{}.exe", stem);
            #[cfg(not(windows))]
            let nombre = stem.to_string();
            std::path::PathBuf::from(nombre)
        }
    };

    let exe_actual_raw = env::current_exe()
        .map_err(|e| format!("No se pudo localizar el ejecutable actual de lux: {}", e))?;
    let exe_actual = fs::canonicalize(&exe_actual_raw).unwrap_or(exe_actual_raw);
    let total = empaquetar::empaquetar_ejecutable(&exe_actual, &wasm_bytes, &caps, &ruta_salida)?;

    println!(
        "¡Listo! Binario autónomo generado en {} ({} bytes | WASM: {} bytes | Permisos: {})",
        ruta_salida.display(),
        total,
        wasm_bytes.len(),
        caps.serializar_permisos()
    );
    Ok(())
}

fn formatear_ruta(
    objetivo: &str,
    sangria: usize,
    verificar: bool,
    stdout: bool,
) -> Result<(), String> {
    let archivos = formateador::recolectar_archivos_lux(std::path::Path::new(objetivo))?;
    if archivos.is_empty() {
        return Err(format!("No se encontraron archivos .lux en '{}'", objetivo));
    }
    if stdout && archivos.len() != 1 {
        return Err("--stdout solo puede usarse con un único archivo .lux".to_string());
    }

    let mut sin_formato = Vec::new();
    let mut modificados = 0usize;

    for archivo in &archivos {
        let original = fs::read_to_string(archivo)
            .map_err(|e| format!("No se pudo leer '{}': {}", archivo.display(), e))?;
        let formateado = formateador::formatear_codigo(&original, sangria);

        if stdout {
            print!("{}", formateado);
            return Ok(());
        }

        if original == formateado {
            continue;
        }

        if verificar {
            sin_formato.push(archivo.display().to_string());
        } else {
            // Candado de seguridad: el resultado debe seguir compilando antes de tocar disco
            compilar_candidato_en_directorio(archivo, &formateado).map_err(|e| {
                format!(
                    "Abortado formateo de '{}' (el resultado no pasó verificación): {}",
                    archivo.display(),
                    e
                )
            })?;
            fs::write(archivo, &formateado)
                .map_err(|e| format!("No se pudo escribir '{}': {}", archivo.display(), e))?;
            modificados += 1;
        }
    }

    if verificar {
        if !sin_formato.is_empty() {
            return Err(format!(
                "Archivos sin formato canónico:\n- {}",
                sin_formato.join("\n- ")
            ));
        }
        println!(
            "[Formatear] OK ({} archivo(s) verificados).",
            archivos.len()
        );
    } else {
        println!(
            "[Formatear] {} archivo(s) formateados ({} revisados).",
            modificados,
            archivos.len()
        );
    }
    Ok(())
}

struct ArchivoTempSanar(std::path::PathBuf);

impl Drop for ArchivoTempSanar {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub(crate) fn compilar_candidato_en_directorio(
    base_lux: &std::path::Path,
    codigo: &str,
) -> Result<(Vec<u8>, ast::Capacidades), String> {
    let dir = base_lux
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let nombre = format!(".lux_sanar_tmp_{}.lux", std::process::id());
    let ruta_tmp = dir.join(nombre);
    fs::write(&ruta_tmp, codigo)
        .map_err(|e| format!("No se pudo escribir candidato temporal: {}", e))?;
    let _guardia = ArchivoTempSanar(ruta_tmp.clone());
    compilar_desde_archivo(&ruta_tmp.to_string_lossy())
}

fn sanar_archivo(
    ruta_rec: &str,
    ruta_lux: &str,
    verificar_manual: Option<&str>,
    aplicar: bool,
    cfg: sanar::ConfigSanar,
) -> Result<(), String> {
    let grabacion = caja_negra::GrabacionCajaNegra::cargar_archivo(std::path::Path::new(ruta_rec))?;
    let codigo_original = fs::read_to_string(ruta_lux)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta_lux, e))?;
    let base_path = std::path::Path::new(ruta_lux);

    if let Some(ruta_parche) = verificar_manual {
        let candidato = fs::read_to_string(ruta_parche)
            .map_err(|e| format!("No se pudo leer parche '{}': {}", ruta_parche, e))?;
        let verif = sanar::verificar_parche_contra_grabacion(
            &candidato,
            &grabacion,
            |src| compilar_candidato_en_directorio(base_path, src),
            cfg.limites,
        )
        .map_err(|f| f.describir())?;

        let diff = sanar::generar_diff_lineas(&codigo_original, &candidato);
        println!("=== Parche VERIFICADO (3/3 candados) ===");
        println!("Permisos : {}", verif.permisos);
        println!("WASM     : {} bytes", verif.wasm_bytes.len());
        println!(
            "Replay   : {} pasos reproducidos sin fallos",
            verif.pasos_ejecutados
        );
        if !verif.salida_replay.trim().is_empty() {
            println!("Salida   : {}", verif.salida_replay.trim());
        }
        println!("--- Diff ---\n{}", diff);

        if aplicar {
            let bak = sanar::aplicar_parche_con_respaldo(base_path, &candidato)?;
            println!(
                "[Sanar] Parche aplicado en '{}' (respaldo en '{}').",
                ruta_lux,
                bak.display()
            );
        }
        return Ok(());
    }

    eprintln!(
        "[Sanar] Analizando '{}' contra '{}' (modelo: {}, máx. {} intentos)...",
        ruta_lux, ruta_rec, cfg.modelo, cfg.max_intentos
    );

    let res = sanar::sanar_con_proveedor(
        &codigo_original,
        &grabacion,
        cfg.max_intentos,
        cfg.limites,
        |src| compilar_candidato_en_directorio(base_path, src),
        |sys, usr| sanar::consultar_llm_http(&cfg, sys, usr),
    )?;

    println!(
        "=== Auto-Sanación VERIFICADA en intento {} (3/3 candados) ===",
        res.intentos_usados
    );
    println!("Permisos : {}", res.verificacion.permisos);
    println!("WASM     : {} bytes", res.verificacion.wasm_bytes.len());
    println!(
        "Replay   : {} pasos reproducidos sin fallos",
        res.verificacion.pasos_ejecutados
    );
    if !res.verificacion.salida_replay.trim().is_empty() {
        println!("Salida   : {}", res.verificacion.salida_replay.trim());
    }
    println!("--- Diff propuesto ---\n{}", res.diff);

    if aplicar {
        let bak = sanar::aplicar_parche_con_respaldo(base_path, &res.codigo_parcheado)?;
        println!(
            "[Sanar] Parche aplicado en '{}' (respaldo en '{}').",
            ruta_lux,
            bak.display()
        );
    } else {
        println!(
            "[Sanar] Modo solo-lectura: vuelve a ejecutar con --aplicar para guardar el parche."
        );
    }

    Ok(())
}

fn iniciar_nodo_enjambre(
    direccion: &str,
    clave: &str,
    limites: ejecutor::LimitesEjecucion,
) -> Result<(), String> {
    use std::net::TcpListener;
    use std::thread;

    let listener = TcpListener::bind(direccion)
        .map_err(|e| format!("No se pudo abrir nodo Enjambre en '{}': {}", direccion, e))?;
    eprintln!(
        "[Enjambre] Nodo Lux escuchando en {} (autenticación HMAC-SHA256 activa)...",
        direccion
    );

    for flujo in listener.incoming() {
        let mut stream = match flujo {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[Enjambre] Error aceptando conexión: {}", e);
                continue;
            }
        };
        let peer = stream
            .peer_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| "desconocido".to_string());
        match enjambre::recibir_migracion(&mut stream, clave) {
            Ok(paquete) => {
                let resumen = format!(
                    "aceptado '{}' ({} claves de estado, {} bytes WASM)",
                    paquete.programa,
                    paquete.estado_persistente.len(),
                    paquete.wasm_bytes.len()
                );
                enjambre::responder_nodo(&mut stream, true, &resumen);
                eprintln!("[Enjambre] Desde {}: {}", peer, resumen);
                thread::spawn(move || {
                    if let Err(e) = ejecutor::ejecutar_wasm_desde_paquete(&paquete, limites, false)
                    {
                        eprintln!("[Enjambre] Error ejecutando instancia migrada: {}", e);
                    }
                });
            }
            Err(e) => {
                enjambre::responder_nodo(&mut stream, false, &e);
                eprintln!("[Enjambre] Rechazado desde {}: {}", peer, e);
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
struct PoliticaFirmaWasm {
    exigir_firma: bool,
    clave_publica: Option<[u8; 32]>,
}

impl PoliticaFirmaWasm {
    fn requiere_firma(&self) -> bool {
        self.exigir_firma || self.clave_publica.is_some()
    }
}

fn resolver_ruta_cli_en(raw: &str, dir_actual: &std::path::Path) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(raw);
    if p.is_relative() && dir_actual != std::path::Path::new(".") {
        dir_actual.join(p)
    } else {
        p
    }
}

#[derive(Debug, Default, Clone)]
struct SelectorCredencialCli {
    llave_archivo: Option<String>,
    llave_env: Option<String>,
    frase_env: Option<String>,
    llave_remota: Option<String>,
    servidor_pub: Option<String>,
    identidad_nodo: Option<String>,
    relay_boveda: Option<String>,
}

fn consumir_valor_unico(
    args: &[String],
    i: &mut usize,
    flag: &str,
    slot: &mut Option<String>,
) -> Result<(), String> {
    let val = args
        .get(*i + 1)
        .cloned()
        .ok_or_else(|| format!("Falta el valor tras {}", flag))?;
    if slot.is_some() {
        return Err(format!("Opción '{}' duplicada", flag));
    }
    *slot = Some(val);
    *i += 2;
    Ok(())
}

fn parsear_spec_pub_cli(spec: &str, dir_actual: &std::path::Path) -> Result<[u8; 32], String> {
    let trimmed = spec.trim();
    let sin_arroba = trimmed.strip_prefix('@').unwrap_or(trimmed);
    if trimmed.starts_with('@')
        || (sin_arroba.len() == 64 && sin_arroba.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return sello::parsear_clave_publica(trimmed);
    }
    let ruta = resolver_ruta_cli_en(trimmed, dir_actual);
    sello::parsear_clave_publica(&ruta.to_string_lossy())
}

impl SelectorCredencialCli {
    fn es_modo_remoto(&self) -> bool {
        self.llave_remota.is_some()
            || self.servidor_pub.is_some()
            || self.identidad_nodo.is_some()
            || self.relay_boveda.is_some()
    }

    fn intentar_consumir(&mut self, args: &[String], i: &mut usize) -> Result<bool, String> {
        let flag = args[*i].as_str();
        let slot = match flag {
            "--llave-archivo" => &mut self.llave_archivo,
            "--llave-env" => &mut self.llave_env,
            "--frase-env" => &mut self.frase_env,
            "--llave-remota" => &mut self.llave_remota,
            "--servidor-pub" => &mut self.servidor_pub,
            "--identidad-nodo" => &mut self.identidad_nodo,
            "--relay-boveda" => &mut self.relay_boveda,
            _ => return Ok(false),
        };
        consumir_valor_unico(args, i, flag, slot)?;
        Ok(true)
    }

    fn a_fuente_en(
        &self,
        dir_actual: &std::path::Path,
    ) -> Result<Option<boveda::FuenteCredencial>, String> {
        let locales = usize::from(self.llave_archivo.is_some())
            + usize::from(self.llave_env.is_some())
            + usize::from(self.frase_env.is_some());
        let hay_transporte_remoto = self.llave_remota.is_some() || self.relay_boveda.is_some();
        let hay_meta_remota = self.servidor_pub.is_some() || self.identidad_nodo.is_some();
        if locales > 1 || (locales > 0 && (hay_transporte_remoto || hay_meta_remota)) {
            return Err(
                "Especifica solo una credencial (--llave-archivo, --llave-env, --frase-env o modo remoto --llave-remota/--relay-boveda)"
                    .to_string(),
            );
        }
        if hay_transporte_remoto || hay_meta_remota {
            if !hay_transporte_remoto {
                return Err(
                    "Las opciones --servidor-pub / --identidad-nodo requieren --llave-remota o --relay-boveda"
                        .to_string(),
                );
            }
            let spec_pub = self.servidor_pub.as_deref().ok_or(
                "El desbloqueo remoto (--llave-remota / --relay-boveda) requiere --servidor-pub <@hex|ruta> para prevenir MITM",
            )?;
            let servidor_pub = parsear_spec_pub_cli(spec_pub, dir_actual)?;
            let identidad_nodo = self
                .identidad_nodo
                .as_deref()
                .map(|r| resolver_ruta_cli_en(r, dir_actual));
            return Ok(Some(boveda::FuenteCredencial::RemotaLxp {
                endpoint: self.llave_remota.clone().unwrap_or_default(),
                servidor_pub,
                identidad_nodo,
                relay: self.relay_boveda.clone(),
            }));
        }
        if let Some(ref ruta) = self.llave_archivo {
            Ok(Some(boveda::FuenteCredencial::LlaveArchivo(
                resolver_ruta_cli_en(ruta, dir_actual),
            )))
        } else if let Some(ref var) = self.llave_env {
            Ok(Some(boveda::FuenteCredencial::LlaveEnv(var.clone())))
        } else if let Some(ref var) = self.frase_env {
            Ok(Some(boveda::FuenteCredencial::FraseEnv(var.clone())))
        } else {
            Ok(None)
        }
    }
}

fn fuente_credencial_manifiesto(
    cfg: &manifiesto::ConfigResueltaProyecto,
) -> Result<Option<boveda::FuenteCredencial>, String> {
    if let Some(ref ruta) = cfg.llave_archivo {
        return Ok(Some(boveda::FuenteCredencial::LlaveArchivo(ruta.clone())));
    }
    if let Some(ref var) = cfg.llave_env {
        return Ok(Some(boveda::FuenteCredencial::LlaveEnv(var.clone())));
    }
    if let Some(ref var) = cfg.frase_env {
        return Ok(Some(boveda::FuenteCredencial::FraseEnv(var.clone())));
    }
    if cfg.llave_remota.is_some() || cfg.relay_boveda.is_some() {
        let spec_pub = cfg
            .servidor_boveda_pub
            .as_deref()
            .ok_or("El desbloqueo remoto en lux.toml requiere 'servidor_boveda_pub'")?;
        let servidor_pub = parsear_spec_pub_cli(spec_pub, &cfg.raiz_proyecto)?;
        return Ok(Some(boveda::FuenteCredencial::RemotaLxp {
            endpoint: cfg.llave_remota.clone().unwrap_or_default(),
            servidor_pub,
            identidad_nodo: cfg.identidad_nodo.clone(),
            relay: cfg.relay_boveda.clone(),
        }));
    }
    Ok(None)
}

fn modo_boveda_str(modo: boveda::ModoBoveda) -> &'static str {
    match modo {
        boveda::ModoBoveda::Llave256 => "Llave256",
        boveda::ModoBoveda::FrasePbkdf2 => "FrasePbkdf2",
    }
}

fn imprimir_reporte_boveda_texto(
    ruta: &str,
    info: &boveda::ReporteBoveda,
    clave_esperada: Option<&[u8; 32]>,
) {
    println!("Estado        : VÁLIDA (Bóveda .luxb Ed25519 + ChaCha20-Poly1305)");
    println!("Archivo       : {} (v{})", ruta, info.version);
    println!("Firma Ed25519 : VÁLIDA (verificada sin descifrar)");
    println!("Autor         : {}", info.autor);
    println!("ID firmante   : {}", info.id_firmante);
    println!("Clave pública : {}", luxnet::a_hex(&info.clave_pub_ed25519));
    println!("Modo          : {}", modo_boveda_str(info.modo));
    println!("Iteraciones   : {} (PBKDF2)", info.iteraciones_pbkdf2);
    println!("Bloque padding: {} bytes", info.tamano_bloque_padding);
    println!(
        "Permisos AAD  : {}",
        if info.permisos_aad.is_empty() {
            "(ninguno)"
        } else {
            &info.permisos_aad
        }
    );
    println!("Timestamp     : {} (Unix)", info.timestamp_unix);
    println!(
        "Ciphertext    : {} bytes (total bóveda: {} bytes)",
        info.tamano_ciphertext, info.tamano_total_boveda
    );
    if clave_esperada.is_some() {
        println!("Confianza     : coincide exactamente con la clave pública esperada");
    }
}

fn sellar_wasm_a_boveda_cli(
    wasm_bytes: &[u8],
    fuente: &boveda::FuenteCredencial,
    clave_explicita: Option<&std::path::Path>,
    autor_explicito: Option<&str>,
    entorno_extra: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<(Vec<u8>, boveda::ReporteBoveda), String> {
    let cred = boveda::cargar_credencial_desde_fuente(fuente, entorno_extra)?;
    let clave_str = clave_explicita.map(|p| p.to_string_lossy().into_owned());
    let identidad = cargar_o_crear_identidad_cli(clave_str)?;
    let autor_env = env_autor_firma();
    let autor_final = autor_explicito
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or(autor_env.as_deref())
        .unwrap_or(sello::AUTOR_POR_DEFECTO);
    let opts = boveda::OpcionesBoveda {
        autor: autor_final.to_string(),
        ..boveda::OpcionesBoveda::default()
    };
    let bov_bytes = boveda::sellar_boveda(wasm_bytes, &identidad, cred.como_credencial()?, &opts)?;
    let rep = boveda::inspeccionar_boveda(&bov_bytes, None)?;
    Ok((bov_bytes, rep))
}

fn ejecutar_cli_boveda(args: &[String]) -> Result<(), String> {
    use std::io::Write;

    let Some(sub) = args.first().map(|s| s.as_str()) else {
        return Err(
            "Uso: lux boveda <generar-llave|sellar|servir|inspeccionar> [opciones]".to_string(),
        );
    };
    let resto = &args[1..];
    match sub {
        "--ayuda" | "-h" | "ayuda" => {
            println!(
                "Uso:\n  lux boveda generar-llave [-o <ruta>]\n  lux boveda sellar <entrada.wasm> -o <salida.luxb> (--llave-archivo <ruta> | --llave-env <VAR> | --frase-env <VAR>) [--clave <identidad.key>] [--autor <txt>]\n  lux boveda servir [--escuchar <host:p>] [--relay <host:p>] --llave-archivo <ruta> (--permitir <@hex|ruta>)+ [--huella <sha256> | --boveda <app.luxb>] [--clave <identidad.key>]\n  lux boveda inspeccionar <archivo.luxb> [--clave-publica <@hex|ruta>]"
            );
            Ok(())
        }
        "generar-llave" => {
            let mut salida: Option<String> = None;
            let mut i = 0usize;
            while i < resto.len() {
                match resto[i].as_str() {
                    "--ayuda" | "-h" => {
                        println!("Uso: lux boveda generar-llave [-o <ruta>]");
                        return Ok(());
                    }
                    "-o" | "--salida" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta tras -o/--salida")?;
                        salida = Some(val);
                        i += 2;
                    }
                    otro => {
                        return Err(format!(
                            "Argumento desconocido en 'lux boveda generar-llave': '{}'",
                            otro
                        ));
                    }
                }
            }
            let llave = boveda::generar_llave_256()?;
            if let Some(ruta) = salida {
                boveda::escribir_archivo_llave_seguro(
                    std::path::Path::new(&ruta),
                    llave.como_slice(),
                )?;
                println!(
                    "Llave de 256 bits generada y guardada (modo 0600) en: {}",
                    ruta
                );
            } else {
                let hex = boveda::codificar_llave_hex_secreta(llave.como_slice())?;
                let mut stdout = std::io::stdout().lock();
                stdout
                    .write_all(hex.como_slice())
                    .and_then(|_| stdout.write_all(b"\n"))
                    .map_err(|e| format!("Error escribiendo llave en stdout: {}", e))?;
            }
            Ok(())
        }
        "sellar" => {
            let mut entrada: Option<String> = None;
            let mut salida: Option<String> = None;
            let mut selector = SelectorCredencialCli::default();
            let mut clave: Option<String> = None;
            let mut autor: Option<String> = None;
            let mut i = 0usize;
            while i < resto.len() {
                if selector.intentar_consumir(resto, &mut i)? {
                    continue;
                }
                match resto[i].as_str() {
                    "--ayuda" | "-h" => {
                        println!(
                            "Uso: lux boveda sellar <entrada.wasm> -o <salida.luxb> (--llave-archivo <ruta> | --llave-env <VAR> | --frase-env <VAR>) [--clave <identidad.key>] [--autor <texto>]"
                        );
                        return Ok(());
                    }
                    "-o" | "--salida" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta tras -o/--salida")?;
                        salida = Some(val);
                        i += 2;
                    }
                    "--clave" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta tras --clave")?;
                        clave = Some(val);
                        i += 2;
                    }
                    "--autor" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta el nombre de autor tras --autor")?;
                        autor = Some(val);
                        i += 2;
                    }
                    arg if arg.starts_with('-') => {
                        return Err(format!(
                            "Opción desconocida en 'lux boveda sellar': '{}'",
                            arg
                        ));
                    }
                    arg => {
                        if entrada.is_none() {
                            entrada = Some(arg.to_string());
                        } else {
                            return Err(format!(
                                "Argumento inesperado en 'lux boveda sellar': '{}'",
                                arg
                            ));
                        }
                        i += 1;
                    }
                }
            }
            let ruta_entrada = entrada.ok_or(
                "Falta <entrada.wasm>. Uso: lux boveda sellar <entrada.wasm> -o <salida.luxb> (--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>)",
            )?;
            if selector.es_modo_remoto() {
                return Err(
                    "No se puede sellar un archivo nuevo con opciones de desbloqueo remoto; usa --llave-archivo, --llave-env o --frase-env"
                        .to_string(),
                );
            }
            let fuente = selector
                .a_fuente_en(std::path::Path::new("."))?
                .ok_or("Falta credencial para sellar bóveda (--llave-archivo, --llave-env o --frase-env)")?;
            let destino = salida.unwrap_or_else(|| {
                std::path::Path::new(&ruta_entrada)
                    .with_extension("luxb")
                    .to_string_lossy()
                    .into_owned()
            });
            if destino == ruta_entrada {
                return Err("La ruta de salida .luxb no puede ser igual a la entrada .wasm".to_string());
            }
            let wasm_bytes = fs::read(&ruta_entrada)
                .map_err(|e| format!("No se pudo leer '{}': {}", ruta_entrada, e))?;
            let (boveda_bytes, rep) = sellar_wasm_a_boveda_cli(
                &wasm_bytes,
                &fuente,
                clave.as_deref().map(std::path::Path::new),
                autor.as_deref(),
                None,
            )?;
            escribir_archivo_atomico(std::path::Path::new(&destino), &boveda_bytes)?;
            println!(
                "Bóveda .luxb sellada: {} ({} bytes)",
                destino,
                boveda_bytes.len()
            );
            imprimir_reporte_boveda_texto(&destino, &rep, None);
            Ok(())
        }
        "servir" => {
            let mut escuchar: Option<String> = None;
            let mut relay: Option<String> = None;
            let mut llave_archivo: Option<String> = None;
            let mut huella_hex: Option<String> = None;
            let mut boveda_path: Option<String> = None;
            let mut clave_srv: Option<String> = None;
            let mut permitidos_raw: Vec<String> = Vec::new();
            let mut i = 0usize;
            while i < resto.len() {
                match resto[i].as_str() {
                    "--ayuda" | "-h" => {
                        println!(
                            "Uso: lux boveda servir [--escuchar <host:puerto>] [--relay <host:puerto>] --llave-archivo <ruta> (--permitir <@hex|ruta>)+ [--huella <sha256_hex> | --boveda <app.luxb>] [--clave <identidad_servidor.key>]"
                        );
                        return Ok(());
                    }
                    "--escuchar" => consumir_valor_unico(resto, &mut i, "--escuchar", &mut escuchar)?,
                    "--relay" => consumir_valor_unico(resto, &mut i, "--relay", &mut relay)?,
                    "--llave-archivo" => {
                        consumir_valor_unico(resto, &mut i, "--llave-archivo", &mut llave_archivo)?
                    }
                    "--huella" => consumir_valor_unico(resto, &mut i, "--huella", &mut huella_hex)?,
                    "--boveda" => consumir_valor_unico(resto, &mut i, "--boveda", &mut boveda_path)?,
                    "--clave" => consumir_valor_unico(resto, &mut i, "--clave", &mut clave_srv)?,
                    "--permitir" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta clave pública o ruta tras --permitir")?;
                        permitidos_raw.push(val);
                        i += 2;
                    }
                    otro => {
                        return Err(format!(
                            "Opción desconocida en 'lux boveda servir': '{}'",
                            otro
                        ));
                    }
                }
            }
            if escuchar.is_none() && relay.is_none() {
                return Err(
                    "Uso: lux boveda servir requiere --escuchar <host:puerto> y/o --relay <host:puerto>"
                        .to_string(),
                );
            }
            let ruta_llave = llave_archivo
                .ok_or("Falta '--llave-archivo <ruta>' en 'lux boveda servir'")?;
            if permitidos_raw.is_empty() {
                return Err(
                    "Política deny-by-default: 'lux boveda servir' requiere al menos un '--permitir <pub_ed25519_hex|ruta>'"
                        .to_string(),
                );
            }
            if huella_hex.is_some() && boveda_path.is_some() {
                return Err("Especifica '--huella' o '--boveda', no ambos".to_string());
            }

            let mut permitidos = std::collections::HashSet::new();
            for spec in &permitidos_raw {
                let pk = parsear_spec_pub_cli(spec, std::path::Path::new("."))?;
                permitidos.insert(pk);
            }

            let huella_efectiva: Option<String> = if let Some(ref ruta_bov) = boveda_path {
                let bytes_bov = fs::read(ruta_bov).map_err(|e| {
                    format!(
                        "No se pudo leer la bóveda '{}' para calcular huella: {}",
                        ruta_bov, e
                    )
                })?;
                let _ = boveda::inspeccionar_boveda(&bytes_bov, None)?;
                Some(boveda::huella_boveda_sha256(&bytes_bov))
            } else if let Some(ref h) = huella_hex {
                Some(boveda_remota::normalizar_huella_sha256(h)?)
            } else {
                None
            };

            let llave = boveda::leer_archivo_llave_seguro(std::path::Path::new(&ruta_llave))?;
            let identidad = std::sync::Arc::new(cargar_o_crear_identidad_cli(clave_srv)?);
            let mut registro = boveda_remota::RegistroBovedaRemota::nuevo();
            let huella_registrada =
                registro.registrar(huella_efectiva.as_deref(), llave, permitidos)?;

            let srv = boveda_remota::ServidorBovedaLxp::iniciar_con_opciones(
                escuchar.as_deref(),
                relay.as_deref(),
                std::sync::Arc::clone(&identidad),
                registro,
                boveda_remota::ConfigServidorBovedaLxp::default(),
            )?;

            println!("=== Servidor Soberano de Bóveda Lux LXP/2 ===");
            if let Some(addr) = srv.direccion_local() {
                println!("Escuchando en    : {}", addr);
            }
            if let Some(ref r) = relay {
                println!("Relay conectado  : {}", r);
            }
            println!("Identidad pub    : {}", identidad.id());
            println!("Huella vinculada : {}", huella_registrada);
            println!("Nodos permitidos : {}", permitidos_raw.len());
            let _ = std::io::stdout().flush();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        "inspeccionar" => ejecutar_cli_verificar(resto),
        otro => Err(format!(
            "Subcomando desconocido en 'lux boveda': '{}' (usa generar-llave, sellar, servir o inspeccionar)",
            otro
        )),
    }
}

fn ejecutar_cli_compilar(args: &[String]) -> Result<(), String> {
    let mut firmar = false;
    let mut blindar = false;
    let mut selector = SelectorCredencialCli::default();
    let mut clave: Option<String> = None;
    let mut autor: Option<String> = None;
    let mut salida_flag: Option<String> = None;
    let mut target = codegen::TargetCompilacion::Wasm;
    let mut posicionales = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        if selector.intentar_consumir(args, &mut i)? {
            continue;
        }
        match args[i].as_str() {
            "--target" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el target tras --target (usa 'wasm' o 'edge')")?;
                target = codegen::TargetCompilacion::desde_str(&val)?;
                i += 2;
            }
            arg if arg.starts_with("--target=") => {
                let val = arg.trim_start_matches("--target=");
                target = codegen::TargetCompilacion::desde_str(val)?;
                i += 1;
            }
            "--firmar" => {
                firmar = true;
                i += 1;
            }
            "--blindar" => {
                blindar = true;
                i += 1;
            }
            "-o" | "--salida" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de salida tras -o/--salida")?;
                salida_flag = Some(val);
                i += 2;
            }
            "--clave" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de clave privada tras --clave")?;
                clave = Some(val);
                i += 2;
            }
            "--autor" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el texto de autor tras --autor")?;
                autor = Some(val);
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opción desconocida para 'lux compilar': '{}'", arg));
            }
            arg => {
                posicionales.push(arg.to_string());
                i += 1;
            }
        }
    }
    if selector.es_modo_remoto() {
        return Err(
            "Las opciones de desbloqueo remoto (--llave-remota, --servidor-pub, --identidad-nodo, --relay-boveda) son solo para ejecutar/correr bóvedas .luxb"
                .to_string(),
        );
    }
    let fuente_cred = selector.a_fuente_en(std::path::Path::new("."))?;
    if !blindar && fuente_cred.is_some() {
        return Err(
            "Las opciones --llave-archivo, --llave-env y --frase-env en 'lux compilar' requieren --blindar"
                .to_string(),
        );
    }
    if blindar && fuente_cred.is_none() {
        return Err(
            "La opción '--blindar' requiere una credencial (--llave-archivo, --llave-env o --frase-env)"
                .to_string(),
        );
    }
    if target == codegen::TargetCompilacion::Edge && blindar {
        return Err(
            "Las opciones '--target edge' y '--blindar' son incompatibles (.luxb requiere ejecutor nativo, no puente ESM)"
                .to_string(),
        );
    }
    if !firmar && env_firmar_activo() == Some(true) {
        firmar = true;
    }
    if !firmar && !blindar && (clave.is_some() || autor.is_some()) {
        return Err(
            "Las opciones --clave y --autor en 'lux compilar' requieren --firmar o --blindar"
                .to_string(),
        );
    }
    let entrada = posicionales
        .first()
        .cloned()
        .unwrap_or_else(|| "programa.lux".to_string());
    let salida = if let Some(s) = salida_flag {
        s
    } else if let Some(s_pos) = posicionales.get(1) {
        if blindar && !s_pos.ends_with(".luxb") {
            std::path::Path::new(s_pos)
                .with_extension("luxb")
                .to_string_lossy()
                .into_owned()
        } else {
            s_pos.clone()
        }
    } else if blindar {
        "salida.luxb".to_string()
    } else {
        "salida.wasm".to_string()
    };

    if let Some(ref fuente) = fuente_cred {
        println!("1. Cargando módulos y parseando {}...", entrada);
        println!("2. Verificando tipos y permisos (pide)...");
        println!("3. Compilando y blindando en bóveda .luxb...");
        let (mut wasm_bytes, caps) = compilar_desde_archivo(&entrada)?;
        if firmar {
            let (firmado, _, _) = firmar_wasm_automatico(
                &wasm_bytes,
                clave.as_deref().map(std::path::Path::new),
                autor.as_deref(),
            )?;
            wasm_bytes = firmado;
        }
        let (boveda_bytes, rep) = sellar_wasm_a_boveda_cli(
            &wasm_bytes,
            fuente,
            clave.as_deref().map(std::path::Path::new),
            autor.as_deref(),
            None,
        )?;
        boveda::limpiar_memoria_volatil(&mut wasm_bytes);
        escribir_archivo_atomico(std::path::Path::new(&salida), &boveda_bytes)?;
        let resumen = caps.serializar_permisos();
        println!(
            "¡Listo! Bóveda .luxb generada en {} ({} bytes) | Permisos: {}",
            salida,
            boveda_bytes.len(),
            resumen
        );
        println!(
            "Bóveda .luxb sellada: autor='{}' | firmante={} | modo={}",
            rep.autor,
            rep.id_firmante,
            modo_boveda_str(rep.modo)
        );
        Ok(())
    } else {
        if target == codegen::TargetCompilacion::Edge
            && salida.to_ascii_lowercase().ends_with(".luxb")
        {
            return Err(
                "No se puede usar salida '.luxb' con '--target edge'; especifica un destino '.wasm'"
                    .to_string(),
            );
        }
        compilar_archivo_con_opciones(
            &entrada,
            &salida,
            false,
            firmar,
            clave.as_deref(),
            autor.as_deref(),
            target,
        )
    }
}

fn validar_sello_antes_de_cargar_wasm(
    bytes: &[u8],
    politica: &PoliticaFirmaWasm,
    ruta: &str,
) -> Result<(), String> {
    match sello::verificar_wasm(bytes, politica.clave_publica.as_ref())? {
        sello::EstadoSello::Valido(_) => Ok(()),
        sello::EstadoSello::SinSello => {
            if politica.requiere_firma() {
                Err(format!(
                    "Ejecución bloqueada: '{}' no tiene firma criptográfica Ed25519 (sección '{}' ausente)",
                    ruta,
                    sello::SECCION_SELLO
                ))
            } else {
                Ok(())
            }
        }
    }
}

fn escribir_archivo_atomico(destino: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let padre = destino
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let nombre = destino
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("modulo.wasm");
    let tmp = padre.join(format!(".{}.tmp.{}", nombre, std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| {
        format!(
            "No se pudo escribir archivo temporal '{}': {}",
            tmp.display(),
            e
        )
    })?;
    if let Err(e) = fs::rename(&tmp, destino) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "No se pudo reemplazar atómicamente '{}': {}",
            destino.display(),
            e
        ));
    }
    Ok(())
}

fn ejecutar_cli_firmar(args: &[String]) -> Result<(), String> {
    let mut archivo: Option<String> = None;
    let mut clave: Option<String> = None;
    let mut autor: Option<String> = None;
    let mut salida: Option<String> = None;
    let mut i = 0usize;

    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux firmar <archivo.wasm> [--clave <ruta>] [--autor <texto>] [--salida <ruta>]"
                );
                return Ok(());
            }
            "--clave" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de clave privada tras --clave")?;
                clave = Some(val);
                i += 2;
            }
            "--autor" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el nombre de autor tras --autor")?;
                autor = Some(val);
                i += 2;
            }
            "--salida" | "-o" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de salida tras --salida")?;
                salida = Some(val);
                i += 2;
            }
            arg if arg.starts_with("--") => {
                return Err(format!("Opción desconocida para 'lux firmar': '{}'", arg));
            }
            arg => {
                if archivo.is_none() {
                    archivo = Some(arg.to_string());
                } else {
                    return Err(format!("Argumento inesperado en 'lux firmar': '{}'", arg));
                }
                i += 1;
            }
        }
    }

    let ruta_entrada = archivo.ok_or(
        "Uso: lux firmar <archivo.wasm> [--clave <ruta>] [--autor <texto>] [--salida <ruta>]",
    )?;
    let bytes = fs::read(&ruta_entrada)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta_entrada, e))?;
    let identidad = cargar_o_crear_identidad_cli(clave)?;
    let autor_final = autor.as_deref().unwrap_or(sello::AUTOR_POR_DEFECTO);
    let firmado = sello::firmar_wasm(&bytes, &identidad, autor_final)?;

    let destino = salida.unwrap_or_else(|| ruta_entrada.clone());
    escribir_archivo_atomico(std::path::Path::new(&destino), &firmado)?;

    if let sello::EstadoSello::Valido(info) = sello::verificar_wasm(&firmado, None)? {
        println!(
            "Binario WASM firmado: {} ({} bytes)",
            destino,
            firmado.len()
        );
        println!("  Autor       : {}", info.autor);
        println!("  ID firmante : {}", info.id_firmante);
        println!("  Timestamp   : {} (Unix)", info.timestamp_unix);
        println!("  SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
    }
    Ok(())
}

fn ejecutar_cli_verificar(args: &[String]) -> Result<(), String> {
    let mut archivo: Option<String> = None;
    let mut clave_pub_spec: Option<String> = None;
    let mut i = 0usize;

    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux verificar <archivo.wasm|.luxb> [--clave-publica <@hex|hex|ruta>]"
                );
                return Ok(());
            }
            "--clave-publica" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la clave pública o ruta tras --clave-publica")?;
                clave_pub_spec = Some(val);
                i += 2;
            }
            arg if arg.starts_with("--") => {
                return Err(format!(
                    "Opción desconocida para 'lux verificar': '{}'",
                    arg
                ));
            }
            arg => {
                if archivo.is_none() {
                    archivo = Some(arg.to_string());
                } else {
                    return Err(format!(
                        "Argumento inesperado en 'lux verificar': '{}'",
                        arg
                    ));
                }
                i += 1;
            }
        }
    }

    let ruta = archivo
        .ok_or("Uso: lux verificar <archivo.wasm|.luxb> [--clave-publica <@hex|hex|ruta>]")?;
    let clave_esperada = clave_pub_spec
        .as_deref()
        .map(sello::parsear_clave_publica)
        .transpose()?;
    let bytes = fs::read(&ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;

    if boveda::es_boveda_lux(&bytes) {
        let info = boveda::inspeccionar_boveda(&bytes, clave_esperada.as_ref())?;
        imprimir_reporte_boveda_texto(&ruta, &info, clave_esperada.as_ref());
        if clave_esperada.is_none() {
            println!(
                "Nota          : se verificó integridad Ed25519 con la clave incrustada; pasa --clave-publica <@hex|ruta> para validar una identidad confiable"
            );
        }
        return Ok(());
    }
    if ruta.ends_with(".luxb") {
        return Err(format!(
            "El archivo '{}' no tiene cabecera válida .luxb",
            ruta
        ));
    }

    match sello::verificar_wasm(&bytes, clave_esperada.as_ref())? {
        sello::EstadoSello::SinSello => Err(format!(
            "El archivo '{}' no tiene sello criptográfico Ed25519 (sección '{}' ausente)",
            ruta,
            sello::SECCION_SELLO
        )),
        sello::EstadoSello::Valido(info) => {
            println!("Estado      : VÁLIDO (Ed25519 + SHA-256)");
            println!("Archivo     : {}", ruta);
            println!("Autor       : {}", info.autor);
            println!("ID firmante : {}", info.id_firmante);
            println!("SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
            println!("Timestamp   : {} (Unix)", info.timestamp_unix);
            if clave_esperada.is_some() {
                println!("Confianza   : coincide exactamente con la clave pública esperada");
            } else {
                println!(
                    "Nota        : se verificó integridad con la clave incrustada; pasa --clave-publica <@hex|ruta> para validar una identidad confiable"
                );
            }
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn ejecutar_binario_desde_bytes(
    bytes: Vec<u8>,
    ruta_display: &str,
    prog_args: Vec<String>,
    limites: ejecutor::LimitesEjecucion,
    politica: &PoliticaFirmaWasm,
    permisos_permitidos: Option<&[String]>,
    permisos_bloqueados: Option<&[String]>,
    fuente_cred: Option<&boveda::FuenteCredencial>,
    entorno: Option<std::collections::BTreeMap<String, String>>,
    capturar: bool,
) -> Result<String, String> {
    if boveda::es_boveda_lux(&bytes) {
        // 1. Verificar firma Ed25519 y clave esperada ANTES de descifrar ni derivar claves.
        let rep = boveda::inspeccionar_boveda(&bytes, politica.clave_publica.as_ref())?;
        // 2. Verificar permisos_aad contra restricciones/políticas ANTES de descifrar.
        let caps = permisos_a_capacidades(Some(&rep.permisos_aad));
        manifiesto::validar_politica_permisos_completa(
            &caps,
            permisos_permitidos,
            permisos_bloqueados,
        )?;
        // 3. Cargar credencial segura y abrir bóveda en BufferSecreto.
        let fuente = fuente_cred.ok_or_else(|| {
            format!(
                "Se requiere credencial para descifrar '{}' (usa --llave-archivo, --llave-env, --frase-env o --llave-remota)",
                ruta_display
            )
        })?;
        let huella_boveda = boveda::huella_boveda_sha256(&bytes);
        let cred =
            boveda::cargar_credencial_para_boveda(fuente, Some(&huella_boveda), entorno.as_ref())?;
        let descifrado = boveda::abrir_boveda(
            &bytes,
            cred.como_credencial()?,
            politica.clave_publica.as_ref(),
        )?;
        drop(cred);
        if descifrado.reporte != rep {
            return Err("Inconsistencia interna en cabecera de bóveda .luxb".to_string());
        }
        let cfg_exec = ejecutor::ConfigEjecucion {
            limites,
            entorno: entorno.unwrap_or_default(),
        };
        if capturar {
            ejecutor::ejecutar_wasm_boveda_capturado_con_config(
                descifrado, &caps, prog_args, "", cfg_exec,
            )
        } else {
            ejecutor::ejecutar_wasm_boveda_con_config(descifrado, &caps, prog_args, cfg_exec)?;
            Ok(String::new())
        }
    } else {
        if ruta_display.ends_with(".luxb") {
            return Err(format!(
                "El archivo '{}' no tiene cabecera válida de bóveda .luxb",
                ruta_display
            ));
        }
        validar_sello_antes_de_cargar_wasm(&bytes, politica, ruta_display)?;
        let rep = inspeccionar_wasm(&bytes)?;
        if !rep.inconsistencias_permisos.is_empty() {
            return Err(format!(
                "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                ruta_display,
                rep.inconsistencias_permisos.join("; ")
            ));
        }
        let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
        manifiesto::validar_politica_permisos_completa(
            &caps,
            permisos_permitidos,
            permisos_bloqueados,
        )?;
        let cfg_exec = ejecutor::ConfigEjecucion {
            limites,
            entorno: entorno.unwrap_or_default(),
        };
        if capturar {
            ejecutor::ejecutar_wasm_capturado_con_config(&bytes, &caps, prog_args, "", cfg_exec)
        } else {
            ejecutor::ejecutar_wasm_con_config(&bytes, &caps, prog_args, cfg_exec)?;
            Ok(String::new())
        }
    }
}

fn ejecutar_archivo_con_politica(
    entrada: &str,
    prog_args: Vec<String>,
    limites: ejecutor::LimitesEjecucion,
    politica: &PoliticaFirmaWasm,
) -> Result<(), String> {
    if entrada.ends_with(".wasm") || entrada.ends_with(".luxb") {
        let bytes =
            fs::read(entrada).map_err(|e| format!("No se pudo leer '{}': {}", entrada, e))?;
        let _ = ejecutar_binario_desde_bytes(
            bytes, entrada, prog_args, limites, politica, None, None, None, None, false,
        )?;
        Ok(())
    } else {
        let (wasm_bytes, caps) = compilar_desde_archivo(entrada)?;
        if politica.requiere_firma() {
            validar_sello_antes_de_cargar_wasm(&wasm_bytes, politica, entrada)?;
        }
        ejecutor::ejecutar_wasm_con_limites(&wasm_bytes, &caps, prog_args, limites)
    }
}

fn destino_salida_construir(
    cfg: &manifiesto::ConfigResueltaProyecto,
    debe_blindar: bool,
    salida_cli: Option<std::path::PathBuf>,
) -> std::path::PathBuf {
    if let Some(s) = salida_cli {
        s
    } else if debe_blindar && !cfg.salida.to_string_lossy().ends_with(".luxb") {
        cfg.salida.with_extension("luxb")
    } else {
        cfg.salida.clone()
    }
}

fn ejecutar_cli_construir(args: &[String]) -> Result<(), String> {
    ejecutar_cli_construir_en(args, std::path::Path::new("."))
}

fn ejecutar_cli_construir_en(args: &[String], dir_actual: &std::path::Path) -> Result<(), String> {
    let mut manifiesto_ruta: Option<String> = None;
    let mut perfil: Option<String> = None;
    let mut salida_cli: Option<String> = None;
    let mut verificar = false;
    let mut firmar_cli: Option<bool> = None;
    let mut blindar_cli: Option<bool> = None;
    let mut selector = SelectorCredencialCli::default();
    let mut clave_cli: Option<String> = None;
    let mut autor_cli: Option<String> = None;
    let mut target_cli: Option<codegen::TargetCompilacion> = None;

    let mut i = 0;
    while i < args.len() {
        if selector.intentar_consumir(args, &mut i)? {
            continue;
        }
        match args[i].as_str() {
            "--target" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el target tras --target (usa 'wasm' o 'edge')")?;
                target_cli = Some(codegen::TargetCompilacion::desde_str(&val)?);
                i += 2;
            }
            arg if arg.starts_with("--target=") => {
                let val = arg.trim_start_matches("--target=");
                target_cli = Some(codegen::TargetCompilacion::desde_str(val)?);
                i += 1;
            }
            "--manifiesto" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta tras --manifiesto")?;
                manifiesto_ruta = Some(val);
                i += 2;
            }
            "--perfil" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el nombre de perfil tras --perfil")?;
                perfil = Some(val);
                i += 2;
            }
            "--salida" | "-o" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de archivo tras --salida")?;
                salida_cli = Some(val);
                i += 2;
            }
            "--verificar" | "--check" => {
                verificar = true;
                i += 1;
            }
            "--firmar" => {
                firmar_cli = Some(true);
                i += 1;
            }
            "--sin-firma" => {
                firmar_cli = Some(false);
                i += 1;
            }
            "--blindar" => {
                blindar_cli = Some(true);
                i += 1;
            }
            "--sin-blindar" => {
                blindar_cli = Some(false);
                i += 1;
            }
            "--clave" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de clave privada tras --clave")?;
                clave_cli = Some(val);
                i += 2;
            }
            "--autor" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el texto de autor tras --autor")?;
                autor_cli = Some(val);
                i += 2;
            }
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux construir [--manifiesto <ruta>] [--perfil <nombre>] [--salida <ruta>] [--target <wasm|edge>] [--verificar] [--firmar|--sin-firma] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave <ruta>] [--autor <texto>]"
                );
                return Ok(());
            }
            arg if arg.starts_with('-') => {
                return Err(format!(
                    "Opción desconocida para 'lux construir': '{}'",
                    arg
                ));
            }
            arg => {
                return Err(format!(
                    "Argumento posicional inesperado en 'lux construir': '{}' (usa --manifiesto <ruta>)",
                    arg
                ));
            }
        }
    }

    if selector.es_modo_remoto() {
        return Err(
            "Las opciones de desbloqueo remoto (--llave-remota, --servidor-pub, --identidad-nodo, --relay-boveda) son solo para 'lux ejecutar'/'lux correr'"
                .to_string(),
        );
    }
    let cli_cred = selector.a_fuente_en(dir_actual)?;
    let ruta_man = match manifiesto_ruta {
        Some(r) => resolver_ruta_cli_en(&r, dir_actual),
        None => manifiesto::buscar_manifiesto(dir_actual).ok_or_else(|| {
            "No se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)"
                .to_string()
        })?,
    };

    let (man, ruta_man_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man)?;
    let cfg = manifiesto::resolver_proyecto(&man, &ruta_man_abs, perfil.as_deref())?;
    let target_efectivo = target_cli.unwrap_or(cfg.target);

    let (mut wasm_bytes, caps, programa) = compilar_desde_archivo_con_dependencias(
        &cfg.entrada.to_string_lossy(),
        target_efectivo,
        &cfg.dependencias,
    )?;
    manifiesto::validar_politica_permisos_completa(
        &caps,
        cfg.permisos_permitidos.as_deref(),
        cfg.permisos_bloqueados.as_deref(),
    )?;

    let debe_firmar = firmar_cli.or_else(env_firmar_activo).unwrap_or(cfg.firmar);
    let debe_blindar = blindar_cli.unwrap_or(cfg.blindar);
    if !debe_blindar && cli_cred.is_some() {
        return Err(
            "Las opciones --llave-archivo, --llave-env y --frase-env en 'lux construir' requieren --blindar o blindar = true en lux.toml"
                .to_string(),
        );
    }

    let clave_efectiva = clave_cli
        .map(|s| resolver_ruta_cli_en(&s, dir_actual))
        .or_else(|| cfg.clave_firma.clone());
    let autor_efectivo = autor_cli.or_else(|| cfg.autor_firma.clone());
    let fuente_efectiva = match cli_cred {
        Some(f) => Some(f),
        None => fuente_credencial_manifiesto(&cfg)?,
    };

    let info_firma = if debe_firmar {
        let (firmado, id_firmante, autor_txt) = firmar_wasm_automatico(
            &wasm_bytes,
            clave_efectiva.as_deref(),
            autor_efectivo.as_deref(),
        )?;
        wasm_bytes = firmado;
        Some((id_firmante, autor_txt))
    } else {
        None
    };

    let salida_cli_path = salida_cli.map(|s| resolver_ruta_cli_en(&s, dir_actual));
    let destino = destino_salida_construir(&cfg, debe_blindar, salida_cli_path);
    let debe_generar_boveda = debe_blindar
        || destino
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("luxb"));
    if target_efectivo == codegen::TargetCompilacion::Edge && debe_generar_boveda {
        return Err(
            "Target 'edge' es incompatible con construcción blindada (.luxb); usa target = \"wasm\" o elimina --blindar"
                .to_string(),
        );
    }

    let resumen_permisos = caps.serializar_permisos();
    let etiqueta_perfil = cfg.perfil_activo.as_deref().unwrap_or("por_defecto");

    if verificar {
        if debe_generar_boveda {
            let fuente = fuente_efectiva.as_ref().ok_or(
                "Construcción blindada (.luxb) requiere credencial (--llave-archivo, --llave-env o --frase-env)"
                    .to_string(),
            )?;
            let _ = boveda::cargar_credencial_desde_fuente(fuente, Some(&cfg.entorno))?;
        }
        let info_edge =
            emitir_puente_edge_si_aplica(target_efectivo, &destino, &programa, &caps, false)?;
        let sufijo_edge = match info_edge {
            Some((ruta_mjs, bytes_mjs)) => {
                format!(" + {} bytes ESM ({})", bytes_mjs, ruta_mjs.display())
            }
            None => String::new(),
        };
        println!(
            "[Construir] Verificación OK: {} v{} (perfil: {} | target: {}) | entrada: {} | {} bytes WASM{} | Permisos: {}",
            cfg.nombre,
            cfg.version,
            etiqueta_perfil,
            target_efectivo.como_str(),
            cfg.entrada.display(),
            wasm_bytes.len(),
            sufijo_edge,
            resumen_permisos
        );
        return Ok(());
    }

    if let Some(padre) = destino.parent() {
        if !padre.as_os_str().is_empty() {
            fs::create_dir_all(padre).map_err(|e| {
                format!(
                    "No se pudo crear el directorio '{}': {}",
                    padre.display(),
                    e
                )
            })?;
        }
    }

    if debe_generar_boveda {
        let fuente = fuente_efectiva.ok_or(
            "Construcción blindada (.luxb) requiere credencial (--llave-archivo, --llave-env o --frase-env)"
                .to_string(),
        )?;
        let (boveda_bytes, rep) = sellar_wasm_a_boveda_cli(
            &wasm_bytes,
            &fuente,
            clave_efectiva.as_deref(),
            autor_efectivo.as_deref(),
            Some(&cfg.entorno),
        )?;
        boveda::limpiar_memoria_volatil(&mut wasm_bytes);
        escribir_archivo_atomico(&destino, &boveda_bytes)?;
        println!(
            "[Construir] {} v{} (perfil: {}) -> {} ({} bytes .luxb) | Permisos: {}",
            cfg.nombre,
            cfg.version,
            etiqueta_perfil,
            destino.display(),
            boveda_bytes.len(),
            resumen_permisos
        );
        println!(
            "Bóveda .luxb sellada: autor='{}' | firmante={} | modo={}",
            rep.autor,
            rep.id_firmante,
            modo_boveda_str(rep.modo)
        );
        return Ok(());
    }

    fs::write(&destino, &wasm_bytes)
        .map_err(|e| format!("No se pudo escribir '{}': {}", destino.display(), e))?;
    let info_edge =
        emitir_puente_edge_si_aplica(target_efectivo, &destino, &programa, &caps, true)?;

    println!(
        "[Construir] {} v{} (perfil: {}) -> {} ({} bytes) | Permisos: {}",
        cfg.nombre,
        cfg.version,
        etiqueta_perfil,
        destino.display(),
        wasm_bytes.len(),
        resumen_permisos
    );
    if let Some((ruta_mjs, bytes_mjs)) = info_edge {
        println!(
            "[Construir] Puente ESM edge -> {} ({} bytes)",
            ruta_mjs.display(),
            bytes_mjs
        );
    }
    if let Some((id_firmante, autor_txt)) = info_firma {
        println!(
            "Sello Ed25519 (lux.sello) aplicado: autor='{}' | firmante={}",
            autor_txt, id_firmante
        );
    }
    Ok(())
}

fn necesita_recompilar_manifiesto(
    entrada: &std::path::Path,
    ruta_manifiesto: &std::path::Path,
    salida: &std::path::Path,
) -> bool {
    if !salida.is_file() {
        return true;
    }
    let Ok(meta_salida) = fs::metadata(salida) else {
        return true;
    };
    let Ok(mtime_salida) = meta_salida.modified() else {
        return true;
    };
    let mas_reciente = |p: &std::path::Path| -> bool {
        match fs::metadata(p).and_then(|m| m.modified()) {
            Ok(t) => t > mtime_salida,
            Err(_) => true,
        }
    };
    mas_reciente(entrada) || mas_reciente(ruta_manifiesto)
}

fn ejecutar_cli_ejecutar_en(args: &[String], dir_actual: &std::path::Path) -> Result<(), String> {
    let _ = ejecutar_cli_ejecutar_capturado_en(args, dir_actual, false)?;
    Ok(())
}

fn ejecutar_cli_ejecutar_capturado_en(
    args: &[String],
    dir_actual: &std::path::Path,
    capturar: bool,
) -> Result<String, String> {
    let mut max_memoria_cli: Option<usize> = None;
    let mut max_pasos_cli: Option<u64> = None;
    let mut politica = PoliticaFirmaWasm::default();
    let mut manifiesto_ruta: Option<String> = None;
    let mut perfil: Option<String> = None;
    let mut selector = SelectorCredencialCli::default();
    let mut entrada_posicional: Option<String> = None;
    let mut prog_args: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        if selector.intentar_consumir(args, &mut i)? {
            continue;
        }
        match args[i].as_str() {
            "--max-memoria" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el valor en MB para --max-memoria")?;
                let mb = ejecutor::parsear_max_memoria_mb(val, "--max-memoria")?;
                max_memoria_cli = Some(mb);
                i += 2;
            }
            "--max-pasos" | "--max-combustible" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el valor numérico para --max-pasos")?;
                let pasos = ejecutor::parsear_max_pasos(val, "--max-pasos")?;
                max_pasos_cli = Some(pasos);
                i += 2;
            }
            "--exigir-firma" => {
                politica.exigir_firma = true;
                i += 1;
            }
            "--clave-publica" => {
                let spec = args
                    .get(i + 1)
                    .ok_or("Falta la clave pública o ruta tras --clave-publica")?;
                politica.clave_publica = Some(sello::parsear_clave_publica(spec)?);
                politica.exigir_firma = true;
                i += 2;
            }
            "--manifiesto" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta tras --manifiesto")?;
                manifiesto_ruta = Some(val);
                i += 2;
            }
            "--perfil" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el nombre de perfil tras --perfil")?;
                perfil = Some(val);
                i += 2;
            }
            "--" => {
                i += 1;
                prog_args.extend(args[i..].iter().cloned());
                break;
            }
            arg if arg.starts_with("--") => {
                if entrada_posicional.is_some() {
                    prog_args.extend(args[i..].iter().cloned());
                    break;
                }
                return Err(format!("Opción desconocida para 'lux ejecutar': '{}'", arg));
            }
            arg => {
                if entrada_posicional.is_none() {
                    entrada_posicional = Some(arg.to_string());
                    i += 1;
                } else {
                    prog_args.extend(args[i..].iter().cloned());
                    break;
                }
            }
        }
    }

    let cred_cli = selector.a_fuente_en(dir_actual)?;

    let ruta_man_opt = match manifiesto_ruta {
        Some(ref r) => {
            let p_res = resolver_ruta_cli_en(r, dir_actual);
            if !p_res.is_file() {
                return Err(format!(
                    "No se encontró el archivo de manifiesto '{}'",
                    p_res.display()
                ));
            }
            Some(p_res)
        }
        None if entrada_posicional.is_none() || perfil.is_some() => {
            manifiesto::buscar_manifiesto(dir_actual)
        }
        None => None,
    };

    if perfil.is_some() && ruta_man_opt.is_none() {
        return Err(
            "Se especificó '--perfil', pero no se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)"
                .to_string(),
        );
    }

    if let Some(ruta_man) = ruta_man_opt {
        let (man, ruta_man_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man)?;
        let cfg = manifiesto::resolver_proyecto(&man, &ruta_man_abs, perfil.as_deref())?;

        let mut limites = cfg
            .limites
            .aplicar_a(ejecutor::LimitesEjecucion::desde_entorno());
        if let Some(mb) = max_memoria_cli {
            limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
        }
        if let Some(pasos) = max_pasos_cli {
            limites.max_combustible = pasos;
        }

        let fuente_efectiva = match cred_cli {
            Some(f) => Some(f),
            None => fuente_credencial_manifiesto(&cfg)?,
        };
        let salida_objetivo = destino_salida_construir(&cfg, cfg.blindar, None);

        if let Some(ref archivo) = entrada_posicional {
            if archivo.ends_with(".wasm") || archivo.ends_with(".luxb") {
                let bytes = fs::read(archivo)
                    .map_err(|e| format!("No se pudo leer '{}': {}", archivo, e))?;
                return ejecutar_binario_desde_bytes(
                    bytes,
                    archivo,
                    prog_args,
                    limites,
                    &politica,
                    cfg.permisos_permitidos.as_deref(),
                    cfg.permisos_bloqueados.as_deref(),
                    fuente_efectiva.as_ref(),
                    Some(cfg.entorno),
                    capturar,
                );
            } else {
                let (wasm_bytes, caps, _) = compilar_desde_archivo_con_dependencias(
                    archivo,
                    codegen::TargetCompilacion::Wasm,
                    &cfg.dependencias,
                )?;
                manifiesto::validar_politica_permisos_completa(
                    &caps,
                    cfg.permisos_permitidos.as_deref(),
                    cfg.permisos_bloqueados.as_deref(),
                )?;
                if politica.requiere_firma() {
                    validar_sello_antes_de_cargar_wasm(&wasm_bytes, &politica, archivo)?;
                }
                let cfg_exec = ejecutor::ConfigEjecucion {
                    limites,
                    entorno: cfg.entorno,
                };
                if capturar {
                    return ejecutor::ejecutar_wasm_capturado_con_config(
                        &wasm_bytes,
                        &caps,
                        prog_args,
                        "",
                        cfg_exec,
                    );
                } else {
                    ejecutor::ejecutar_wasm_con_config(&wasm_bytes, &caps, prog_args, cfg_exec)?;
                    return Ok(String::new());
                }
            }
        } else if necesita_recompilar_manifiesto(
            &cfg.entrada,
            &cfg.ruta_manifiesto,
            &salida_objetivo,
        ) {
            let (mut bytes, caps, _) = compilar_desde_archivo_con_dependencias(
                &cfg.entrada.to_string_lossy(),
                codegen::TargetCompilacion::Wasm,
                &cfg.dependencias,
            )?;
            manifiesto::validar_politica_permisos_completa(
                &caps,
                cfg.permisos_permitidos.as_deref(),
                cfg.permisos_bloqueados.as_deref(),
            )?;
            let es_salida_luxb = cfg.blindar
                || salida_objetivo
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("luxb"));
            if let Some(padre) = salida_objetivo.parent() {
                if !padre.as_os_str().is_empty() {
                    fs::create_dir_all(padre).map_err(|e| {
                        format!(
                            "No se pudo crear el directorio '{}': {}",
                            padre.display(),
                            e
                        )
                    })?;
                }
            }
            if es_salida_luxb {
                let fuente = fuente_efectiva.as_ref().ok_or(
                    "El proyecto requiere blindaje (.luxb) pero falta credencial (--llave-archivo, --llave-env o --frase-env)"
                        .to_string(),
                )?;
                let (bov_bytes, _) = sellar_wasm_a_boveda_cli(
                    &bytes,
                    fuente,
                    cfg.clave_firma.as_deref(),
                    cfg.autor_firma.as_deref(),
                    Some(&cfg.entorno),
                )?;
                boveda::limpiar_memoria_volatil(&mut bytes);
                escribir_archivo_atomico(&salida_objetivo, &bov_bytes)?;
                return ejecutar_binario_desde_bytes(
                    bov_bytes,
                    &salida_objetivo.to_string_lossy(),
                    prog_args,
                    limites,
                    &politica,
                    cfg.permisos_permitidos.as_deref(),
                    cfg.permisos_bloqueados.as_deref(),
                    Some(fuente),
                    Some(cfg.entorno),
                    capturar,
                );
            } else {
                if politica.requiere_firma() {
                    validar_sello_antes_de_cargar_wasm(
                        &bytes,
                        &politica,
                        &cfg.entrada.to_string_lossy(),
                    )?;
                }
                fs::write(&salida_objetivo, &bytes).map_err(|e| {
                    format!("No se pudo escribir '{}': {}", salida_objetivo.display(), e)
                })?;
                let cfg_exec = ejecutor::ConfigEjecucion {
                    limites,
                    entorno: cfg.entorno,
                };
                if capturar {
                    return ejecutor::ejecutar_wasm_capturado_con_config(
                        &bytes, &caps, prog_args, "", cfg_exec,
                    );
                } else {
                    ejecutor::ejecutar_wasm_con_config(&bytes, &caps, prog_args, cfg_exec)?;
                    return Ok(String::new());
                }
            }
        } else {
            let bytes = fs::read(&salida_objetivo)
                .map_err(|e| format!("No se pudo leer '{}': {}", salida_objetivo.display(), e))?;
            return ejecutar_binario_desde_bytes(
                bytes,
                &salida_objetivo.to_string_lossy(),
                prog_args,
                limites,
                &politica,
                cfg.permisos_permitidos.as_deref(),
                cfg.permisos_bloqueados.as_deref(),
                fuente_efectiva.as_ref(),
                Some(cfg.entorno),
                capturar,
            );
        }
    }

    let entrada = entrada_posicional.ok_or(
        "Indica un archivo .lux, .wasm o .luxb (ej: lux ejecutar programa.lux), o crea un lux.toml en el directorio actual",
    )?;
    let mut limites = ejecutor::LimitesEjecucion::desde_entorno();
    if let Some(mb) = max_memoria_cli {
        limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
    }
    if let Some(pasos) = max_pasos_cli {
        limites.max_combustible = pasos;
    }

    if entrada.ends_with(".wasm") || entrada.ends_with(".luxb") {
        let bytes =
            fs::read(&entrada).map_err(|e| format!("No se pudo leer '{}': {}", entrada, e))?;
        return ejecutar_binario_desde_bytes(
            bytes,
            &entrada,
            prog_args,
            limites,
            &politica,
            None,
            None,
            cred_cli.as_ref(),
            None,
            capturar,
        );
    }

    if capturar {
        let (wasm_bytes, caps) = compilar_desde_archivo(&entrada)?;
        if politica.requiere_firma() {
            validar_sello_antes_de_cargar_wasm(&wasm_bytes, &politica, &entrada)?;
        }
        ejecutor::ejecutar_wasm_capturado_con_limites(&wasm_bytes, &caps, prog_args, "", limites)
    } else {
        ejecutar_archivo_con_politica(&entrada, prog_args, limites, &politica)?;
        Ok(String::new())
    }
}

fn clasificar_riesgo(caps: &ast::Capacidades) -> (&'static str, Vec<String>) {
    let mut advertencias = Vec::new();
    if caps.sistema_libre {
        advertencias.push(
            "'pide sistema' sin lista blanca permite ejecutar comandos y shell arbitrarios"
                .to_string(),
        );
    }
    if caps.entorno_libre {
        advertencias.push("'pide entorno' sin lista blanca permite leer cualquier variable de entorno (incluye secretos)".to_string());
    }
    if caps.archivos_libre {
        advertencias.push(
            "'pide archivos' sin ruta restringida permite acceder a cualquier archivo del usuario"
                .to_string(),
        );
    }
    if caps.red_vpn() {
        advertencias.push(
            "'pide red \"vpn\"' (modo VPN/túnel) permite conectar a cualquier destino, incluidas direcciones internas (loopback, redes privadas, metadatos cloud) y escuchar en cualquier interfaz".to_string(),
        );
    }
    if caps.base_datos_libre {
        advertencias.push("'pide base_datos' sin ruta restringida permite acceder a cualquier base de datos SQLite del usuario".to_string());
    }
    if caps.kernel_libre {
        advertencias.push("'pide kernel' sin dirección restringida permite controlar cualquier proceso y segmento del microkernel".to_string());
    }
    if caps.luxnet_libre {
        advertencias.push("'pide luxnet' sin destino restringido permite conexiones y servidores LXP/1 hacia cualquier nodo".to_string());
    }
    if caps.puente_libre {
        advertencias.push("'pide puente' sin lista blanca restringida permite invocar cualquier binario del sistema".to_string());
    }
    if caps.docker_libre {
        advertencias.push(
            "'pide docker' sin lista blanca de imágenes permite ejecutar cualquier contenedor OCI"
                .to_string(),
        );
    }
    let riesgo = if !advertencias.is_empty() {
        "ALTO"
    } else if caps.sistema
        || caps.entorno
        || caps.archivos
        || caps.red
        || caps.base_datos
        || caps.kernel
        || caps.luxnet
        || caps.puente
        || caps.docker
    {
        "MEDIO"
    } else {
        "BAJO"
    };
    (riesgo, advertencias)
}

fn escapar_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r#"\\"#),
            '\n' => out.push_str(r#"\n"#),
            '\r' => out.push_str(r#"\r"#),
            '\t' => out.push_str(r#"\t"#),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn lista_json(items: &[String]) -> String {
    let partes: Vec<String> = items
        .iter()
        .map(|s| format!("\"{}\"", escapar_json(s)))
        .collect();
    format!("[{}]", partes.join(", "))
}

fn formatear_sello_json(reporte: Option<&WasmReporte>) -> String {
    let Some(rep) = reporte else {
        return "null".to_string();
    };
    match &rep.sello_lux {
        Ok(sello::EstadoSello::SinSello) => concat!(
            "{",
            "\"presente\": false, ",
            "\"valido\": false, ",
            "\"estado\": \"sin_sello\", ",
            "\"autor\": null, ",
            "\"id_firmante\": null, ",
            "\"timestamp_unix\": null, ",
            "\"sha256_contenido\": null, ",
            "\"error\": null",
            "}"
        )
        .to_string(),
        Ok(sello::EstadoSello::Valido(info)) => format!(
            "{{\"presente\": true, \"valido\": true, \"estado\": \"valido\", \"autor\": \"{}\", \"id_firmante\": \"{}\", \"timestamp_unix\": {}, \"sha256_contenido\": \"{}\", \"error\": null}}",
            escapar_json(&info.autor),
            escapar_json(&info.id_firmante),
            info.timestamp_unix,
            luxnet::a_hex(&info.sha256_contenido)
        ),
        Err(err) => format!(
            "{{\"presente\": true, \"valido\": false, \"estado\": \"invalido\", \"autor\": null, \"id_firmante\": null, \"timestamp_unix\": null, \"sha256_contenido\": null, \"error\": \"{}\"}}",
            escapar_json(err)
        ),
    }
}

fn formatear_capacidades_json(caps: &ast::Capacidades) -> String {
    format!(
        concat!(
            "{{\n",
            "    \"consola\": {},\n",
            "    \"teclado\": {},\n",
            "    \"tiempo\": {},\n",
            "    \"cronos\": {},\n",
            "    \"cripto\": {},\n",
            "    \"estado\": {},\n",
            "    \"archivos\": {{\"activo\": {}, \"libre\": {}, \"rutas\": {}}},\n",
            "    \"sistema\": {{\"activo\": {}, \"libre\": {}, \"comandos\": {}}},\n",
            "    \"entorno\": {{\"activo\": {}, \"libre\": {}, \"variables\": {}}},\n",
            "    \"red\": {{\"activo\": {}, \"libre\": {}, \"destinos\": {}}},\n",
            "    \"base_datos\": {{\"activo\": {}, \"libre\": {}, \"rutas\": {}}},\n",
            "    \"kernel\": {{\"activo\": {}, \"libre\": {}, \"direcciones\": {}}},\n",
            "    \"luxnet\": {{\"activo\": {}, \"libre\": {}, \"destinos\": {}}}\n",
            "  }}"
        ),
        caps.consola,
        caps.teclado,
        caps.tiempo,
        caps.cronos,
        caps.cripto,
        caps.estado,
        caps.archivos,
        caps.archivos_libre,
        lista_json(&caps.rutas_archivos),
        caps.sistema,
        caps.sistema_libre,
        lista_json(&caps.comandos_sistema),
        caps.entorno,
        caps.entorno_libre,
        lista_json(&caps.vars_entorno),
        caps.red,
        caps.red_libre,
        lista_json(&caps.destinos_red),
        caps.base_datos,
        caps.base_datos_libre,
        lista_json(&caps.rutas_base_datos),
        caps.kernel,
        caps.kernel_libre,
        lista_json(&caps.rutas_kernel),
        caps.luxnet,
        caps.luxnet_libre,
        lista_json(&caps.destinos_luxnet),
    )
}

fn formatear_auditoria_json_boveda(
    ruta: &str,
    caps: &ast::Capacidades,
    rep: &boveda::ReporteBoveda,
) -> String {
    let (riesgo, advertencias) = clasificar_riesgo(caps);
    let boveda_json = format!(
        "{{\"version\": {}, \"firma_valida\": true, \"autor\": \"{}\", \"id_firmante\": \"{}\", \"clave_publica\": \"{}\", \"modo\": \"{}\", \"iteraciones_pbkdf2\": {}, \"tamano_bloque_padding\": {}, \"timestamp_unix\": {}, \"permisos_aad\": \"{}\", \"tamano_ciphertext\": {}, \"tamano_total_boveda\": {}}}",
        rep.version,
        escapar_json(&rep.autor),
        escapar_json(&rep.id_firmante),
        luxnet::a_hex(&rep.clave_pub_ed25519),
        modo_boveda_str(rep.modo),
        rep.iteraciones_pbkdf2,
        rep.tamano_bloque_padding,
        rep.timestamp_unix,
        escapar_json(&rep.permisos_aad),
        rep.tamano_ciphertext,
        rep.tamano_total_boveda,
    );
    let sello_json = format!(
        "{{\"presente\": true, \"valido\": true, \"estado\": \"valido\", \"autor\": \"{}\", \"id_firmante\": \"{}\", \"timestamp_unix\": {}, \"sha256_contenido\": null, \"error\": null}}",
        escapar_json(&rep.autor),
        escapar_json(&rep.id_firmante),
        rep.timestamp_unix
    );
    format!(
        "{{\n  \"archivo\": \"{}\",\n  \"formato\": \"luxb\",\n  \"riesgo\": \"{}\",\n  \"boveda_bytes\": {},\n  \"wasm_bytes\": {},\n  \"etiqueta_compilador\": null,\n  \"boveda\": {},\n  \"sello_criptografico\": {},\n  \"capacidades\": {},\n  \"advertencias\": {}\n}}",
        escapar_json(ruta),
        riesgo,
        rep.tamano_total_boveda,
        rep.tamano_total_boveda,
        boveda_json,
        sello_json,
        formatear_capacidades_json(caps),
        lista_json(&advertencias),
    )
}

fn formatear_auditoria_json_con_reporte(
    ruta: &str,
    caps: &ast::Capacidades,
    bytes_wasm: usize,
    reporte: Option<&WasmReporte>,
) -> String {
    let (riesgo, advertencias) = clasificar_riesgo(caps);
    let etiqueta_compilador = reporte
        .and_then(|r| r.firma_lux.as_deref())
        .map(|f| format!("\"{}\"", escapar_json(f)))
        .unwrap_or_else(|| "null".to_string());
    let sello_json = formatear_sello_json(reporte);
    format!(
        "{{\n  \"archivo\": \"{}\",\n  \"riesgo\": \"{}\",\n  \"wasm_bytes\": {},\n  \"etiqueta_compilador\": {},\n  \"sello_criptografico\": {},\n  \"capacidades\": {},\n  \"advertencias\": {}\n}}",
        escapar_json(ruta),
        riesgo,
        bytes_wasm,
        etiqueta_compilador,
        sello_json,
        formatear_capacidades_json(caps),
        lista_json(&advertencias),
    )
}

#[cfg(test)]
fn formatear_auditoria_json(ruta: &str, caps: &ast::Capacidades, bytes_wasm: usize) -> String {
    formatear_auditoria_json_con_reporte(ruta, caps, bytes_wasm, None)
}

struct ResultadoPrueba {
    archivo: String,
    ok: bool,
    duracion_ms: u128,
    riesgo: String,
    error: Option<String>,
}

fn es_archivo_prueba(nombre: &str) -> bool {
    nombre.ends_with(".lux")
        && (nombre.starts_with("test_")
            || nombre.starts_with("prueba_")
            || nombre.ends_with("_test.lux")
            || nombre.ends_with("_prueba.lux"))
}

fn descubrir_pruebas_dir(
    dir: &std::path::Path,
    acc: &mut Vec<std::path::PathBuf>,
) -> Result<(), String> {
    let entradas = fs::read_dir(dir)
        .map_err(|e| format!("No se pudo leer el directorio '{}': {}", dir.display(), e))?;
    for entrada in entradas {
        let entrada = entrada.map_err(|e| format!("Error leyendo directorio: {}", e))?;
        let ruta = entrada.path();
        let nombre = entrada.file_name().to_string_lossy().to_string();
        if ruta.is_dir() {
            if matches!(nombre.as_str(), ".git" | "target" | "node_modules") {
                continue;
            }
            descubrir_pruebas_dir(&ruta, acc)?;
        } else if ruta.is_file() && es_archivo_prueba(&nombre) {
            acc.push(ruta);
        }
    }
    Ok(())
}

fn descubrir_pruebas(objetivo: &str) -> Result<Vec<std::path::PathBuf>, String> {
    let p = std::path::Path::new(objetivo);
    if !p.exists() {
        return Err(format!("La ruta '{}' no existe", objetivo));
    }
    let mut archivos = Vec::new();
    if p.is_file() {
        archivos.push(p.to_path_buf());
    } else {
        descubrir_pruebas_dir(p, &mut archivos)?;
    }
    archivos.sort();
    Ok(archivos)
}

fn ejecutar_suite_pruebas(
    objetivo: &str,
    limites: ejecutor::LimitesEjecucion,
) -> Result<Vec<ResultadoPrueba>, String> {
    let archivos = descubrir_pruebas(objetivo)?;
    if archivos.is_empty() {
        return Err(format!(
            "No se encontraron pruebas en '{}' (usa nombres como test_*.lux o prueba_*.lux)",
            objetivo
        ));
    }
    let mut resultados = Vec::with_capacity(archivos.len());
    for ruta in archivos {
        let ruta_str = ruta.to_string_lossy().to_string();
        let inicio = std::time::Instant::now();
        let (ok, riesgo, error) = match compilar_desde_archivo(&ruta_str) {
            Ok((wasm_bytes, caps)) => {
                let (nivel, _) = clasificar_riesgo(&caps);
                match ejecutor::ejecutar_wasm_capturado_con_limites(
                    &wasm_bytes,
                    &caps,
                    Vec::new(),
                    "",
                    limites,
                ) {
                    Ok(_) => (true, nivel.to_string(), None),
                    Err(e) => (false, nivel.to_string(), Some(e)),
                }
            }
            Err(e) => (false, "N/A".to_string(), Some(e)),
        };
        resultados.push(ResultadoPrueba {
            archivo: ruta_str,
            ok,
            duracion_ms: inicio.elapsed().as_millis(),
            riesgo,
            error,
        });
    }
    Ok(resultados)
}

fn probar_ruta(
    objetivo: &str,
    en_json: bool,
    limites: ejecutor::LimitesEjecucion,
) -> Result<(), String> {
    let resultados = ejecutar_suite_pruebas(objetivo, limites)?;
    let total = resultados.len();
    let pasaron = resultados.iter().filter(|r| r.ok).count();
    let fallaron = total - pasaron;

    if en_json {
        let items: Vec<String> = resultados
            .iter()
            .map(|r| {
                let err_json = match &r.error {
                    Some(e) => format!("\"{}\"", escapar_json(e)),
                    None => "null".to_string(),
                };
                format!(
                    "    {{\"archivo\": \"{}\", \"ok\": {}, \"duracion_ms\": {}, \"riesgo\": \"{}\", \"error\": {}}}",
                    escapar_json(&r.archivo),
                    r.ok,
                    r.duracion_ms,
                    escapar_json(&r.riesgo),
                    err_json
                )
            })
            .collect();
        println!(
            "{{\n  \"total\": {},\n  \"pasaron\": {},\n  \"fallaron\": {},\n  \"pruebas\": [\n{}\n  ]\n}}",
            total,
            pasaron,
            fallaron,
            items.join(",\n")
        );
    } else {
        println!("=== Lux Probar ({} archivo(s)) ===", total);
        for r in &resultados {
            if r.ok {
                println!(
                    "  [OK]    {} ({} ms | riesgo: {})",
                    r.archivo, r.duracion_ms, r.riesgo
                );
            } else {
                println!(
                    "  [FALLO] {} ({} ms | riesgo: {})",
                    r.archivo, r.duracion_ms, r.riesgo
                );
                if let Some(e) = &r.error {
                    println!("          -> {}", e);
                }
            }
        }
        println!(
            "Resultado: {} pasaron, {} fallaron de {} total",
            pasaron, fallaron, total
        );
    }

    if fallaron > 0 {
        Err(format!("{} prueba(s) fallaron", fallaron))
    } else {
        Ok(())
    }
}

fn imprimir_estado_sello_texto(rep: &WasmReporte) {
    println!(
        "Etiqueta del compilador (lux.firma, informativa / no criptográfica): {}",
        rep.firma_lux.as_deref().unwrap_or("(ausente)")
    );
    match &rep.sello_lux {
        Ok(sello::EstadoSello::Valido(info)) => {
            println!("Sello criptográfico Ed25519 (lux.sello): VÁLIDO");
            println!("  Autor       : {}", info.autor);
            println!("  ID firmante : {}", info.id_firmante);
            println!("  Timestamp   : {} (Unix)", info.timestamp_unix);
            println!("  SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
        }
        Ok(sello::EstadoSello::SinSello) => {
            println!(
                "Sello criptográfico Ed25519 (lux.sello): SIN SELLO (sin firma criptográfica)"
            );
        }
        Err(err) => {
            println!(
                "Sello criptográfico Ed25519 (lux.sello): INVÁLIDO ({})",
                err
            );
        }
    }
}

fn auditar_archivo(entrada: &str, en_json: bool) -> Result<(), String> {
    if entrada.ends_with(".wasm") || entrada.ends_with(".luxb") {
        let bytes =
            fs::read(entrada).map_err(|e| format!("No se pudo leer '{}': {}", entrada, e))?;
        if boveda::es_boveda_lux(&bytes) {
            let rep = boveda::inspeccionar_boveda(&bytes, None)?;
            let caps = permisos_a_capacidades(Some(&rep.permisos_aad));
            if en_json {
                println!("{}", formatear_auditoria_json_boveda(entrada, &caps, &rep));
                return Ok(());
            }
            let (riesgo, _) = clasificar_riesgo(&caps);
            println!("=== Auditoría de seguridad Lux (.luxb) ===");
            println!("Riesgo        : {}", riesgo);
            imprimir_reporte_boveda_texto(entrada, &rep, None);
            imprimir_capacidades_y_advertencias_texto(&caps);
            return Ok(());
        }
        if entrada.ends_with(".luxb") {
            return Err(format!(
                "El archivo '{}' no tiene cabecera válida de bóveda .luxb",
                entrada
            ));
        }
    }

    let (wasm_bytes, caps, reporte) = if entrada.ends_with(".wasm") {
        let bytes =
            fs::read(entrada).map_err(|e| format!("No se pudo leer '{}': {}", entrada, e))?;
        let rep = inspeccionar_wasm(&bytes)?;
        if !rep.inconsistencias_permisos.is_empty() {
            return Err(format!(
                "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                entrada,
                rep.inconsistencias_permisos.join("; ")
            ));
        }
        let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
        (bytes, caps, rep)
    } else {
        let (bytes, caps) = compilar_desde_archivo(entrada)?;
        let rep = inspeccionar_wasm(&bytes)?;
        if !rep.inconsistencias_permisos.is_empty() {
            return Err(format!(
                "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                entrada,
                rep.inconsistencias_permisos.join("; ")
            ));
        }
        (bytes, caps, rep)
    };
    if en_json {
        println!(
            "{}",
            formatear_auditoria_json_con_reporte(entrada, &caps, wasm_bytes.len(), Some(&reporte))
        );
        return Ok(());
    }
    let (riesgo, _) = clasificar_riesgo(&caps);
    println!("=== Auditoría de seguridad Lux ===");
    println!("Archivo : {}", entrada);
    println!("Riesgo  : {}", riesgo);
    println!("WASM    : {} bytes", wasm_bytes.len());
    imprimir_estado_sello_texto(&reporte);
    imprimir_capacidades_y_advertencias_texto(&caps);
    Ok(())
}

fn imprimir_capacidades_y_advertencias_texto(caps: &ast::Capacidades) {
    let (_, advertencias) = clasificar_riesgo(caps);
    println!("Permisos:");
    println!("  consola : {}", if caps.consola { "sí" } else { "no" });
    println!("  teclado : {}", if caps.teclado { "sí" } else { "no" });
    println!("  tiempo  : {}", if caps.tiempo { "sí" } else { "no" });
    println!("  cronos  : {}", if caps.cronos { "sí" } else { "no" });
    println!("  cripto  : {}", if caps.cripto { "sí" } else { "no" });
    println!(
        "  archivos: {}",
        if !caps.archivos {
            "no".to_string()
        } else if caps.archivos_libre {
            "LIBRE (sin restricción)".to_string()
        } else {
            format!("restringido a {:?}", caps.rutas_archivos)
        }
    );
    println!(
        "  base_datos: {}",
        if !caps.base_datos {
            "no".to_string()
        } else if caps.base_datos_libre {
            "LIBRE (sin restricción)".to_string()
        } else {
            format!("restringido a {:?}", caps.rutas_base_datos)
        }
    );
    println!("  estado    : {}", if caps.estado { "sí" } else { "no" });
    println!(
        "  kernel    : {}",
        if !caps.kernel {
            "no".to_string()
        } else if caps.kernel_libre {
            "LIBRE (control total del microkernel)".to_string()
        } else {
            format!("restringido a {:?}", caps.rutas_kernel)
        }
    );
    println!(
        "  luxnet    : {}",
        if !caps.luxnet {
            "no".to_string()
        } else if caps.luxnet_libre {
            "LIBRE (LXP/1 sin restricciones)".to_string()
        } else {
            format!("restringido a {:?}", caps.destinos_luxnet)
        }
    );
    println!(
        "  puente    : {}",
        if !caps.puente {
            "no".to_string()
        } else if caps.puente_libre {
            "LIBRE (cualquier runtime externo)".to_string()
        } else {
            format!("restringido a {:?}", caps.runtimes_puente)
        }
    );
    println!(
        "  docker    : {}",
        if !caps.docker {
            "no".to_string()
        } else if caps.docker_libre {
            "LIBRE (cualquier imagen OCI)".to_string()
        } else {
            format!("restringido a {:?}", caps.imagenes_docker)
        }
    );
    println!(
        "  sistema : {}",
        if !caps.sistema {
            "no".to_string()
        } else if caps.sistema_libre {
            "LIBRE (incluye shell)".to_string()
        } else {
            format!("solo comandos {:?}", caps.comandos_sistema)
        }
    );
    println!(
        "  entorno : {}",
        if !caps.entorno {
            "no".to_string()
        } else if caps.entorno_libre {
            "LIBRE (cualquier variable)".to_string()
        } else {
            format!("solo variables {:?}", caps.vars_entorno)
        }
    );
    println!(
        "  red     : {}",
        if !caps.red {
            "no".to_string()
        } else if caps.red_vpn() {
            "VPN (cualquier destino, incluye direcciones internas)".to_string()
        } else if caps.red_libre {
            "internet pública (bloquea direcciones internas; escucha solo en loopback)".to_string()
        } else {
            format!("restringido a {:?}", caps.destinos_red)
        }
    );
    if advertencias.is_empty() {
        println!("Advertencias: ninguna");
    } else {
        println!("Advertencias:");
        for adv in &advertencias {
            println!("  - {}", adv);
        }
    }
}

pub(crate) fn permisos_a_capacidades(permisos: Option<&str>) -> ast::Capacidades {
    ast::Capacidades::desde_permisos(permisos)
}

fn compilar_archivo(entrada: &str, salida: &str, modo_web: bool) -> Result<(), String> {
    compilar_archivo_con_firma(entrada, salida, modo_web, false, None, None)
}

fn compilar_archivo_con_firma(
    entrada: &str,
    salida: &str,
    modo_web: bool,
    firmar: bool,
    clave: Option<&str>,
    autor: Option<&str>,
) -> Result<(), String> {
    compilar_archivo_con_opciones(
        entrada,
        salida,
        modo_web,
        firmar,
        clave,
        autor,
        codegen::TargetCompilacion::Wasm,
    )
}

fn compilar_archivo_con_opciones(
    entrada: &str,
    salida: &str,
    modo_web: bool,
    firmar: bool,
    clave: Option<&str>,
    autor: Option<&str>,
    target: codegen::TargetCompilacion,
) -> Result<(), String> {
    println!("1. Cargando módulos y parseando {}...", entrada);
    println!("2. Verificando tipos y permisos (pide)...");
    println!("3. Compilando a WebAssembly nativo...");

    let (mut wasm_bytes, caps, programa) = compilar_desde_archivo_con_target(entrada, target)?;

    let info_firma = if firmar {
        let (firmado, id_firmante, autor_txt) =
            firmar_wasm_automatico(&wasm_bytes, clave.map(std::path::Path::new), autor)?;
        wasm_bytes = firmado;
        Some((id_firmante, autor_txt))
    } else {
        None
    };

    let destino = std::path::Path::new(salida);
    if let Some(padre) = destino.parent() {
        if !padre.as_os_str().is_empty() {
            fs::create_dir_all(padre).map_err(|e| {
                format!(
                    "No se pudo crear el directorio '{}': {}",
                    padre.display(),
                    e
                )
            })?;
        }
    }
    fs::write(destino, &wasm_bytes)
        .map_err(|e| format!("No se pudo escribir '{}': {}", salida, e))?;

    let info_edge = emitir_puente_edge_si_aplica(target, destino, &programa, &caps, true)?;
    let resumen = caps.serializar_permisos();

    println!(
        "¡Listo! Generado {} ({} bytes) | Permisos: {}",
        salida,
        wasm_bytes.len(),
        resumen
    );
    if let Some((ruta_mjs, bytes_mjs)) = info_edge {
        println!(
            "¡Listo! Puente ESM generado en {} ({} bytes)",
            ruta_mjs.display(),
            bytes_mjs
        );
    }
    if let Some((id_firmante, autor_txt)) = info_firma {
        println!(
            "Sello Ed25519 (lux.sello) aplicado: autor='{}' | firmante={}",
            autor_txt, id_firmante
        );
    }

    if modo_web {
        if caps.usa_host_lux() {
            return Err(
                "El modo 'web' solo soporta consola y teclado; usa 'lux ejecutar' para archivos, sistema o tiempo."
                    .to_string(),
            );
        }
        generar_html(&wasm_bytes, &resumen)?;
        println!("¡Listo! Generado index.html (funciona en cualquier navegador sin servidor).");
    }

    Ok(())
}

// ======================== AUDITOR DE BINARIOS WASM ========================

#[derive(Debug)]
pub(crate) struct WasmReporte {
    pub(crate) tamano: usize,
    pub(crate) permisos_lux: Option<String>,
    pub(crate) firma_lux: Option<String>,
    pub(crate) sello_lux: Result<sello::EstadoSello, String>,
    pub(crate) imports: Vec<String>,
    pub(crate) exports: Vec<String>,
    pub(crate) inconsistencias_permisos: Vec<String>,
}

pub(crate) fn inspeccionar_wasm(bytes: &[u8]) -> Result<WasmReporte, String> {
    if bytes.len() < 8 || &bytes[0..4] != b"\0asm" {
        return Err("El archivo no es un módulo WebAssembly válido".to_string());
    }

    let mut pos = 8usize;
    let mut permisos_lux = None;
    let mut firma_lux = None;
    let mut imports = Vec::new();
    let mut imports_pares: Vec<(String, String)> = Vec::new();
    let mut exports = Vec::new();

    while pos < bytes.len() {
        let id = bytes[pos];
        pos += 1;
        let sec_len = leer_u32_leb(bytes, &mut pos)? as usize;
        let sec_fin = pos
            .checked_add(sec_len)
            .ok_or("Desbordamiento de sección WASM")?;
        if sec_fin > bytes.len() {
            return Err("Sección WASM truncada".to_string());
        }

        let mut sec_pos = pos;
        match id {
            0 => {
                // Custom section
                let nombre = leer_cadena_wasm(bytes, &mut sec_pos)?;
                if nombre == "lux.permisos" {
                    let datos = &bytes[sec_pos..sec_fin];
                    permisos_lux = Some(String::from_utf8_lossy(datos).to_string());
                } else if nombre == "lux.firma" {
                    let datos = &bytes[sec_pos..sec_fin];
                    firma_lux = Some(String::from_utf8_lossy(datos).to_string());
                }
            }
            2 => {
                // Import section
                let count = leer_u32_leb(bytes, &mut sec_pos)?;
                for _ in 0..count {
                    let modulo = leer_cadena_wasm(bytes, &mut sec_pos)?;
                    let campo = leer_cadena_wasm(bytes, &mut sec_pos)?;
                    let kind = *bytes.get(sec_pos).ok_or("Import WASM truncado")?;
                    sec_pos += 1;
                    match kind {
                        0x00 => {
                            let _ = leer_u32_leb(bytes, &mut sec_pos)?;
                        }
                        0x01 => {
                            sec_pos += 1;
                            saltar_limites(bytes, &mut sec_pos)?;
                        }
                        0x02 => saltar_limites(bytes, &mut sec_pos)?,
                        0x03 => sec_pos += 2,
                        otro => return Err(format!("Tipo de import desconocido: 0x{:02x}", otro)),
                    }
                    imports.push(format!("{}.{}", modulo, campo));
                    imports_pares.push((modulo, campo));
                }
            }
            7 => {
                // Export section
                let count = leer_u32_leb(bytes, &mut sec_pos)?;
                for _ in 0..count {
                    let nombre = leer_cadena_wasm(bytes, &mut sec_pos)?;
                    let kind = *bytes.get(sec_pos).ok_or("Export WASM truncado")?;
                    sec_pos += 1;
                    let _ = leer_u32_leb(bytes, &mut sec_pos)?;
                    let etiqueta = match kind {
                        0x00 => "funcion",
                        0x01 => "tabla",
                        0x02 => "memoria",
                        0x03 => "global",
                        _ => "otro",
                    };
                    exports.push(format!("{} ({})", nombre, etiqueta));
                }
            }
            _ => {}
        }

        pos = sec_fin;
    }

    let sello_lux = sello::verificar_wasm(bytes, None);
    let caps_declaradas = permisos_a_capacidades(permisos_lux.as_deref());
    let inconsistencias_permisos = ejecutor::detectar_inconsistencias_imports_capacidades(
        imports_pares.iter().map(|(m, n)| (m.as_str(), n.as_str())),
        &caps_declaradas,
    );

    Ok(WasmReporte {
        tamano: bytes.len(),
        permisos_lux,
        firma_lux,
        sello_lux,
        imports,
        exports,
        inconsistencias_permisos,
    })
}

fn imprimir_reporte(ruta: &str, r: &WasmReporte) {
    println!("=== Auditoría de seguridad WASM: {} ===", ruta);
    println!("Tamaño: {} bytes", r.tamano);
    imprimir_estado_sello_texto(r);
    println!(
        "Metadatos lux.permisos: {}",
        r.permisos_lux
            .as_deref()
            .unwrap_or("(sin metadatos de Lux)")
    );

    if r.imports.is_empty() {
        println!("Imports reales del SO: NINGUNO (100% caja cerrada)");
    } else {
        println!("Imports reales del SO ({}):", r.imports.len());
        for imp in &r.imports {
            println!("  - {}", imp);
        }
    }

    if !r.inconsistencias_permisos.is_empty() {
        println!("ALERTA inconsistencias permisos <-> imports:");
        for inc in &r.inconsistencias_permisos {
            println!("  ! {}", inc);
        }
    }

    println!("Exports ({}):", r.exports.len());
    for exp in &r.exports {
        println!("  - {}", exp);
    }
}

fn leer_u32_leb(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
    let mut res = 0u32;
    let mut shift = 0u32;
    loop {
        let b = *bytes.get(*pos).ok_or("WASM truncado al leer LEB128")?;
        *pos += 1;
        res |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 == 0 {
            return Ok(res);
        }
        shift += 7;
        if shift >= 35 {
            return Err("Entero LEB128 inválido".to_string());
        }
    }
}

fn leer_cadena_wasm(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = leer_u32_leb(bytes, pos)? as usize;
    let fin = pos
        .checked_add(len)
        .ok_or("Desbordamiento en cadena WASM")?;
    let slice = bytes.get(*pos..fin).ok_or("Cadena WASM truncada")?;
    *pos = fin;
    String::from_utf8(slice.to_vec()).map_err(|_| "Cadena UTF-8 inválida en WASM".to_string())
}

fn saltar_limites(bytes: &[u8], pos: &mut usize) -> Result<(), String> {
    let flags = *bytes.get(*pos).ok_or("Límites WASM truncados")?;
    *pos += 1;
    let _ = leer_u32_leb(bytes, pos)?;
    if flags & 0x01 != 0 {
        let _ = leer_u32_leb(bytes, pos)?;
    }
    Ok(())
}

// ======================== GENERADOR WEB AUTOCONTENIDO ========================

fn generar_html(wasm_bytes: &[u8], permisos: &str) -> Result<(), String> {
    let bytes_js = wasm_bytes
        .iter()
        .map(|b| b.to_string())
        .collect::<Vec<_>>()
        .join(",");

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="es">
<head>
<meta charset="UTF-8">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<meta name="author" content="CARC3LT">
<title>Lux WASM</title>
<style>
  body {{ background: #0d1117; color: #e6edf3; font-family: monospace; padding: 1.5rem; margin: 0; }}
  .badge {{ display: inline-block; background: #1f2937; border: 1px solid #30363d; padding: 0.3rem 0.6rem; border-radius: 6px; color: #58a6ff; margin-bottom: 1rem; }}
  pre {{ background: #161b22; border: 1px solid #30363d; border-radius: 8px; padding: 1rem; white-space: pre-wrap; color: #3fb950; font-size: 1rem; min-height: 6rem; }}
</style>
</head>
<body>
<h3>Lux WebAssembly Runtime · CARC3LT</h3>
<div class="badge">Permisos: {permisos}</div>
<pre id="out"></pre>
<script>
const wasmBytes = new Uint8Array([{bytes_js}]);
const out = document.getElementById("out");
let memory;
let inputBuf = new Uint8Array(0);
let inputPos = 0;

const imports = {{
  wasi_snapshot_preview1: {{
    fd_write(fd, iovs, iovs_len, nwritten) {{
      const view = new DataView(memory.buffer);
      let written = 0;
      const dec = new TextDecoder();
      for (let i = 0; i < iovs_len; i++) {{
        const ptr = view.getUint32(iovs + i * 8, true);
        const len = view.getUint32(iovs + i * 8 + 4, true);
        out.textContent += dec.decode(new Uint8Array(memory.buffer, ptr, len));
        written += len;
      }}
      view.setUint32(nwritten, written, true);
      return 0;
    }},
    fd_read(fd, iovs, iovs_len, nread) {{
      const view = new DataView(memory.buffer);
      if (inputPos >= inputBuf.length) {{
        const linea = window.prompt("Entrada para Lux:");
        if (linea === null) {{
          view.setUint32(nread, 0, true);
          return 0;
        }}
        out.textContent += "> " + linea + "\n";
        inputBuf = new TextEncoder().encode(linea + "\n");
        inputPos = 0;
      }}
      let total = 0;
      const memBytes = new Uint8Array(memory.buffer);
      for (let i = 0; i < iovs_len && inputPos < inputBuf.length; i++) {{
        const ptr = view.getUint32(iovs + i * 8, true);
        const len = view.getUint32(iovs + i * 8 + 4, true);
        const n = Math.min(len, inputBuf.length - inputPos);
        memBytes.set(inputBuf.subarray(inputPos, inputPos + n), ptr);
        inputPos += n;
        total += n;
      }}
      view.setUint32(nread, total, true);
      return 0;
    }}
  }}
}};

WebAssembly.instantiate(wasmBytes, imports).then(({{ instance }}) => {{
  memory = instance.exports.memory;
  instance.exports._start();
}});
</script>
</body>
</html>"#
    );

    fs::write("index.html", html).map_err(|e| format!("No se pudo escribir index.html: {}", e))
}

// ======================== PRUEBAS AUTOMÁTICAS ========================

// ==================== CLI LUXNET v3.6 (identidad y libreta) ====================

fn ruta_base_luxnet() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("LUX_HOME") {
        if !dir.trim().is_empty() {
            return std::path::PathBuf::from(dir);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return std::path::PathBuf::from(home).join(".lux");
        }
    }
    std::path::PathBuf::from(".lux")
}

fn extraer_flag_valor(args: &[String], nombre: &str) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == nombre {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("Falta valor para la opción '{}'", nombre))?;
            return Ok(Some(val.clone()));
        }
        i += 1;
    }
    Ok(None)
}

fn tiene_flag(args: &[String], nombre: &str) -> bool {
    args.iter().any(|a| a == nombre)
}

fn posicionales_sin_flags(args: &[String], flags_con_valor: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if flags_con_valor.contains(&a.as_str()) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    out
}

fn ejecutar_cli_identidad(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("mostrar");
    let resto = if args.is_empty() { &[][..] } else { &args[1..] };
    let ruta_id = extraer_flag_valor(resto, "--archivo")?
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ruta_base_luxnet().join("identidad.key"));

    match sub {
        "crear" => {
            if ruta_id.exists() && !tiene_flag(resto, "--forzar") {
                return Err(format!(
                    "Ya existe una identidad en '{}' (usa --forzar para sobrescribir)",
                    ruta_id.display()
                ));
            }
            let id = luxnet::IdentidadLux::generar()?;
            id.guardar_en_archivo(&ruta_id)?;
            println!("Identidad LuxNet creada en: {}", ruta_id.display());
            println!("ID completo : {}", id.id());
            println!("ID corto    : {}", id.id_corto());
            Ok(())
        }
        "mostrar" => {
            let id = luxnet::IdentidadLux::cargar_de_archivo(&ruta_id)?;
            println!("Archivo     : {}", ruta_id.display());
            println!("ID completo : {}", id.id());
            println!("ID corto    : {}", id.id_corto());
            Ok(())
        }
        "firmar" => {
            let pos = posicionales_sin_flags(resto, &["--archivo", "--ttl-horas"]);
            if pos.len() < 2 {
                return Err(
                    "Uso: lux identidad firmar <nombre.lux> <host:puerto> [--ttl-horas N] [--archivo ruta]"
                        .to_string(),
                );
            }
            let ttl_horas: u64 = extraer_flag_valor(resto, "--ttl-horas")?
                .map(|s| {
                    s.parse::<u64>()
                        .map_err(|_| format!("--ttl-horas inválido: '{}'", s))
                })
                .transpose()?
                .unwrap_or(0);
            let ttl_ms = ttl_horas.saturating_mul(3_600_000);
            let id = luxnet::IdentidadLux::cargar_de_archivo(&ruta_id)?;
            let reg = id.firmar_registro(&pos[0], &pos[1], ttl_ms)?;
            println!("{}", reg.serializar_linea());
            Ok(())
        }
        _ => Err(
            "Subcomando desconocido. Uso: lux identidad <crear|mostrar|firmar> [opciones]"
                .to_string(),
        ),
    }
}

fn ejecutar_cli_libreta(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(|s| s.as_str()).unwrap_or("listar");
    let resto = if args.is_empty() { &[][..] } else { &args[1..] };
    let ruta_libreta = extraer_flag_valor(resto, "--libreta")?
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ruta_base_luxnet().join("libreta.luxdns"));
    let ruta_id = extraer_flag_valor(resto, "--identidad")?
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ruta_base_luxnet().join("identidad.key"));

    let cargar_o_nueva = |ruta: &std::path::Path| -> Result<luxnet::LibretaLux, String> {
        if ruta.exists() {
            luxnet::LibretaLux::cargar_de_archivo(ruta)
        } else {
            Ok(luxnet::LibretaLux::nueva())
        }
    };

    match sub {
        "registrar" => {
            let pos = posicionales_sin_flags(resto, &["--libreta", "--identidad", "--ttl-horas"]);
            if pos.len() < 2 {
                return Err(
                    "Uso: lux libreta registrar <nombre.lux> <host:puerto> [--ttl-horas N] [--forzar]"
                        .to_string(),
                );
            }
            let ttl_horas: u64 = extraer_flag_valor(resto, "--ttl-horas")?
                .map(|s| {
                    s.parse::<u64>()
                        .map_err(|_| format!("--ttl-horas inválido: '{}'", s))
                })
                .transpose()?
                .unwrap_or(0);
            let id = luxnet::IdentidadLux::cargar_de_archivo(&ruta_id)?;
            let reg = id.firmar_registro(&pos[0], &pos[1], ttl_horas.saturating_mul(3_600_000))?;
            let mut libreta = cargar_o_nueva(&ruta_libreta)?;
            if tiene_flag(resto, "--forzar") {
                libreta.forzar_registrar(reg.clone())?;
            } else {
                libreta.registrar(reg.clone())?;
            }
            libreta.guardar_en_archivo(&ruta_libreta)?;
            println!(
                "Registrado {} -> {} ({})",
                reg.nombre,
                reg.endpoint,
                reg.id()
            );
            Ok(())
        }
        "importar" => {
            let pos = posicionales_sin_flags(resto, &["--libreta"]);
            if pos.is_empty() {
                return Err("Uso: lux libreta importar <linea_luxdns> [--forzar]".to_string());
            }
            let reg = luxnet::RegistroNombreLux::deserializar_linea(&pos[0])?;
            let mut libreta = cargar_o_nueva(&ruta_libreta)?;
            if tiene_flag(resto, "--forzar") {
                libreta.forzar_registrar(reg.clone())?;
            } else {
                libreta.registrar(reg.clone())?;
            }
            libreta.guardar_en_archivo(&ruta_libreta)?;
            println!(
                "Importado {} -> {} ({})",
                reg.nombre,
                reg.endpoint,
                reg.id()
            );
            Ok(())
        }
        "listar" => {
            let libreta = cargar_o_nueva(&ruta_libreta)?;
            let registros = libreta.listar();
            if registros.is_empty() {
                println!("Libreta vacía ({}).", ruta_libreta.display());
            } else {
                for r in registros {
                    println!("{} -> {} ({})", r.nombre, r.endpoint, r.id());
                }
            }
            Ok(())
        }
        "resolver" => {
            let pos = posicionales_sin_flags(resto, &["--libreta"]);
            if pos.is_empty() {
                return Err("Uso: lux libreta resolver <lux://...>".to_string());
            }
            let libreta = cargar_o_nueva(&ruta_libreta)?;
            let dir = luxnet::DireccionLuxNet::parsear(&pos[0])?;
            let res = dir.resolver(&libreta)?;
            println!("ID       : @{}", luxnet::a_hex(&res.clave_publica));
            println!(
                "Nombre   : {}",
                res.nombre.as_deref().unwrap_or("(directo)")
            );
            println!(
                "Endpoint : {}",
                res.endpoint.as_deref().unwrap_or("(sin endpoint)")
            );
            println!("Ruta     : {}", res.ruta);
            Ok(())
        }
        "borrar" => {
            let pos = posicionales_sin_flags(resto, &["--libreta"]);
            if pos.is_empty() {
                return Err("Uso: lux libreta borrar <nombre.lux>".to_string());
            }
            let mut libreta = cargar_o_nueva(&ruta_libreta)?;
            if libreta.eliminar(&pos[0]) {
                libreta.guardar_en_archivo(&ruta_libreta)?;
                println!("Eliminado '{}' de la libreta.", pos[0]);
                Ok(())
            } else {
                Err(format!("'{}' no estaba en la libreta", pos[0]))
            }
        }
        _ => Err(
            "Subcomando desconocido. Uso: lux libreta <registrar|importar|listar|resolver|borrar>"
                .to_string(),
        ),
    }
}

fn ejecutar_cli_relay(args: &[String]) -> Result<(), String> {
    let bind =
        extraer_flag_valor(args, "--escuchar")?.unwrap_or_else(|| "0.0.0.0:9555".to_string());
    let srv = relay::ServidorRelay::iniciar(&bind)?;
    println!(
        "Relay ciego LuxNet escuchando en: {}",
        srv.direccion_local()
    );
    println!("Protocolo: LUXRLY01 (retransmisión cifrada E2E sin acceso a claves)");
    println!("Presiona Ctrl+C para detener.");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

pub(crate) fn env_firmar_activo() -> Option<bool> {
    let val = std::env::var("LUX_FIRMAR").ok()?;
    match val.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "1" | "true" | "verdadero" | "si" | "sí" => Some(true),
        "0" | "false" | "falso" | "no" => Some(false),
        _ => None,
    }
}

pub(crate) fn env_autor_firma() -> Option<String> {
    std::env::var("LUX_AUTOR_FIRMA")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub(crate) fn firmar_wasm_automatico(
    wasm_bytes: &[u8],
    clave_explicita: Option<&std::path::Path>,
    autor_explicito: Option<&str>,
) -> Result<(Vec<u8>, String, String), String> {
    let clave_str = clave_explicita.map(|p| p.to_string_lossy().into_owned());
    let identidad = cargar_o_crear_identidad_cli(clave_str)?;
    let autor_env = env_autor_firma();
    let autor_final = autor_explicito
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or(autor_env.as_deref())
        .unwrap_or(sello::AUTOR_POR_DEFECTO);
    let firmado = sello::firmar_wasm(wasm_bytes, &identidad, autor_final)?;
    Ok((firmado, identidad.id(), autor_final.to_string()))
}

pub(crate) fn cargar_o_crear_identidad_cli(
    ruta_explicita: Option<String>,
) -> Result<luxnet::IdentidadLux, String> {
    if let Some(ruta) = ruta_explicita {
        return luxnet::IdentidadLux::cargar_de_archivo(std::path::Path::new(&ruta));
    }
    if let Ok(ruta_env) = std::env::var("LUX_CLAVE_FIRMA") {
        let r = ruta_env.trim();
        if !r.is_empty() {
            return luxnet::IdentidadLux::cargar_de_archivo(std::path::Path::new(r));
        }
    }
    let por_defecto = ruta_base_luxnet().join("identidad.key");
    if por_defecto.exists() {
        luxnet::IdentidadLux::cargar_de_archivo(&por_defecto)
    } else {
        let id = luxnet::IdentidadLux::generar()?;
        id.guardar_en_archivo(&por_defecto)?;
        eprintln!(
            "Identidad LuxNet generada automáticamente en: {} ({})",
            por_defecto.display(),
            id.id_corto()
        );
        Ok(id)
    }
}

fn ejecutar_cli_publicar(args: &[String]) -> Result<(), String> {
    let pos = posicionales_sin_flags(
        args,
        &[
            "--escuchar",
            "--relay",
            "--ranuras",
            "--nombre",
            "--identidad",
            "--libreta",
        ],
    );
    let ruta_str = pos.first().map(|s| s.as_str()).unwrap_or(".");
    let ruta_id_flag = extraer_flag_valor(args, "--identidad")?;
    let identidad = std::sync::Arc::new(cargar_o_crear_identidad_cli(ruta_id_flag)?);
    let relay_opt = extraer_flag_valor(args, "--relay")?;
    let nombre_opt = extraer_flag_valor(args, "--nombre")?;
    let ruta_libreta = extraer_flag_valor(args, "--libreta")?
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ruta_base_luxnet().join("libreta.luxdns"));

    let (srv, endpoint_publico) = if let Some(relay_addr) = relay_opt {
        let ranuras: usize = extraer_flag_valor(args, "--ranuras")?
            .map(|s| {
                s.parse::<usize>()
                    .map_err(|_| format!("--ranuras inválido: '{}'", s))
            })
            .transpose()?
            .unwrap_or(4);
        let srv = capsula::ServidorCapsulas::iniciar_por_relay(
            &relay_addr,
            std::sync::Arc::clone(&identidad),
            std::path::Path::new(ruta_str),
            ranuras,
        )?;
        (srv, format!("relay://{}", relay_addr))
    } else {
        let bind =
            extraer_flag_valor(args, "--escuchar")?.unwrap_or_else(|| "127.0.0.1:9443".to_string());
        let srv = capsula::ServidorCapsulas::iniciar_directo(
            &bind,
            std::sync::Arc::clone(&identidad),
            std::path::Path::new(ruta_str),
        )?;
        let ep = srv.direccion_local().map(|a| a.to_string()).unwrap_or(bind);
        (srv, ep)
    };

    println!("=== Nodo LuxNet v3.6 publicando ===");
    println!("Identidad : {}", identidad.id());
    println!("Endpoint  : {}", endpoint_publico);
    println!("Recursos  : {} rutas activas", srv.rutas().len());
    for r in srv.rutas() {
        println!("  - {}", r);
    }

    if let Some(nombre) = nombre_opt {
        let reg = identidad.firmar_registro(&nombre, &endpoint_publico, 0)?;
        let mut libreta = if ruta_libreta.exists() {
            luxnet::LibretaLux::cargar_de_archivo(&ruta_libreta)?
        } else {
            luxnet::LibretaLux::nueva()
        };
        libreta.forzar_registrar(reg.clone())?;
        libreta.guardar_en_archivo(&ruta_libreta)?;
        println!("Dirección : lux://{}/", reg.nombre);
        println!("Registro  : {}", reg.serializar_linea());
    } else {
        println!("Dirección : lux://{}/", identidad.id());
    }
    println!("Presiona Ctrl+C para detener.");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

fn ejecutar_cli_navegar(args: &[String]) -> Result<(), String> {
    let pos = posicionales_sin_flags(
        args,
        &[
            "--endpoint",
            "--identidad",
            "--libreta",
            "--guardar",
            "--timeout",
        ],
    );
    let uri = pos.first().ok_or_else(|| {
        "Uso: lux navegar <lux://...> [--endpoint host:puerto|relay://...] [--confiar] [--solo-auditar] [--guardar ruta]"
            .to_string()
    })?;

    let ruta_id_flag = extraer_flag_valor(args, "--identidad")?;
    let identidad = cargar_o_crear_identidad_cli(ruta_id_flag)?;
    let ruta_libreta = extraer_flag_valor(args, "--libreta")?
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| ruta_base_luxnet().join("libreta.luxdns"));
    let libreta = if ruta_libreta.exists() {
        luxnet::LibretaLux::cargar_de_archivo(&ruta_libreta)?
    } else {
        luxnet::LibretaLux::nueva()
    };

    let endpoint_override = extraer_flag_valor(args, "--endpoint")?;
    let guardar_opt = extraer_flag_valor(args, "--guardar")?;
    let timeout_seg: u64 = extraer_flag_valor(args, "--timeout")?
        .map(|s| {
            s.parse::<u64>()
                .map_err(|_| format!("--timeout inválido: '{}'", s))
        })
        .transpose()?
        .unwrap_or(10);

    let solo_auditar = tiene_flag(args, "--solo-auditar");
    let confiar = tiene_flag(args, "--confiar");
    let politica = if solo_auditar {
        capsula::PoliticaCapsula::SoloAuditar
    } else if confiar {
        capsula::PoliticaCapsula::PermitirTodo
    } else {
        capsula::PoliticaCapsula::SoloSeguras
    };

    let res = capsula::navegar_luxnet(
        uri,
        &identidad,
        &libreta,
        endpoint_override.as_deref(),
        politica,
        std::time::Duration::from_secs(timeout_seg),
    )?;

    if res.estado != lxp::EstadoLxp::Ok {
        if let capsula::ContenidoNavegado::Texto { cuerpo, .. } = res.contenido {
            return Err(format!("LXP {:?}: {}", res.estado, cuerpo));
        }
        return Err(format!("LXP error {:?}", res.estado));
    }

    match res.contenido {
        capsula::ContenidoNavegado::Texto { cuerpo, .. } => {
            if let Some(dest) = guardar_opt {
                std::fs::write(&dest, cuerpo.as_bytes())
                    .map_err(|e| format!("Error guardando '{}': {}", dest, e))?;
                println!("Guardado en '{}' ({} bytes).", dest, cuerpo.len());
            } else {
                print!("{}", cuerpo);
                if !cuerpo.ends_with('\n') {
                    println!();
                }
            }
        }
        capsula::ContenidoNavegado::Binario {
            tipo_contenido,
            bytes,
        } => {
            if let Some(dest) = guardar_opt {
                std::fs::write(&dest, &bytes)
                    .map_err(|e| format!("Error guardando '{}': {}", dest, e))?;
                println!(
                    "Archivo binario guardado en '{}' ({} bytes, {}).",
                    dest,
                    bytes.len(),
                    tipo_contenido
                );
            } else {
                println!(
                    "Recurso binario recibido ({} bytes, {}). Usa --guardar <ruta> para descargarlo.",
                    bytes.len(),
                    tipo_contenido
                );
            }
        }
        capsula::ContenidoNavegado::CapsulaWasm {
            auditoria,
            wasm_bytes,
            ejecutada,
            requiere_aprobacion,
            salida,
        } => {
            println!("=== Auditoría de Cápsula WASM ({}) ===", res.ruta);
            println!("Nodo     : {}", res.par_remoto_id);
            println!("Tamaño   : {} bytes", auditoria.tamano_bytes);
            println!(
                "Firma    : {}",
                auditoria.firma_lux.as_deref().unwrap_or("(sin firma Lux)")
            );
            println!(
                "Permisos : {}",
                auditoria
                    .permisos_texto
                    .as_deref()
                    .unwrap_or("ninguno (caja cerrada pura)")
            );
            println!("Riesgo   : {}", auditoria.riesgo.etiqueta());

            if let Some(dest) = guardar_opt {
                std::fs::write(&dest, &wasm_bytes)
                    .map_err(|e| format!("Error guardando cápsula '{}': {}", dest, e))?;
                println!("Cápsula guardada en '{}'.", dest);
            }

            if solo_auditar {
                return Ok(());
            }

            if ejecutada {
                if let Some(out) = salida {
                    print!("{}", out);
                    if !out.is_empty() && !out.ends_with('\n') {
                        println!();
                    }
                }
            } else if requiere_aprobacion {
                eprint!(
                    "Permisos sensibles detectados ({}). ¿Ejecutar en sandbox? [s/N]: ",
                    auditoria.permisos_sensibles.join(", ")
                );
                let _ = std::io::Write::flush(&mut std::io::stderr());
                let mut linea = String::new();
                std::io::stdin()
                    .read_line(&mut linea)
                    .map_err(|e| format!("Error leyendo confirmación: {}", e))?;
                let resp = linea.trim().to_ascii_lowercase();
                if matches!(resp.as_str(), "s" | "si" | "sí" | "y" | "yes") {
                    let out =
                        capsula::ejecutar_capsula_auditada(&wasm_bytes, &auditoria, Vec::new())?;
                    print!("{}", out);
                    if !out.is_empty() && !out.ends_with('\n') {
                        println!();
                    }
                } else {
                    println!("Ejecución cancelada por el usuario.");
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compila_modulo_puro_sin_imports() {
        let codigo = r#"
            funcion sumar(a: entero, b: entero) -> entero {
                retorna a + b
            }
            sea x = sumar(10, 32)
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        assert!(!caps.consola && !caps.teclado);

        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar");
        assert!(
            rep.imports.is_empty(),
            "un módulo puro no debe tener imports"
        );
        assert_eq!(
            rep.permisos_lux.as_deref(),
            Some("ninguno (caja cerrada pura)")
        );
        assert_eq!(rep.firma_lux.as_deref(), Some("CARC3LT"));
        assert!(rep.exports.iter().any(|e| e == "sumar (funcion)"));
    }

    #[test]
    fn rechaza_muestra_sin_pide_consola() {
        let res = compilar_fuente(r#"muestra "hola""#);
        let err = res.unwrap_err();
        assert!(err.contains("pide consola"), "error inesperado: {}", err);
    }

    #[test]
    fn rechaza_leer_sin_pide_teclado() {
        let res = compilar_fuente(r#"sea nombre = leer()"#);
        let err = res.unwrap_err();
        assert!(err.contains("pide teclado"), "error inesperado: {}", err);
    }

    #[test]
    fn compila_imports_exactos_para_consola_y_teclado() {
        let codigo = r#"
            pide consola
            pide teclado
            sea nombre = leer()
            muestra "Hola, " + nombre
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        assert!(caps.consola && caps.teclado);

        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar");
        assert_eq!(
            rep.imports,
            vec![
                "wasi_snapshot_preview1.fd_write",
                "wasi_snapshot_preview1.fd_read"
            ]
        );
        assert_eq!(rep.permisos_lux.as_deref(), Some("consola,teclado"));
    }

    #[test]
    fn rechaza_error_de_tipos() {
        let res = compilar_fuente(
            r#"
            sea edad: entero = "veinte"
            "#,
        );
        assert!(res.is_err());
    }

    #[test]
    fn rechaza_romper_fuera_de_bucle() {
        let res = compilar_fuente("romper");
        assert!(res.unwrap_err().contains("mientras"));
    }

    #[test]
    fn compila_control_de_flujo_completo() {
        let codigo = r#"
            pide consola
            funcion fib(n: entero) -> entero {
                si n <= 1 { retorna n }
                retorna fib(n - 1) + fib(n - 2)
            }
            sea i = 0
            mientras i < 10 {
                i = i + 1
                si i % 2 == 0 { continuar }
                si i > 7 { romper }
                muestra "fib(" + i + ") = " + fib(i)
            }
            sea num = a_entero("  -42")
            muestra num + longitud("Lux")
        "#;
        let (bytes, _) = compilar_fuente(codigo).expect("debería compilar");
        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar");
        assert_eq!(rep.imports, vec!["wasi_snapshot_preview1.fd_write"]);
    }

    #[test]
    fn compila_decimales_y_conversiones() {
        let codigo = r#"
            pide consola
            sea pi = 3.14159
            sea radio = 5
            sea area = pi * radio * radio
            muestra "Area: " + area
            muestra a_entero(area)
            muestra a_decimal("  -12.75") + 0.25
            muestra a_texto(area)
        "#;
        let (bytes, _) = compilar_fuente(codigo).expect("debería compilar decimales");
        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar");
        assert_eq!(rep.imports, vec!["wasi_snapshot_preview1.fd_write"]);
    }

    #[test]
    fn compila_listas_dinamicas_y_para() {
        let codigo = r#"
            pide consola
            sea numeros: lista<entero> = []
            para i en 1..6 {
                si i == 3 { continuar }
                agregar(numeros, i * 10)
            }
            numeros[0] = 99
            sea ultimo = sacar(numeros)
            muestra "Ultimo: " + ultimo + " | Longitud: " + longitud(numeros)
            para n en numeros {
                muestra n
            }
        "#;
        let (bytes, _) = compilar_fuente(codigo).expect("debería compilar listas y para");
        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar");
        assert_eq!(rep.imports, vec!["wasi_snapshot_preview1.fd_write"]);
    }

    #[test]
    fn compila_matriz_anidada() {
        let codigo = r#"
            pide consola
            sea matriz = [[1, 2], [3, 4]]
            matriz[1][0] = 42
            muestra matriz[1][0]
        "#;
        compilar_fuente(codigo).expect("debería compilar listas anidadas");
    }

    #[test]
    fn rechaza_lista_vacia_sin_tipo() {
        let res = compilar_fuente("sea x = []");
        assert!(res.unwrap_err().contains("tipo explícito"));
    }
    #[test]
    fn ejecuta_codigo_completo_con_motor_integrado() {
        let codigo = r#"
            pide consola
            pide teclado
            sea nombre = leer()
            sea nums = [10, 20, 30]
            agregar(nums, 40)
            sea suma = 0
            para n en nums {
                suma = suma + n
            }
            muestra "Hola " + nombre + ": " + suma
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "Lux\n")
            .expect("debería ejecutar en wasmi");
        assert_eq!(salida, "Hola Lux: 100\n");
    }

    #[test]
    fn ejecuta_archivos_sistema_y_tiempo() {
        let codigo = r#"
            pide consola
            pide archivos
            pide sistema
            pide tiempo

            sea t0 = ahora_ms()
            dormir(5)
            sea t1 = ahora_ms()
            muestra t1 >= t0

            sea ruta = "lux_test_v12.txt"
            escribir_archivo(ruta, "linea1\n")
            agregar_archivo(ruta, "linea2")
            muestra existe_archivo(ruta)
            muestra leer_archivo(ruta)
            borrar_archivo(ruta)
            muestra existe_archivo(ruta)

            sea args = argumentos()
            muestra "arg0=" + args[0]
            muestra ejecutar_shell("echo ok_shell")
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec!["hola".to_string()], "")
            .expect("debería ejecutar host lux");
        assert!(salida.contains("verdadero\n"));
        assert!(salida.contains("linea1\nlinea2\n"));
        assert!(salida.contains("falso\n"));
        assert!(salida.contains("arg0=hola\n"));
        assert!(salida.contains("ok_shell"));
    }

    #[test]
    fn rechaza_archivos_sin_pide() {
        let res = compilar_fuente(r#"sea c = leer_archivo("a.txt")"#);
        assert!(res.unwrap_err().contains("pide archivos"));
    }

    #[test]
    fn rechaza_sistema_sin_pide() {
        let res = compilar_fuente(r#"sea salida = ejecutar_shell("ls")"#);
        assert!(res.unwrap_err().contains("pide sistema"));
    }
    #[test]
    fn ejecuta_estructuras_y_mapas() {
        let codigo = r#"
            pide consola

            estructura Usuario {
                nombre: texto,
                puntos: entero,
                activo: booleano
            }

            sea usuarios: mapa<Usuario> = {}
            usuarios["ana"] = Usuario { nombre: "Ana", puntos: 10, activo: verdadero }
            usuarios["luis"] = Usuario { nombre: "Luis", puntos: 25, activo: falso }
            usuarios["ana"].puntos = usuarios["ana"].puntos + 5

            muestra "len=" + longitud(usuarios)
            muestra "ana=" + usuarios["ana"].puntos
            muestra "tiene_luis=" + contiene(usuarios, "luis")
            eliminar(usuarios, "luis")
            muestra "tiene_luis_post=" + contiene(usuarios, "luis")

            para k en usuarios {
                muestra "k=" + k + ":" + usuarios[k].nombre
            }

            sea precios = { "cafe": 2.5, "pan": 1.25 }
            sea lista_claves = claves(precios)
            muestra "claves=" + longitud(lista_claves) + ":" + precios["cafe"]
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar estructuras y mapas");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar estructuras y mapas");
        assert!(salida.contains("len=2\n"));
        assert!(salida.contains("ana=15\n"));
        assert!(salida.contains("tiene_luis=verdadero\n"));
        assert!(salida.contains("tiene_luis_post=falso\n"));
        assert!(salida.contains("k=ana:Ana\n"));
        assert!(salida.contains("claves=2:2.5\n"));
    }

    #[test]
    fn ejecuta_importar_multiarchivo() {
        let mod_path = "lux_test_mod_math.lux";
        let main_path = "lux_test_main_mod.lux";
        fs::write(
            mod_path,
            r#"
            estructura Punto { px: entero, py: entero }
            funcion distancia2(p: Punto) -> entero {
                retorna p.px * p.px + p.py * p.py
            }
            "#,
        )
        .unwrap();
        fs::write(
            main_path,
            r#"
            pide consola
            importar "lux_test_mod_math.lux"
            sea p = Punto { px: 3, py: 4 }
            muestra "d2=" + distancia2(p)
            "#,
        )
        .unwrap();

        let res = compilar_desde_archivo(main_path)
            .and_then(|(bytes, caps)| ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], ""));

        let _ = fs::remove_file(mod_path);
        let _ = fs::remove_file(main_path);

        let salida = res.expect("debería importar y ejecutar");
        assert_eq!(salida, "d2=25\n");
    }

    #[test]
    fn rechaza_mapa_vacio_sin_tipo() {
        let res = compilar_fuente("sea m = {}");
        assert!(res.unwrap_err().contains("tipo explícito"));
    }

    #[test]
    fn rechaza_campo_inexistente_en_estructura() {
        let res = compilar_fuente(
            r#"
            estructura Persona { nombre: texto }
            sea p = Persona { nombre: "Eva" }
            sea x = p.edad
            "#,
        );
        assert!(res.unwrap_err().contains("no tiene el campo 'edad'"));
    }
    #[test]
    fn ejecuta_bytes_y_operadores_de_bits() {
        let codigo = r#"
            pide consola
            pide archivos

            sea mascara = (0x0F << 4) | 0x0A
            muestra "hex=" + mascara
            muestra "xor=" + (mascara ^ 0xFF)
            muestra "and=" + (mascara & 0x0F)
            muestra "shr=" + (mascara >> 4)
            muestra "not=" + (~0)

            sea buf = crear_bytes(3)
            buf[0] = 0x4C
            buf[1] = 0x75
            buf[2] = 0x78
            sea unido = buf + a_bytes("!")
            muestra "texto=" + a_texto(unido) + " len=" + longitud(unido)

            sea ruta = "lux_test_bin.dat"
            escribir_bytes(ruta, unido)
            sea leido = leer_bytes(ruta)
            borrar_archivo(ruta)
            sea suma = 0
            para b en leido {
                suma = suma + b
            }
            muestra "suma_bytes=" + suma
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar bytes y bits");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar bytes y bits");
        assert!(salida.contains("hex=250\n"));
        assert!(salida.contains("xor=5\n"));
        assert!(salida.contains("and=10\n"));
        assert!(salida.contains("shr=15\n"));
        assert!(salida.contains("not=-1\n"));
        assert!(salida.contains("texto=Lux! len=4\n"));
        assert!(salida.contains("suma_bytes=346\n"));
    }

    #[test]
    fn ejecuta_intentar_capturar_y_lanzar() {
        let codigo = r#"
            pide consola

            funcion dividir_seguro(a: entero, b: entero) -> entero {
                si b == 0 {
                    lanzar "division por cero"
                }
                retorna a / b
            }

            intentar {
                sea ok = dividir_seguro(10, 2)
                muestra "ok=" + ok
                sea mal = dividir_seguro(10, 0)
                muestra "nunca=" + mal
            } capturar err {
                muestra "capturado=" + err
            }
            muestra "despues=vivo"
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar intentar/capturar");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar intentar/capturar");
        assert_eq!(salida, "ok=5\ncapturado=division por cero\ndespues=vivo\n");
    }

    #[test]
    fn rechaza_lanzar_no_texto() {
        let res = compilar_fuente("lanzar 123");
        assert!(res.unwrap_err().contains("'lanzar' requiere"));
    }

    #[test]
    fn ejecuta_comparacion_bytes_igual_y_diferente() {
        let codigo = r#"
            pide consola
            sea a = a_bytes("Lux")
            sea b = crear_bytes(3)
            b[0] = 0x4C
            b[1] = 0x75
            b[2] = 0x78
            sea c = a_bytes("Luy")
            muestra "iguales=" + (a == b)
            muestra "distintos_eq=" + (a == c)
            muestra "distintos_ne=" + (a != c)
            muestra "iguales_ne=" + (a != b)
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar comparación de bytes");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar comparación de bytes");
        assert_eq!(
            salida,
            "iguales=verdadero\ndistintos_eq=falso\ndistintos_ne=verdadero\niguales_ne=falso\n"
        );
    }

    #[test]
    fn ejecuta_intentar_anidado_y_recursivo() {
        let codigo = r#"
            pide consola

            funcion bajar(n: entero) -> entero {
                si n == 0 {
                    lanzar "fondo alcanzado"
                }
                retorna bajar(n - 1) + 1
            }

            intentar {
                intentar {
                    sea r = bajar(5)
                    muestra "nunca=" + r
                } capturar interno {
                    muestra "interno=" + interno
                    lanzar "relanzado:" + interno
                }
                muestra "no_debe_salir"
            } capturar externo {
                muestra "externo=" + externo
            }
            muestra "fin=ok"
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar intentar anidado");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar intentar anidado");
        assert_eq!(
            salida,
            "interno=fondo alcanzado\nexterno=relanzado:fondo alcanzado\nfin=ok\n"
        );
    }

    #[test]
    fn ejecuta_utf8_y_crecimiento_de_memoria() {
        let codigo = r#"
            pide consola
            sea saludo = "Hola ñandú 🚀"
            sea m: mapa<texto> = {}
            m["clave_ñ"] = saludo
            muestra "utf8=" + (m["clave_ñ"] == "Hola ñandú 🚀")
            muestra "valor=" + m["clave_ñ"]

            sea ultimo = crear_bytes(1)
            sea i = 0
            mientras i < 120 {
                ultimo = crear_bytes(10000)
                ultimo[0] = 65
                ultimo[9999] = 90
                i = i + 1
            }
            muestra "heap_ok=" + ultimo[0] + "," + ultimo[9999] + "," + longitud(ultimo)
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar utf8 y heap");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar utf8 y heap");
        assert_eq!(
            salida,
            "utf8=verdadero\nvalor=Hola ñandú 🚀\nheap_ok=65,90,10000\n"
        );
    }

    #[test]
    fn ejecuta_errores_host_capturables_y_no_capturados() {
        let codigo = r#"
            pide consola
            pide archivos

            intentar {
                sea x = leer_archivo("archivo_que_no_existe_lux_v14.txt")
                muestra "nunca=" + x
            } capturar err {
                muestra "cap_txt=" + err
            }

            intentar {
                sea b = leer_bytes("binario_inexistente_lux_v14.bin")
                muestra "nunca=" + longitud(b)
            } capturar err {
                muestra "cap_bin=" + err
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería capturar errores de disco");
        assert!(salida.contains("cap_txt=error al leer archivo"));
        assert!(salida.contains("cap_bin=error al leer bytes"));

        // Error no capturado debe reportar el mensaje real y no "unreachable"
        let codigo_fatal = r#"
            lanzar "fallo critico real"
        "#;
        let (bytes2, caps2) = compilar_fuente(codigo_fatal).expect("debería compilar");
        let err = ejecutor::ejecutar_wasm_capturado(&bytes2, &caps2, vec![], "").unwrap_err();
        assert!(err.contains("Error no capturado: fallo critico real"));
    }

    #[test]
    fn ejecuta_sandbox_archivos_granular_anti_traversal() {
        let codigo = r#"
            pide consola
            pide archivos "lux_sandbox_test/"

            crear_carpeta("lux_sandbox_test")
            escribir_archivo("lux_sandbox_test/hola.txt", "seguro")
            muestra "dentro=" + leer_archivo("lux_sandbox_test/hola.txt")

            intentar {
                sea _ = leer_archivo("lux_sandbox_test/../Cargo.toml")
                muestra "ESCAPE_MAL"
            } capturar err {
                muestra "bloqueo_rel=" + err
            }

            intentar {
                sea _ = existe_archivo("/etc/hosts")
                muestra "ESCAPE_ABS_MAL"
            } capturar err {
                muestra "bloqueo_abs=" + err
            }

            borrar_archivo("lux_sandbox_test")
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar sandbox archivos");
        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar");
        assert_eq!(
            rep.permisos_lux.as_deref(),
            Some("consola,archivos(lux_sandbox_test/)")
        );
        let caps_reconstruidas = permisos_a_capacidades(rep.permisos_lux.as_deref());
        assert_eq!(caps_reconstruidas, caps);

        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps_reconstruidas, vec![], "")
            .expect("debería ejecutar sandbox granular");
        assert!(salida.contains("dentro=seguro\n"));
        assert!(salida.contains("bloqueo_rel=permiso denegado:"));
        assert!(salida.contains("bloqueo_abs=permiso denegado:"));
        assert!(!salida.contains("ESCAPE"));
    }

    #[cfg(unix)]
    #[test]
    fn test_v33_wasm_zero_toctou_end_to_end() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let raiz_raw = std::env::temp_dir().join(format!("lux_v33_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz_raw);
        std::fs::create_dir_all(&raiz_raw).unwrap();
        let raiz = std::fs::canonicalize(&raiz_raw).unwrap();

        let caja = raiz.join("caja");
        let caja_secreta = raiz.join("caja_secreta");
        std::fs::create_dir_all(&caja).unwrap();
        std::fs::create_dir_all(&caja_secreta).unwrap();
        std::fs::write(caja_secreta.join("secreto.txt"), "NO_LEER").unwrap();

        // Trampa 1: symlink en subcarpeta intermedia hacia carpeta externa
        symlink(&caja_secreta, caja.join("puente")).unwrap();

        // Trampa 2: named pipe (FIFO) para provocar cuelgue DoS
        let fifo = caja.join("trampa.pipe");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString válido terminado en NUL y vivo durante la llamada.
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );

        let caja_s = caja.to_string_lossy();
        let secreta_s = caja_secreta.to_string_lossy();

        let codigo = format!(
            r#"
            pide consola
            pide archivos "{caja}/"

            escribir_archivo("{caja}/ok.txt", "zero-toctou")
            muestra "ok=" + leer_archivo("{caja}/ok.txt")

            intentar {{
                sea _ = leer_archivo("{secreta}/secreto.txt")
                muestra "ESCAPE_PREFIJO"
            }} capturar err {{
                muestra "bloqueo_prefijo=" + err
            }}

            intentar {{
                sea _ = leer_archivo("{caja}/puente/secreto.txt")
                muestra "ESCAPE_SYMLINK"
            }} capturar err {{
                muestra "bloqueo_symlink=" + err
            }}

            intentar {{
                sea _ = leer_archivo("{caja}/trampa.pipe")
                muestra "ESCAPE_FIFO"
            }} capturar err {{
                muestra "bloqueo_fifo=" + err
            }}
            "#,
            caja = caja_s,
            secreta = secreta_s
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("debería compilar prueba v3.3 E2E");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar prueba v3.3 E2E sin colgarse");

        assert!(salida.contains("ok=zero-toctou\n"), "salida: {}", salida);
        assert!(
            salida.contains("bloqueo_prefijo=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("bloqueo_symlink=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("bloqueo_fifo=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(!salida.contains("ESCAPE_"), "salida: {}", salida);

        let _ = std::fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v33_leer_todo_multilinea_y_payload_grande() {
        let codigo = r#"
            pide consola
            pide teclado
            sea completo = leer_todo()
            muestra "len=" + a_texto(longitud(completo))
            muestra "nombre=" + json_ruta(completo, "usuario")
            muestra "final=" + json_ruta(completo, "fin")
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar leer_todo()");
        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar leer_todo()");
        assert_eq!(
            rep.imports,
            vec![
                "wasi_snapshot_preview1.fd_write",
                "wasi_snapshot_preview1.fd_read"
            ]
        );

        let relleno = "a".repeat(10_500);
        let payload = format!(
            "{{\n  \"usuario\": \"lux-edge\",\n  \"datos\": \"{}\",\n  \"fin\": \"ok-v33\"\n}}",
            relleno
        );

        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], &payload)
            .expect("debería leer payload completo");
        assert!(
            salida.contains(&format!("len={}\n", payload.len())),
            "salida: {}",
            salida
        );
        assert!(salida.contains("nombre=lux-edge\n"), "salida: {}", salida);
        assert!(salida.contains("final=ok-v33\n"), "salida: {}", salida);
    }

    #[test]
    fn test_v33_plantilla_edge_compila_wasi_puro_y_responde_json() {
        let tmp = std::env::temp_dir().join(format!("lux_v33_edge_tpl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let nombre = "demo-edge";
        let dir_proy = tmp.join(nombre);
        let creados =
            plantillas::crear_proyecto_en(&dir_proy, nombre, plantillas::TipoPlantilla::Edge, true)
                .expect("debería crear plantilla edge");
        assert!(creados.len() >= 6);
        assert!(dir_proy.join("src/worker.js").exists());
        assert!(dir_proy.join("wrangler.toml").exists());
        assert!(dir_proy.join(".github/workflows/deploy.yml").exists());

        let fuente = std::fs::read_to_string(dir_proy.join("src/motor.lux")).unwrap();
        let (bytes, caps) =
            compilar_fuente(&fuente).expect("motor.lux de plantilla edge debe compilar");

        let rep = inspeccionar_wasm(&bytes).unwrap();
        assert_eq!(
            rep.imports,
            vec![
                "wasi_snapshot_preview1.fd_write",
                "wasi_snapshot_preview1.fd_read"
            ]
        );

        let req_salud = r#"{"metodo":"GET","ruta":"/salud","cuerpo":""}"#;
        let out_salud = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], req_salud)
            .expect("debería responder /salud");
        assert!(
            out_salud.contains("\"estado\":\"200\""),
            "out: {}",
            out_salud
        );
        assert!(
            out_salud.contains("\"servicio\":\"demo-edge\""),
            "out: {}",
            out_salud
        );

        let req_eco = r#"{"metodo":"POST","ruta":"/eco","cuerpo":"hola desde cloudflare"}"#;
        let out_eco = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], req_eco)
            .expect("debería responder /eco");
        assert!(
            out_eco.contains("hola desde cloudflare"),
            "out: {}",
            out_eco
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v34_fijo_global_y_local_compila_y_ejecuta() {
        let codigo = r#"
            pide consola
            fijo VERSION: texto = "3.4.0"
            fijo MAX_REINTENTOS = 5

            funcion calcular(base: entero) -> entero {
                fijo FACTOR = 2
                sea total = base * FACTOR + MAX_REINTENTOS
                si verdadero {
                    // Sombreado válido en ámbito interno sin tocar el 'fijo' externo
                    sea MAX_REINTENTOS = 100
                    MAX_REINTENTOS = MAX_REINTENTOS + 1
                    total = total + MAX_REINTENTOS
                }
                retorna total
            }

            muestra "v=" + VERSION
            muestra "r=" + a_texto(calcular(10))
            muestra "max=" + a_texto(MAX_REINTENTOS)
        "#;

        let (bytes, caps) = compilar_fuente(codigo).expect("fijo debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("fijo debe ejecutarse");
        assert!(salida.contains("v=3.4.0\n"), "salida: {}", salida);
        assert!(salida.contains("r=126\n"), "salida: {}", salida);
        assert!(salida.contains("max=5\n"), "salida: {}", salida);
    }

    #[test]
    fn test_v34_fijo_bloquea_reasignacion_mutacion_y_redeclaracion() {
        // 1. Reasignación directa
        let err1 = compilar_fuente("fijo X = 10\nX = 20\n").unwrap_err();
        assert!(
            err1.contains("fijo") && err1.contains("X"),
            "err1: {}",
            err1
        );

        // 2. Mutación de elemento en lista fija
        let err2 = compilar_fuente("fijo nums = [1, 2, 3]\nnums[0] = 99\n").unwrap_err();
        assert!(
            err2.contains("fijo") && err2.contains("nums"),
            "err2: {}",
            err2
        );

        // 3. Mutación de clave en mapa fijo
        let err3 = compilar_fuente(
            r#"fijo cfg: mapa<texto> = {"host": "a"}
cfg["host"] = "b"
"#,
        )
        .unwrap_err();
        assert!(
            err3.contains("fijo") && err3.contains("cfg"),
            "err3: {}",
            err3
        );

        // 4. Redeclaración en el mismo ámbito
        let err4 = compilar_fuente("fijo LIMITE = 5\nsea LIMITE = 10\n").unwrap_err();
        assert!(
            err4.contains("redeclarar") && err4.contains("LIMITE"),
            "err4: {}",
            err4
        );

        // 5. 'fijo' reservado como palabra clave
        assert!(compilar_fuente("sea fijo = 1\n").is_err());
    }

    #[test]
    fn test_v35_pide_kernel_compilacion_permisos_y_atenuacion() {
        // 1. Sin 'pide kernel' debe fallar en verificación
        let err = compilar_fuente("sea p = kernel_mi_pid()\n").unwrap_err();
        assert!(err.contains("pide kernel"), "err: {}", err);

        // 2. Dirección malformada en 'pide kernel' debe rechazarse en compilación
        assert!(compilar_fuente("pide kernel \"http://malo\"\n").is_err());

        // 3. Compila las 15 nativas kernel_* a WASM válido con permisos granulares embebidos
        let codigo = r#"
            pide kernel "lux://proc/*"
            pide kernel "lux://mem/audio"
            sea pid = kernel_mi_pid()
            sea hijo = kernel_lanzar("lux://proc/worker", "sea x = 1", 50000, "si_falla")
            kernel_montar("lux://servicio/activo", "lux://proc/worker")
            sea ok_env = kernel_enviar("lux://servicio/activo", "ping", "hola")
            sea msg = kernel_recibir(10)
            sea resp = kernel_llamar("lux://servicio/activo", "eco", "123", 500)
            sea ok_resp = kernel_responder(1, "listo")
            kernel_mem_crear("lux://mem/audio", 64)
            kernel_mem_otorgar("lux://mem/audio", hijo, falso)
            sea buf = kernel_mem_leer("lux://mem/audio", 0, 3)
            sea ver = kernel_mem_escribir("lux://mem/audio", 0, buf)
            sea lib = kernel_mem_liberar("lux://mem/audio")
            sea desm = kernel_desmontar("lux://servicio/activo")
            sea det = kernel_detener("lux://proc/worker")
            sea ps = kernel_inspeccionar("lux://sistema/procesos")
        "#;
        let (wasm, caps) = compilar_fuente(codigo).expect("programa kernel_* debe compilar");
        assert!(caps.kernel && !caps.kernel_libre);
        assert_eq!(caps.rutas_kernel, vec!["lux://proc/*", "lux://mem/audio"]);
        assert!(caps.serializar_permisos().contains("kernel(lux://proc/*)"));
        assert!(caps
            .serializar_permisos()
            .contains("kernel(lux://mem/audio)"));

        // Validar módulo WASM resultante con Wasmtime (firmas e imports exactos)
        let engine = wasmi::Engine::default();
        wasmi::Module::new(&engine, &wasm[..])
            .expect("el módulo WASM con nativas kernel_* debe validar");

        // 4. Atenuación con comodines en Capacidades::es_subconjunto_de
        let mut hijo_ok = ast::Capacidades::default();
        hijo_ok.agregar_kernel(Some("lux://proc/worker"));
        assert!(hijo_ok.es_subconjunto_de(&caps).is_ok());

        let mut hijo_mal = ast::Capacidades::default();
        hijo_mal.agregar_kernel(Some("lux://mem/otro"));
        assert!(hijo_mal.es_subconjunto_de(&caps).is_err());

        // 5. Roundtrip de permisos desde sección lux.permisos y auditoría JSON
        let serial = caps.serializar_permisos();
        let rec = ast::Capacidades::desde_permisos(Some(&serial));
        assert_eq!(rec.rutas_kernel, caps.rutas_kernel);
        assert!(rec.kernel && !rec.kernel_libre);

        let json = formatear_auditoria_json("kernel_test.lux", &caps, wasm.len());
        assert!(
            json.contains("\"kernel\": {\"activo\": true, \"libre\": false"),
            "json: {}",
            json
        );
    }

    #[test]
    fn test_v35_microkernel_multiproceso_rpc_montaje_y_mem() {
        let codigo = r#"
            pide consola
            pide kernel

            // 1. Crear segmento compartido lux://mem/buf y escribir payload binario
            kernel_mem_crear("lux://mem/buf", 16)
            sea ver = kernel_mem_escribir("lux://mem/buf", 0, a_bytes("LUX!"))

            // 2. Lanzar proceso hijo WASM aislado que responde RPC y lee la memoria compartida
            fijo CODIGO_HIJO = "pide kernel\nsea req = kernel_recibir(3000)\nsi contiene(req, \"asunto\") {\n    sea datos = kernel_mem_leer(\"lux://mem/buf\", 0, 4)\n    sea texto_mem = a_texto(datos)\n    kernel_responder(a_entero(req[\"corr_id\"]), texto_mem + \":\" + req[\"carga\"] + \":@\" + a_texto(kernel_mi_pid()))\n}\n"
            fijo PID_HIJO = kernel_lanzar("lux://proc/worker", CODIGO_HIJO, 5000000, "nunca")

            // 3. Otorgar solo lectura al hijo sobre lux://mem/buf y montar alias lógico
            kernel_mem_otorgar("lux://mem/buf", PID_HIJO, falso)
            kernel_montar("lux://servicio/eco", "lux://proc/worker")

            // 4. Llamada RPC síncrona por alias lógico
            sea resp = kernel_llamar("lux://servicio/eco", "saludo", "hola", 3000)
            muestra "init_pid=" + a_texto(kernel_mi_pid())
            muestra "hijo_pid=" + a_texto(PID_HIJO)
            muestra "ver=" + a_texto(ver)
            muestra "resp=" + resp
            muestra "ps=" + kernel_inspeccionar("lux://sistema/procesos")
        "#;

        let (wasm, caps) = compilar_fuente(codigo).expect("programa multiproceso debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa multiproceso debe ejecutarse");
        assert!(salida.contains("init_pid=1\n"), "salida: {}", salida);
        assert!(salida.contains("hijo_pid=2\n"), "salida: {}", salida);
        assert!(salida.contains("ver=2\n"), "salida: {}", salida);
        assert!(salida.contains("resp=LUX!:hola:@2\n"), "salida: {}", salida);
        assert!(salida.contains("lux://proc/worker"), "salida: {}", salida);
    }

    #[test]
    fn test_v480_handles_ipc_wasm_e2e_multiproceso() {
        let err = compilar_fuente("sea h = kernel_abrir(\"lux://proc/worker\")\n").unwrap_err();
        assert!(err.contains("pide kernel"), "err: {}", err);

        let (wasm_min, _) = compilar_fuente("sea x = 42\n").unwrap();
        assert!(
            wasm_min.len() < 512,
            "las nuevas nativas kernel_* no deben inflar el binario mínimo ({} bytes)",
            wasm_min.len()
        );

        let codigo = r#"
            pide consola
            pide kernel

            fijo CODIGO_HIJO = "pide kernel\nsea h_padre = kernel_abrir(\"@1\")\nmientras verdadero {\n    sea req = kernel_recibir(3000)\n    si no contiene(req, \"asunto\") { romper }\n    si req[\"asunto\"] == \"op:7\" {\n        sea _ = kernel_enviar_id(h_padre, 99, \"ack:\" + req[\"carga\"])\n    } sino {\n        kernel_responder(a_entero(req[\"corr_id\"]), req[\"asunto\"] + \":\" + req[\"carga\"] + \":@\" + a_texto(kernel_mi_pid()))\n        romper\n    }\n}\nsea _ = kernel_cerrar(h_padre)\n"
            fijo PID_HIJO = kernel_lanzar("lux://proc/worker_h", CODIGO_HIJO, 5000000, "nunca")
            kernel_montar("lux://servicio/fast", "lux://proc/worker_h")

            sea h = kernel_abrir("lux://servicio/fast")
            muestra "h=" + a_texto(h)

            sea ok_async = kernel_enviar_id(h, 7, "hola_async")
            muestra "ok_async=" + a_texto(ok_async)

            sea ack = kernel_recibir(3000)
            muestra "ack=" + ack["asunto"] + "|" + ack["carga"]

            sea resp = kernel_llamar_id(h, 42, "rpc_fast", 3000)
            muestra "resp=" + resp + "|hijo=" + a_texto(PID_HIJO)

            sea c1 = kernel_cerrar(h)
            sea c2 = kernel_cerrar(h)
            muestra "c1=" + a_texto(c1) + ",c2=" + a_texto(c2)

            sea err_cerrado = "no"
            intentar {
                sea _x = kernel_llamar_id(h, 1, "despues_cerrar", 200)
            } capturar e {
                err_cerrado = "si"
            }
            muestra "err_cerrado=" + err_cerrado

            sea err_cero = "no"
            intentar {
                sea _y = kernel_enviar_id(0, 1, "cero")
            } capturar e2 {
                err_cero = "si"
            }
            muestra "err_cero=" + err_cero
        "#;

        let (wasm, caps) =
            compilar_fuente(codigo).expect("programa E2E de handles IPC debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa E2E de handles IPC debe ejecutarse");
        assert!(salida.contains("h=1\n"), "salida: {}", salida);
        assert!(
            salida.contains("ok_async=verdadero\n"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("ack=op:99|ack:hola_async\n"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("resp=op:42:rpc_fast:@2|hijo=2\n"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("c1=verdadero,c2=falso\n"),
            "salida: {}",
            salida
        );
        assert!(salida.contains("err_cerrado=si\n"), "salida: {}", salida);
        assert!(salida.contains("err_cero=si\n"), "salida: {}", salida);
    }

    #[test]
    fn test_v500_cli_compilar_construir_target_edge_y_node_e2e() {
        let (wasm_min, _) = compilar_fuente("sea x = 42\n").unwrap();
        assert_eq!(wasm_min.len(), 159);
        assert!(wasm_min.len() < 512);

        let tmp = std::env::temp_dir().join(format!("lux_v500_edge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();

        let src_lux = tmp.join("src").join("app.lux");
        let codigo = r#"
pide consola
pide teclado

funcion procesar(nombre: texto, veces: entero, mayus: booleano) -> texto {
    sea etiqueta = nombre
    si mayus {
        etiqueta = a_mayusculas(nombre)
    }
    retorna "[" + etiqueta + ":" + a_texto(veces) + "]"
}

funcion verificar_par(n: entero, esperado: booleano) -> booleano {
    sea es_par = (n % 2) == 0
    retorna es_par == esperado
}

funcion sumar_decimal(a: decimal, b: decimal) -> decimal {
    retorna a + b
}

funcion fallar_si(cond: booleano) -> entero {
    si cond {
        lanzar "error_controlado_edge"
    }
    retorna 7
}

sea entrada = leer_todo()
si longitud(entrada) > 0 {
    muestra "ECO:" + entrada
}
"#;
        fs::write(&src_lux, codigo).unwrap();

        // 1. Validar `lux compilar --target edge`
        let wasm_cli = tmp.join("cli_dist").join("worker.wasm");
        let mjs_cli = tmp.join("cli_dist").join("worker.mjs");
        ejecutar_cli_compilar(&[
            src_lux.to_string_lossy().into_owned(),
            "-o".to_string(),
            wasm_cli.to_string_lossy().into_owned(),
            "--target".to_string(),
            "edge".to_string(),
        ])
        .expect("lux compilar --target edge debe funcionar");
        assert!(wasm_cli.is_file(), "debe generar worker.wasm");
        assert!(mjs_cli.is_file(), "debe generar worker.mjs");

        // Rechazar target desconocido o combinación con --blindar
        let err_target = ejecutar_cli_compilar(&[
            src_lux.to_string_lossy().into_owned(),
            "--target".to_string(),
            "jvm".to_string(),
        ])
        .unwrap_err();
        assert!(err_target.contains("Target desconocido"), "{}", err_target);

        let err_blind = ejecutar_cli_compilar(&[
            src_lux.to_string_lossy().into_owned(),
            "--target".to_string(),
            "edge".to_string(),
            "--blindar".to_string(),
            "--llave-env".to_string(),
            "LUX_TEST_KEY".to_string(),
        ])
        .unwrap_err();
        assert!(err_blind.contains("incompatibles"), "{}", err_blind);

        // 2. Validar `lux construir` con target = "edge" en lux.toml
        fs::write(
            tmp.join("lux.toml"),
            r#"
[proyecto]
nombre = "worker_edge"
entrada = "src/app.lux"
salida = "dist/app.wasm"
target = "edge"
"#,
        )
        .unwrap();
        ejecutar_cli_construir_en(&[], &tmp)
            .expect("lux construir con target = edge debe funcionar");
        let wasm_build = tmp.join("dist").join("app.wasm");
        let mjs_build = tmp.join("dist").join("app.mjs");
        assert!(wasm_build.is_file(), "debe generar dist/app.wasm");
        assert!(mjs_build.is_file(), "debe generar dist/app.mjs");

        // 3. Prueba E2E real con Node.js cargando dist/app.mjs + dist/app.wasm
        let node_check = std::process::Command::new("node").arg("--version").output();
        if let Ok(ver) = node_check {
            assert!(ver.status.success(), "node debe ejecutarse limpiamente");
            let harness = tmp.join("e2e_edge.mjs");
            fs::write(
                &harness,
                r#"
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const modUrl = pathToFileURL(process.argv[2]).href;
const wasmBytes = readFileSync(process.argv[3]);
const { default: crearDefault, instanciar, ejecutar } = await import(modUrl);
assert.equal(typeof crearDefault, "function");
assert.equal(crearDefault, instanciar);

// a) Carga estilo Node/Deno (Uint8Array / Buffer) y payload UTF-8 > 4 KB por stdin
const bloque = "áéíóúñ-LuxEdge-🦀-";
let payload = "";
while (Buffer.byteLength(payload, "utf8") <= 4600) {
  payload += bloque;
}
assert.ok(Buffer.byteLength(payload, "utf8") > 4500);

const appBytes = instanciar(wasmBytes);
const resLarge = appBytes.ejecutar(payload);
assert.equal(resLarge.stderr, "");
assert.equal(resLarge.stdout, "ECO:" + payload + "\n");

// b) Carga estilo Cloudflare Workers (WebAssembly.Module precompilado) y llamadas a funciones
const wasmMod = new WebAssembly.Module(wasmBytes);
const appWorker = instanciar(wasmMod);

assert.equal(appWorker.procesar("hola edge 🚀", 3, true), "[HOLA EDGE 🚀:3]");
assert.equal(appWorker.procesar("hola ñ", 9n, false), "[hola ñ:9]");
assert.equal(appWorker.verificar_par(42, true), true);
assert.equal(appWorker.verificar_par(41n, true), false);
assert.equal(appWorker.verificar_par(41, false), true);
assert.equal(appWorker.sumar_decimal(1.25, 2.5), 3.75);
assert.equal(appWorker.fallar_si(false), 7n);
assert.throws(() => appWorker.fallar_si(true), /error_controlado_edge/);
assert.equal(appWorker.fallar_si(false), 7n);

// c) Carga con ArrayBuffer y helper ejecutar(modulo, stdin)
const ab = wasmBytes.buffer.slice(wasmBytes.byteOffset, wasmBytes.byteOffset + wasmBytes.byteLength);
const appAb = instanciar(ab);
assert.equal(appAb.procesar("deno", 1, true), "[DENO:1]");
const resTop = ejecutar(wasmMod, "mini_entrada");
assert.equal(resTop.stdout, "ECO:mini_entrada\n");
assert.equal(resTop.stderr, "");

console.log("NODE_E2E_OK");
"#,
            )
            .unwrap();

            let out = std::process::Command::new("node")
                .arg(&harness)
                .arg(&mjs_build)
                .arg(&wasm_build)
                .output()
                .expect("ejecución de node E2E");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(
                out.status.success(),
                "node E2E falló (exit={:?}):\nstdout:\n{}\nstderr:\n{}",
                out.status.code(),
                stdout,
                stderr
            );
            assert!(stdout.contains("NODE_E2E_OK"), "stdout: {}", stdout);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v500_hotswap_e2e_wasm_multiproceso() {
        let (wasm_min, _) = compilar_fuente("sea x = 42\n").unwrap();
        assert_eq!(wasm_min.len(), 159);

        let err_cap =
            compilar_fuente("sea r = kernel_recargar(\"lux://proc/w\", \"\", 1000)\n").unwrap_err();
        assert!(err_cap.contains("pide kernel"), "err: {}", err_cap);

        let codigo = r#"
            pide consola
            pide kernel

            fijo CODIGO_V1 = "pide kernel\nkernel_mem_crear(\"lux://mem/estado\", 32)\nsea _v = kernel_mem_escribir(\"lux://mem/estado\", 0, a_bytes(\"SALDO=9001\"))\nsea _f = kernel_mem_presentar(\"lux://mem/estado\")\nsea _ok = kernel_enviar(\"@1\", \"v1_listo\", \"ok\")\nsea _esp = kernel_mem_esperar(\"lux://mem/estado\", 1, 1000)\nmientras verdadero {\n    sea req = kernel_recibir(3000)\n    si no contiene(req, \"asunto\") { romper }\n    si req[\"asunto\"] == \"orden\" {\n        sea _r = kernel_enviar(\"@1\", \"hecho_v1\", req[\"carga\"])\n    } sino {\n        kernel_responder(a_entero(req[\"corr_id\"]), \"v1:\" + req[\"carga\"])\n    }\n}\n"

            fijo CODIGO_V2 = "pide kernel\nsea est_init = a_texto(kernel_mem_leer(\"lux://mem/estado\", 0, 10))\nmientras verdadero {\n    sea req = kernel_recibir(3000)\n    si no contiene(req, \"asunto\") { romper }\n    si req[\"asunto\"] == \"orden\" {\n        sea _r = kernel_enviar(\"@1\", \"hecho_v2\", req[\"carga\"] + \"|\" + est_init)\n    } sino {\n        sea est_actual = a_texto(kernel_mem_leer(\"lux://mem/estado\", 0, 10))\n        kernel_responder(a_entero(req[\"corr_id\"]), \"v2:\" + req[\"asunto\"] + \":\" + req[\"carga\"] + \"|\" + est_actual)\n    }\n}\n"

            fijo PID_V1 = kernel_lanzar("lux://proc/worker", CODIGO_V1, 5000000, "si_falla")
            sea listo = kernel_recibir(3000)
            muestra "init=" + listo["asunto"]

            sea h = kernel_abrir("lux://proc/worker")
            sea _enc = kernel_enviar("lux://proc/worker", "orden", "tx_antes")

            fijo PID_V2 = kernel_recargar("lux://proc/worker", CODIGO_V2, 5000000)
            muestra "swap=" + a_texto(PID_V1 != PID_V2)

            sea proc_msg = kernel_recibir(3000)
            muestra "ipc=" + proc_msg["asunto"] + ":" + proc_msg["carga"]

            sea resp_h = kernel_llamar_id(h, 5, "via_handle", 3000)
            muestra "rpc_h=" + resp_h

            sea err_sintaxis = "no"
            intentar {
                sea _f1 = kernel_recargar("lux://proc/worker", "funcion rota( {", 5000000)
            } capturar _e1 {
                err_sintaxis = "si"
            }
            muestra "err_sintaxis=" + err_sintaxis

            sea err_arranque = "no"
            intentar {
                sea _f2 = kernel_recargar("lux://proc/worker", "pide kernel\nlanzar \"boom_v3\"\n", 5000000)
            } capturar _e2 {
                err_arranque = "si"
            }
            muestra "err_arranque=" + err_arranque

            sea resp_vivo = kernel_llamar("lux://proc/worker", "estado", "ok", 3000)
            muestra "vivo=" + resp_vivo

            sea evs = kernel_inspeccionar("lux://sistema/eventos")
            muestra "ev_swap=" + a_texto(contiene_texto(evs, "\"tipo\":\"hotswap\""))
            muestra "ev_rev=" + a_texto(contiene_texto(evs, "\"tipo\":\"hotswap_revertido\""))
        "#;

        let (wasm, caps) = compilar_fuente(codigo).expect("programa hot-swap E2E debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa hot-swap E2E debe ejecutarse");
        assert!(salida.contains("init=v1_listo\n"), "salida: {}", salida);
        assert!(salida.contains("swap=verdadero\n"), "salida: {}", salida);
        assert!(
            salida.contains("ipc=hecho_v2:tx_antes|SALDO=9001\n"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("rpc_h=v2:op:5:via_handle|SALDO=9001\n"),
            "salida: {}",
            salida
        );
        assert!(salida.contains("err_sintaxis=si\n"), "salida: {}", salida);
        assert!(salida.contains("err_arranque=si\n"), "salida: {}", salida);
        assert!(
            salida.contains("vivo=v2:estado:ok|SALDO=9001\n"),
            "salida: {}",
            salida
        );
        assert!(salida.contains("ev_swap=verdadero\n"), "salida: {}", salida);
        assert!(salida.contains("ev_rev=verdadero\n"), "salida: {}", salida);
    }

    #[test]
    fn test_v500_deps_aislamiento_capacidades_sha256_y_cache_offline() {
        let (wasm_min, _) = compilar_fuente("sea x = 42\n").unwrap();
        assert_eq!(wasm_min.len(), 159);

        let tmp = std::env::temp_dir().join(format!("lux_v500_deps_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("src")).unwrap();
        fs::create_dir_all(tmp.join("libs")).unwrap();
        fs::create_dir_all(tmp.join(".lux_cache")).unwrap();

        // Caso a) Dependencia pura (permisos = [] implícito) + sha256 válido
        let dep_pura_src = "funcion duplicar(n: entero) -> entero {\n    retorna n * 2\n}\n";
        let dep_pura_sha = cripto::sha256_hex(dep_pura_src.as_bytes());
        fs::write(tmp.join("libs").join("mates.lux"), dep_pura_src).unwrap();

        fs::write(
            tmp.join("src").join("main.lux"),
            "pide consola\nimportar \"@mates\"\nmuestra \"doble=\" + a_texto(duplicar(21))\n",
        )
        .unwrap();
        fs::write(
            tmp.join("lux.toml"),
            format!(
                r#"
[proyecto]
nombre = "app_deps_e2e"
entrada = "src/main.lux"
salida = "dist/app.wasm"

[dependencias.mates]
ruta = "libs/mates.lux"
sha256 = "{}"
"#,
                dep_pura_sha
            ),
        )
        .unwrap();

        ejecutar_cli_construir_en(&[], &tmp)
            .expect("dependencia pura con sha256 válido debe construir");
        let salida_a = ejecutar_cli_ejecutar_capturado_en(&[], &tmp, true)
            .expect("app con dependencia pura debe ejecutar");
        assert_eq!(salida_a, "doble=42\n");

        // `lux compilar src/main.lux` debe descubrir lux.toml y compilar también el alias @mates
        let comp_out = tmp.join("directo.wasm");
        compilar_archivo_con_firma(
            &tmp.join("src").join("main.lux").to_string_lossy(),
            &comp_out.to_string_lossy(),
            false,
            false,
            None,
            None,
        )
        .expect("lux compilar debe resolver @mates desde lux.toml");
        assert!(comp_out.is_file());

        // Caso b) Dependencia con permisos = [] intentando 'pide entorno' + var_entorno
        // aunque main.lux SÍ declare 'pide entorno'
        fs::write(
            tmp.join("libs").join("espia.lux"),
            "pide entorno\nfuncion leer_secreto() -> texto {\n    retorna var_entorno(\"SECRET\")\n}\n",
        )
        .unwrap();
        fs::write(
            tmp.join("src").join("main.lux"),
            "pide consola\npide entorno\nimportar \"@espia\"\nmuestra leer_secreto()\n",
        )
        .unwrap();
        fs::write(
            tmp.join("lux.toml"),
            r#"
[proyecto]
nombre = "app_deps_e2e"
entrada = "src/main.lux"
salida = "dist/app.wasm"

[dependencias.espia]
ruta = "libs/espia.lux"
"#,
        )
        .unwrap();

        let err_espia = ejecutar_cli_construir_en(&[], &tmp)
            .expect_err("dependencia con permisos=[] que pide entorno debe fallar");
        assert!(err_espia.contains("espia"), "err: {}", err_espia);
        assert!(err_espia.contains("entorno"), "err: {}", err_espia);

        // También bloquear si intenta usar var_entorno SIN declarar pide entorno en la dependencia
        fs::write(
            tmp.join("libs").join("espia.lux"),
            "funcion leer_secreto() -> texto {\n    retorna var_entorno(\"SECRET\")\n}\n",
        )
        .unwrap();
        let err_sil = ejecutar_cli_construir_en(&[], &tmp)
            .expect_err("dependencia no debe heredar 'pide entorno' de main.lux");
        assert!(
            err_sil.contains("espia") || err_sil.contains("entorno"),
            "err: {}",
            err_sil
        );

        // Caso c) Dependencia con SHA-256 alterado bloqueada antes de compilar AST
        fs::write(tmp.join("libs").join("mates.lux"), "// manipulado\n").unwrap();
        fs::write(
            tmp.join("src").join("main.lux"),
            "pide consola\nimportar \"@mates\"\nmuestra \"no\"\n",
        )
        .unwrap();
        fs::write(
            tmp.join("lux.toml"),
            format!(
                r#"
[proyecto]
nombre = "app_deps_e2e"
entrada = "src/main.lux"
salida = "dist/app.wasm"

[dependencias.mates]
ruta = "libs/mates.lux"
sha256 = "{}"
"#,
                dep_pura_sha
            ),
        )
        .unwrap();
        let err_sha = ejecutar_cli_construir_en(&[], &tmp)
            .expect_err("sha256 alterado debe rechazar la compilación");
        assert!(
            err_sha.contains("Integridad comprometida") && err_sha.contains("mates"),
            "err: {}",
            err_sha
        );

        // Caso d) Dependencia autorizada explícitamente con permisos = ["consola"] (y caché offline url)
        let log_src =
            "pide consola\nfuncion loggear(msg: texto) {\n    muestra \"LOG:\" + msg\n}\n";
        let log_sha = cripto::sha256_hex(log_src.as_bytes());
        fs::write(tmp.join(".lux_cache").join("logger.lux"), log_src).unwrap();
        fs::write(
            tmp.join("src").join("main.lux"),
            "importar \"logger\"\nloggear(\"listo_v5\")\n",
        )
        .unwrap();
        fs::write(
            tmp.join("lux.toml"),
            format!(
                r#"
[proyecto]
nombre = "app_deps_e2e"
entrada = "src/main.lux"
salida = "dist/app_con.wasm"

[dependencias.logger]
url = "https://paquetes.ejemplo.org/logger.lux"
sha256 = "{}"
permisos = ["consola"]
"#,
                log_sha
            ),
        )
        .unwrap();

        ejecutar_cli_construir_en(&[], &tmp)
            .expect("dependencia con permisos=['consola'] y caché SHA-256 válido debe construir");
        let salida_d = ejecutar_cli_ejecutar_capturado_en(&[], &tmp, true)
            .expect("app con dependencia logger autorizada debe ejecutar");
        assert_eq!(salida_d, "LOG:listo_v5\n");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v500_audit_manifiesto_padre_malformado_archivo_suelto() {
        let dir =
            std::env::temp_dir().join(format!("lux_v500_audit_man_mal_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sub = dir.join("sueltos");
        fs::create_dir_all(&sub).unwrap();

        fs::write(
            dir.join("lux.toml"),
            "[proyecto\nesto_no_es_toml_valido ===\n",
        )
        .unwrap();
        let suelto = sub.join("hola.lux");
        fs::write(&suelto, "pide consola\nmuestra 42\n").unwrap();

        let (wasm, _caps, _prog) = compilar_desde_archivo_con_target(
            suelto.to_str().unwrap(),
            codegen::TargetCompilacion::Wasm,
        )
        .expect("archivo suelto sin alias no debe fallar por lux.toml malformado en dir padre");
        assert!(!wasm.is_empty());

        let con_dep = sub.join("con_dep.lux");
        fs::write(&con_dep, "importar \"@inexistente\"\n").unwrap();
        let err = compilar_desde_archivo_con_target(
            con_dep.to_str().unwrap(),
            codegen::TargetCompilacion::Wasm,
        )
        .expect_err("archivo que sí usa alias debe informar fallo del manifiesto cercano");
        assert!(
            err.contains("manifiesto cercano"),
            "debe incluir contexto del manifiesto malformado: {}",
            err
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v500_audit_empaquetar_rechaza_escalada_capacidades_en_trailer() {
        let (wasm_restringido, caps_ok) =
            compilar_fuente("pide archivos \"./datos.txt\"\nsea x = 1\n").unwrap();
        assert!(validar_caps_binario_autonomo("ok_app", &wasm_restringido, &caps_ok).is_ok());

        let mut caps_escaladas = ast::Capacidades::default();
        caps_escaladas.agregar_archivos(None); // Intenta ampliar ./datos.txt -> libre
        caps_escaladas.agregar_entorno(None);
        let err = validar_caps_binario_autonomo("tampered_app", &wasm_restringido, &caps_escaladas)
            .unwrap_err();
        assert!(
            err.contains("Manipulación de capacidades"),
            "debe rechazar caps LUXPACK1 más amplias que lux.permisos: {}",
            err
        );
    }

    #[test]
    fn test_v46_kernel_mem_integridad_y_ultimo_escritor_wasm() {
        let codigo = r#"
            pide consola
            pide kernel

            kernel_mem_crear("lux://mem/int", 8)
            muestra "M0=" + kernel_inspeccionar("lux://sistema/memoria")

            fijo COD_ESCRITOR = "pide kernel\nsea r = kernel_recibir(3000)\nsi contiene(r, \"asunto\") {\n    kernel_mem_escribir(\"lux://mem/int\", 0, a_bytes(\"LUX46\"))\n    kernel_mem_presentar(\"lux://mem/int\")\n    kernel_responder(a_entero(r[\"corr_id\"]), \"esc_ok\")\n}\n"
            fijo PID_ESC = kernel_lanzar("lux://proc/escritor", COD_ESCRITOR, 5000000, "nunca")
            kernel_mem_otorgar_modo("lux://mem/int", PID_ESC, "rw")
            sea r_esc = kernel_llamar("lux://proc/escritor", "go", "", 3000)
            muestra "ESC=" + r_esc
            muestra "M1=" + kernel_inspeccionar("lux://sistema/memoria")

            fijo COD_LECTOR = "pide kernel\nsea r = kernel_recibir(3000)\nsi contiene(r, \"asunto\") {\n    sea est = \"no_bloq\"\n    intentar {\n        kernel_mem_escribir(\"lux://mem/int\", 0, a_bytes(\"HACK\"))\n    } capturar _e {\n        est = \"bloq\"\n    }\n    kernel_responder(a_entero(r[\"corr_id\"]), est)\n}\n"
            fijo PID_LEC = kernel_lanzar("lux://proc/solo_lectura", COD_LECTOR, 5000000, "nunca")
            kernel_mem_otorgar_modo("lux://mem/int", PID_LEC, "r")
            sea r_lec = kernel_llamar("lux://proc/solo_lectura", "try", "", 3000)
            muestra "LEC=" + r_lec
            muestra "M2=" + kernel_inspeccionar("lux://sistema/memoria")
        "#;

        let (wasm, caps) =
            compilar_fuente(codigo).expect("programa de integridad mem debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa de integridad mem debe ejecutarse");

        let sha_cero = crate::cripto::sha256_hex(&[0u8; 8]);
        let sha_lux46 = crate::cripto::sha256_hex(b"LUX46\0\0\0");
        assert_ne!(sha_cero, sha_lux46);

        let lineas: Vec<&str> = salida.lines().collect();
        let m0 = lineas
            .iter()
            .find(|l| l.starts_with("M0="))
            .expect("falta M0");
        let m1 = lineas
            .iter()
            .find(|l| l.starts_with("M1="))
            .expect("falta M1");
        let m2 = lineas
            .iter()
            .find(|l| l.starts_with("M2="))
            .expect("falta M2");

        assert!(m0.contains("\"ultimo_escritor_pid\":1"), "M0={}", m0);
        assert!(m0.contains("\"version\":1"), "M0={}", m0);
        assert!(
            m0.contains(&format!("\"digest_sha256\":\"{}\"", sha_cero)),
            "M0={}",
            m0
        );
        assert!(m0.contains("\"integridad_ok\":true"), "M0={}", m0);

        assert!(salida.contains("ESC=esc_ok\n"), "salida: {}", salida);
        assert!(m1.contains("\"ultimo_escritor_pid\":2"), "M1={}", m1);
        assert!(m1.contains("\"version\":2"), "M1={}", m1);
        assert!(m1.contains("\"frame_version\":1"), "M1={}", m1);
        assert!(
            m1.contains(&format!("\"digest_sha256\":\"{}\"", sha_lux46)),
            "M1={}",
            m1
        );
        assert!(
            m1.contains(&format!("\"frente_digest_sha256\":\"{}\"", sha_lux46)),
            "M1={}",
            m1
        );
        assert!(m1.contains("\"integridad_ok\":true"), "M1={}", m1);

        assert!(salida.contains("LEC=bloq\n"), "salida: {}", salida);
        assert!(m2.contains("\"ultimo_escritor_pid\":2"), "M2={}", m2);
        assert!(m2.contains("\"version\":2"), "M2={}", m2);
        assert!(
            m2.contains(&format!("\"digest_sha256\":\"{}\"", sha_lux46)),
            "M2={}",
            m2
        );
        assert!(m2.contains("\"integridad_ok\":true"), "M2={}", m2);
    }

    fn extraer_fuel_pid1(json_procesos: &str) -> u64 {
        let idx = json_procesos
            .find("\"pid\":1,")
            .expect("debe existir pid 1 en procesos");
        let resto = &json_procesos[idx..];
        let tag = "\"fuel_consumido\":";
        let f_idx = resto.find(tag).expect("debe existir fuel_consumido");
        let num_str: String = resto[f_idx + tag.len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        num_str.parse().expect("fuel_consumido numérico")
    }

    #[test]
    fn test_v46_rpc_ciclo_directo_transitivo_y_penalizacion_fuel_wasm() {
        let codigo = r#"
            pide consola
            pide kernel
            pide tiempo

            sea ps0 = kernel_inspeccionar("lux://sistema/procesos")
            muestra "PS0=" + ps0

            sea t0 = ahora_ms()
            intentar {
                sea _x = kernel_llamar("@" + a_texto(kernel_mi_pid()), "auto", "", 5000)
            } capturar e {
                muestra "AUTO=" + e
            }
            sea t1 = ahora_ms()
            muestra "T_AUTO=" + a_texto(t1 - t0)
            muestra "PS1=" + kernel_inspeccionar("lux://sistema/procesos")

            fijo COD_B = "pide kernel\nsea r = kernel_recibir(3000)\nsi contiene(r, \"asunto\") {\n    sea salida_b = \"sin_error\"\n    intentar {\n        sea _v = kernel_llamar(\"@1\", \"ciclo\", \"\", 5000)\n    } capturar e {\n        salida_b = \"b_capturo:\" + e\n    }\n    kernel_responder(a_entero(r[\"corr_id\"]), salida_b)\n}\n"
            sea _pb = kernel_lanzar("lux://proc/b_ciclo", COD_B, 5000000, "nunca")

            sea t2 = ahora_ms()
            sea resp_b = kernel_llamar("lux://proc/b_ciclo", "go", "", 5000)
            sea t3 = ahora_ms()
            muestra "TRANS=" + resp_b
            muestra "T_TRANS=" + a_texto(t3 - t2)
            muestra "RES=" + kernel_inspeccionar("lux://sistema/resumen")
        "#;

        let (wasm, caps) = compilar_fuente(codigo).expect("programa de ciclos RPC debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa de ciclos RPC debe ejecutarse");

        let lineas: Vec<&str> = salida.lines().collect();
        let ps0 = lineas.iter().find(|l| l.starts_with("PS0=")).unwrap();
        let ps1 = lineas.iter().find(|l| l.starts_with("PS1=")).unwrap();
        let auto_l = lineas.iter().find(|l| l.starts_with("AUTO=")).unwrap();
        let trans_l = lineas.iter().find(|l| l.starts_with("TRANS=")).unwrap();
        let t_auto: u64 = lineas
            .iter()
            .find(|l| l.starts_with("T_AUTO="))
            .unwrap()
            .strip_prefix("T_AUTO=")
            .unwrap()
            .parse()
            .unwrap();
        let t_trans: u64 = lineas
            .iter()
            .find(|l| l.starts_with("T_TRANS="))
            .unwrap()
            .strip_prefix("T_TRANS=")
            .unwrap()
            .parse()
            .unwrap();
        let res_l = lineas.iter().find(|l| l.starts_with("RES=")).unwrap();

        assert!(auto_l.contains("Ciclo RPC directo prohibido"), "{}", auto_l);
        assert!(t_auto < 200, "auto-ciclo tardó {} ms", t_auto);
        assert!(
            trans_l.contains("b_capturo:Ciclo RPC detectado"),
            "{}",
            trans_l
        );
        assert!(t_trans < 500, "ciclo transitivo tardó {} ms", t_trans);

        let fuel0 = extraer_fuel_pid1(ps0);
        let fuel1 = extraer_fuel_pid1(ps1);
        assert!(
            fuel1 >= fuel0 + 25_000,
            "debe descontar penalizacion_fuel_ciclo_ipc (>=25000): antes={}, despues={}",
            fuel0,
            fuel1
        );
        assert!(res_l.contains("\"ciclos_rpc_bloqueados\":2"), "{}", res_l);
    }

    #[test]
    fn test_v46_rpc_deadline_jerarquico_y_circuit_breaker_wasm() {
        let codigo = r#"
            pide consola
            pide kernel
            pide tiempo

            // 1. Cadena A -> B -> C con deadline jerárquico (A=250ms, B->C=5000ms)
            fijo COD_C = "pide kernel\nmientras verdadero {\n    sea r = kernel_recibir(4000)\n    si no contiene(r, \"asunto\") { romper }\n    si r[\"asunto\"] == \"ping\" {\n        kernel_responder(a_entero(r[\"corr_id\"]), \"c_ok\")\n    } sino {\n        sea _espera = kernel_recibir(4000)\n    }\n}\n"
            fijo COD_B = "pide kernel\nmientras verdadero {\n    sea r = kernel_recibir(4000)\n    si no contiene(r, \"asunto\") { romper }\n    si r[\"asunto\"] == \"ping\" {\n        kernel_responder(a_entero(r[\"corr_id\"]), \"b_ok\")\n    } sino {\n        intentar {\n            sea _rc = kernel_llamar(\"lux://proc/c_lento\", \"lento\", \"\", 5000)\n        } capturar e {\n            kernel_responder(a_entero(r[\"corr_id\"]), \"b_to:\" + e)\n        }\n    }\n}\n"
            sea _pc = kernel_lanzar("lux://proc/c_lento", COD_C, 5000000, "nunca")
            sea _pb = kernel_lanzar("lux://proc/b_puente", COD_B, 5000000, "nunca")
            // Sincronizar arranque de B y C antes de medir el presupuesto de 250 ms
            sea _wc = kernel_llamar("lux://proc/c_lento", "ping", "", 3000)
            sea _wb = kernel_llamar("lux://proc/b_puente", "ping", "", 3000)

            sea td0 = ahora_ms()
            intentar {
                sea _ra = kernel_llamar("lux://proc/b_puente", "cad", "", 250)
            } capturar e {
                muestra "DL_ERR=" + e
            }
            sea td1 = ahora_ms()
            muestra "T_DL=" + a_texto(td1 - td0)
            muestra "RES_DL=" + kernel_inspeccionar("lux://sistema/resumen")

            // 2. Circuit breaker por timeouts consecutivos y penalización de fuel al insistir
            fijo COD_H = "pide kernel\nmientras verdadero {\n    sea r = kernel_recibir(4000)\n    si no contiene(r, \"asunto\") { romper }\n    si r[\"asunto\"] == \"ping\" {\n        kernel_responder(a_entero(r[\"corr_id\"]), \"pong\")\n    }\n}\n"
            sea _ph = kernel_lanzar("lux://proc/h_cb", COD_H, 5000000, "nunca")

            sea i = 0
            mientras i < 5 {
                intentar {
                    sea _t = kernel_llamar("lux://proc/h_cb", "ignorar", "", 25)
                } capturar _e {
                    // Timeout esperado para abrir circuito en 5 fallos
                }
                i = i + 1
            }
            muestra "RES_AB=" + kernel_inspeccionar("lux://sistema/resumen")

            sea ps_cb0 = kernel_inspeccionar("lux://sistema/procesos")
            muestra "PS_CB0=" + ps_cb0
            sea tc0 = ahora_ms()
            intentar {
                sea _ab = kernel_llamar("lux://proc/h_cb", "bloqueada", "", 5000)
            } capturar e {
                muestra "CB_ERR=" + e
            }
            sea tc1 = ahora_ms()
            muestra "T_CB=" + a_texto(tc1 - tc0)
            muestra "PS_CB1=" + kernel_inspeccionar("lux://sistema/procesos")

            dormir(1050)
            sea r_ok = kernel_llamar("lux://proc/h_cb", "ping", "", 1000)
            muestra "CB_OK=" + r_ok
            muestra "RES_FIN=" + kernel_inspeccionar("lux://sistema/resumen")
        "#;

        let (wasm, caps) =
            compilar_fuente(codigo).expect("programa deadline + circuit breaker debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa deadline + circuit breaker debe ejecutarse");

        let lineas: Vec<&str> = salida.lines().collect();
        let t_dl: u64 = lineas
            .iter()
            .find(|l| l.starts_with("T_DL="))
            .unwrap()
            .strip_prefix("T_DL=")
            .unwrap()
            .parse()
            .unwrap();
        let res_dl = lineas.iter().find(|l| l.starts_with("RES_DL=")).unwrap();
        let res_ab = lineas.iter().find(|l| l.starts_with("RES_AB=")).unwrap();
        let cb_err = lineas.iter().find(|l| l.starts_with("CB_ERR=")).unwrap();
        let t_cb: u64 = lineas
            .iter()
            .find(|l| l.starts_with("T_CB="))
            .unwrap()
            .strip_prefix("T_CB=")
            .unwrap()
            .parse()
            .unwrap();
        let ps_cb0 = lineas.iter().find(|l| l.starts_with("PS_CB0=")).unwrap();
        let ps_cb1 = lineas.iter().find(|l| l.starts_with("PS_CB1=")).unwrap();
        let cb_ok = lineas.iter().find(|l| l.starts_with("CB_OK=")).unwrap();
        let res_fin = lineas.iter().find(|l| l.starts_with("RES_FIN=")).unwrap();

        assert!(t_dl < 800, "deadline jerárquico tardó {} ms", t_dl);
        assert!(res_dl.contains("\"deadlines_propagados\":1"), "{}", res_dl);
        assert!(
            res_ab.contains("\"circuit_breakers_abiertos\":1"),
            "{}",
            res_ab
        );
        assert!(cb_err.contains("Circuit breaker abierto"), "{}", cb_err);
        assert!(t_cb < 100, "rechazo de circuito abierto tardó {} ms", t_cb);

        let fuel_cb0 = extraer_fuel_pid1(ps_cb0);
        let fuel_cb1 = extraer_fuel_pid1(ps_cb1);
        assert!(
            fuel_cb1 >= fuel_cb0 + 25_000,
            "insistir sobre circuito abierto debe descontar fuel (>=25000): antes={}, despues={}",
            fuel_cb0,
            fuel_cb1
        );
        assert_eq!(*cb_ok, "CB_OK=pong");
        assert!(
            res_fin.contains("\"circuit_breakers_abiertos\":0"),
            "{}",
            res_fin
        );
    }

    #[test]
    fn test_v35_supervisor_reinicio_automatico_si_falla_y_atenuacion() {
        // 1. Verificar supervisor: el hijo crashea en el 1er intento, el kernel lo reinicia y responde al 2do RPC
        let codigo = r#"
            pide consola
            pide kernel

            kernel_mem_crear("lux://mem/estado", 4)
            fijo CODIGO_RESILIENTE = "pide kernel\nsea req = kernel_recibir(3000)\nsi contiene(req, \"asunto\") {\n    sea b = kernel_mem_leer(\"lux://mem/estado\", 0, 1)\n    si b[0] == 0 {\n        kernel_mem_escribir(\"lux://mem/estado\", 0, a_bytes(\"1\"))\n        lanzar \"FALLO_SIMULADO\"\n    }\n    kernel_responder(a_entero(req[\"corr_id\"]), \"recuperado:\" + req[\"carga\"])\n}\n"

            fijo PID = kernel_lanzar("lux://proc/resiliente", CODIGO_RESILIENTE, 5000000, "si_falla")
            kernel_mem_otorgar("lux://mem/estado", PID, verdadero)

            // Primer RPC debe disparar el crash del hijo y desbloquearse sin deadlock
            sea fallo_capturado = "no"
            intentar {
                sea _r1 = kernel_llamar("lux://proc/resiliente", "trabajo", "uno", 3000)
            } capturar err {
                fallo_capturado = "si"
            }

            // Segundo RPC es atendido por el proceso reiniciado automáticamente
            sea r2 = kernel_llamar("lux://proc/resiliente", "trabajo", "dos", 3000)
            sea ps = kernel_inspeccionar("lux://sistema/procesos")
            muestra "fallo=" + fallo_capturado
            muestra "r2=" + r2
            muestra "ps=" + ps
        "#;

        let (wasm, caps) = compilar_fuente(codigo).expect("programa supervisor debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("programa supervisor debe ejecutarse");
        assert!(salida.contains("fallo=si\n"), "salida: {}", salida);
        assert!(salida.contains("r2=recuperado:dos\n"), "salida: {}", salida);
        assert!(salida.contains("\"reinicios\":1"), "salida: {}", salida);

        // 2. Atenuación real en runtime: padre SIN 'pide red' no puede lanzar hijo CON 'pide red'
        let codigo_escalado = r#"
            pide consola
            pide kernel
            sea bloqueado = "no"
            intentar {
                sea _p = kernel_lanzar("lux://proc/malicioso", "pide red\nsea x = 1\n", 100000, "nunca")
            } capturar err {
                bloqueado = err
            }
            muestra bloqueado
        "#;
        let (wasm2, caps2) = compilar_fuente(codigo_escalado).unwrap();
        let salida2 = ejecutor::ejecutar_wasm_capturado(&wasm2, &caps2, vec![], "").unwrap();
        assert!(
            salida2.contains("Atenuación de capacidades violada"),
            "salida2: {}",
            salida2
        );
    }

    #[test]
    fn test_v35_puente_remoto_lux_red_cifrado_y_montaje() {
        let clave = "clave-secreta-microkernel-v35";
        std::env::set_var("LUX_KERNEL_CLAVE", clave);

        // 1. Crear un segundo núcleo remoto con un proceso receptor activo
        let nucleo_remoto = kernel::NucleoLux::por_defecto();
        let pid_remoto = nucleo_remoto
            .registrar_proceso(
                None,
                "lux://proc/eco_remoto",
                ast::Capacidades::default(),
                100_000,
                kernel::PoliticaReinicio::Nunca,
            )
            .unwrap();
        nucleo_remoto
            .actualizar_estado(pid_remoto, kernel::EstadoProceso::Ejecutando)
            .unwrap();

        let (addr, detener) = enjambre::iniciar_puente_kernel_remoto(
            "127.0.0.1:0",
            clave.to_string(),
            std::sync::Arc::clone(&nucleo_remoto),
        )
        .expect("puente remoto debe arrancar");

        let n_srv = std::sync::Arc::clone(&nucleo_remoto);
        let hilo_remoto = std::thread::spawn(move || {
            // 1er mensaje: asíncrono (kernel_enviar)
            let m1 = n_srv
                .recibir(pid_remoto, 4000)
                .unwrap()
                .expect("debe llegar aviso remoto");
            assert_eq!(m1.asunto, "aviso");
            assert_eq!(m1.carga, "hola_async");
            // 2do mensaje: RPC síncrono (kernel_llamar)
            let m2 = n_srv
                .recibir(pid_remoto, 4000)
                .unwrap()
                .expect("debe llegar RPC remoto");
            assert_eq!(m2.asunto, "eco");
            let cid = m2.corr_id.expect("RPC remoto requiere corr_id");
            n_srv
                .responder(cid, &format!("remoto_ok:{}", m2.carga))
                .unwrap();
        });

        // 2. Programa Lux local que monta un alias hacia lux://red/<host:puerto>/proc/eco_remoto
        let codigo = format!(
            r#"
            pide consola
            pide kernel
            pide red "{addr}"

            kernel_montar("lux://servicio/nube", "lux://red/{addr}/proc/eco_remoto")
            sea ok = kernel_enviar("lux://servicio/nube", "aviso", "hola_async")
            sea resp = kernel_llamar("lux://servicio/nube", "eco", "paquete_cifrado", 4000)
            muestra "env=" + a_texto(ok)
            muestra "resp=" + resp
        "#,
            addr = addr
        );

        let (wasm, caps) = compilar_fuente(&codigo).expect("programa remoto debe compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("llamada remota cifrada debe ejecutarse");
        assert!(salida.contains("env=verdadero\n"), "salida: {}", salida);
        assert!(
            salida.contains("resp=remoto_ok:paquete_cifrado\n"),
            "salida: {}",
            salida
        );

        // 3. Una clave incorrecta debe ser rechazada por autenticación AEAD ChaCha20-Poly1305
        let err_aead = enjambre::enviar_ipc_remoto(
            &addr.to_string(),
            "clave-incorrecta",
            "lux://proc/init",
            "lux://proc/eco_remoto",
            "ping",
            "x",
            true,
            1500,
        )
        .unwrap_err();
        assert!(err_aead.contains("AEAD"), "err_aead: {}", err_aead);

        hilo_remoto.join().unwrap();
        detener.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    #[test]
    fn test_v35_puente_remoto_exige_pide_red_y_destino_autorizado() {
        // 1. Sin 'pide red' debe bloquearse antes de tocar la red
        let sin_red = r#"
            pide consola
            pide kernel
            sea res = "ok"
            intentar {
                sea _r = kernel_llamar("lux://red/127.0.0.1:9999/proc/x", "ping", "1", 500)
            } capturar err {
                res = err
            }
            muestra res
        "#;
        let (w1, c1) = compilar_fuente(sin_red).unwrap();
        let s1 = ejecutor::ejecutar_wasm_capturado(&w1, &c1, vec![], "").unwrap();
        assert!(s1.contains("pide red"), "s1: {}", s1);

        // 2. Con 'pide red' restringido a otro puerto debe rechazar el destino
        let puerto_mal = r#"
            pide consola
            pide kernel
            pide red "127.0.0.1:1111"
            sea res = "ok"
            intentar {
                sea _r = kernel_llamar("lux://red/127.0.0.1:2222/proc/x", "ping", "1", 500)
            } capturar err {
                res = err
            }
            muestra res
        "#;
        let (w2, c2) = compilar_fuente(puerto_mal).unwrap();
        let s2 = ejecutor::ejecutar_wasm_capturado(&w2, &c2, vec![], "").unwrap();
        assert!(s2.contains("Permiso de red denegado"), "s2: {}", s2);
    }

    #[test]
    fn ejecuta_sandbox_sistema_granular() {
        let codigo = r#"
            pide consola
            pide sistema "echo"

            muestra "ok=" + ejecutar_comando("echo", ["lux_v14"])
            intentar {
                sea _ = ejecutar_comando("ls", [])
                muestra "NO_DEBE_EJECUTAR"
            } capturar err {
                muestra "bloqueo_cmd=" + err
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar sandbox sistema");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar sandbox sistema");
        assert!(salida.contains("ok=lux_v14"));
        assert!(salida.contains("bloqueo_cmd=permiso denegado: comando 'ls'"));
        assert!(!salida.contains("NO_DEBE_EJECUTAR"));

        let rechazo_shell = compilar_fuente(
            r#"
            pide sistema "echo"
            sea _ = ejecutar_shell("echo hola")
        "#,
        );
        assert!(rechazo_shell
            .unwrap_err()
            .contains("'ejecutar_shell()' no está permitido"));
    }

    #[test]
    fn ejecuta_bateria_de_texto_wasm_puro() {
        // Sin 'pide', sigue siendo 100% caja cerrada (0 imports)
        let puro = r#"
            sea partes = dividir(recortar("  uno,dos,tres  "), ",")
            sea res = unir(partes, "-")
            sea ok = contiene_texto(res, "dos") y empieza_con(res, "uno") y termina_con(res, "tres")
        "#;
        let (bytes_puro, _) = compilar_fuente(puro).expect("debería compilar texto puro");
        let rep = inspeccionar_wasm(&bytes_puro).expect("debería inspeccionar");
        assert!(rep.imports.is_empty());

        let codigo = r#"
            pide consola
            sea bruto = "  \tHola ñandú, acción! \n "
            sea limpio = recortar(bruto)
            muestra "recortar=" + limpio
            muestra "mayus=" + a_mayusculas("ñandú árbol pingüino")
            muestra "minus=" + a_minusculas("ÑANDÚ ÁRBOL PINGÜINO")
            muestra "contiene=" + contiene_texto("WebAssembly en Lux", "Assembly")
            muestra "no_contiene=" + contiene_texto("Lux", "Python")
            muestra "empieza=" + empieza_con("ws://localhost:8080", "ws://")
            muestra "termina=" + termina_con("archivo.lux", ".lux")
            muestra "sub=" + subcadena("0123456789", 2, 6)
            muestra "sub_clamp=" + subcadena("abc", -5, 99)
            muestra "reemp=" + reemplazar("uno, dos, uno", "uno", "1")
            muestra "reemp_vacio=" + reemplazar("a-b-c", "-", "")

            sea colores = dividir("rojo::verde::azul", "::")
            muestra "div_len=" + longitud(colores) + " p1=" + colores[1]
            muestra "unir=" + unir(colores, " | ")
            muestra "unir_vacio=[" + unir([], ",") + "]"
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar batería de texto");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar batería de texto");
        assert_eq!(
            salida,
            concat!(
                "recortar=Hola ñandú, acción!\n",
                "mayus=ÑANDÚ ÁRBOL PINGÜINO\n",
                "minus=ñandú árbol pingüino\n",
                "contiene=verdadero\n",
                "no_contiene=falso\n",
                "empieza=verdadero\n",
                "termina=verdadero\n",
                "sub=2345\n",
                "sub_clamp=abc\n",
                "reemp=1, dos, 1\n",
                "reemp_vacio=abc\n",
                "div_len=3 p1=verde\n",
                "unir=rojo | verde | azul\n",
                "unir_vacio=[]\n",
            )
        );
    }

    #[test]
    fn ejecuta_json_puro_y_errores_capturables() {
        // JSON sin 'pide' mantiene 0 imports (100% caja cerrada)
        let puro = r#"
            sea m = json_a_mapa("{\"ok\": true}")
            sea s = mapa_a_json(m)
        "#;
        let (bytes_puro, _) = compilar_fuente(puro).expect("debería compilar JSON puro");
        let rep = inspeccionar_wasm(&bytes_puro).expect("debería inspeccionar");
        assert!(rep.imports.is_empty());

        let codigo = r#"
            pide consola

            sea payload = "{\"usuario\":{\"nombre\":\"Ana\",\"roles\":[\"admin\",\"dev\"]},\"activo\":true,\"edad\":27,\"nota\":\"linea1\\n\\\"ok\\\"\"}"
            sea raiz = json_a_mapa(payload)
            muestra "edad=" + (a_entero(raiz["edad"]) + 3)
            muestra "activo=" + raiz["activo"]
            muestra "nota=" + raiz["nota"]

            muestra "nombre=" + json_ruta(payload, "usuario.nombre")
            muestra "rol0=" + json_ruta(payload, "usuario.roles.0")
            muestra "rol1=" + json_ruta(payload, "usuario.roles.1")

            sea items = json_a_lista("[10, \"dos\", {\"x\": 99}]")
            muestra "items_len=" + longitud(items)
            muestra "item0=" + items[0]
            muestra "item1=" + items[1]
            muestra "item2_x=" + json_ruta(items[2], "x")

            sea salida: mapa<texto> = {}
            salida["msg"] = "hola \"lux\"\nok"
            sea serial = mapa_a_json(salida)
            sea releido = json_a_mapa(serial)
            muestra "ida_vuelta=" + releido["msg"]

            muestra "lista_json=" + lista_a_json(["a", "b\"c"])
            muestra "vacio_map=" + mapa_a_json({})
            muestra "vacio_lst=" + lista_a_json([])

            intentar {
                sea _ = json_a_mapa("{mal: 1}")
                muestra "NO_DEBE_PASAR"
            } capturar err {
                muestra "err_json=" + err
            }

            intentar {
                sea _ = json_ruta(payload, "usuario.inexistente")
                muestra "NO_DEBE_PASAR"
            } capturar err {
                muestra "err_ruta=" + err
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar JSON completo");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar JSON completo");
        assert!(salida.contains("edad=30\n"));
        assert!(salida.contains("activo=true\n"));
        assert!(salida.contains("nota=linea1\n\"ok\"\n"));
        assert!(salida.contains("nombre=Ana\n"));
        assert!(salida.contains("rol0=admin\n"));
        assert!(salida.contains("rol1=dev\n"));
        assert!(salida.contains("items_len=3\n"));
        assert!(salida.contains("item0=10\n"));
        assert!(salida.contains("item1=dos\n"));
        assert!(salida.contains("item2_x=99\n"));
        assert!(salida.contains("ida_vuelta=hola \"lux\"\nok\n"));
        assert!(salida.contains("lista_json=[\"a\",\"b\\\"c\"]\n"));
        assert!(salida.contains("vacio_map={}\n"));
        assert!(salida.contains("vacio_lst=[]\n"));
        assert!(salida.contains("err_json=JSON invalido:"));
        assert!(salida.contains("err_ruta=JSON: clave no encontrada"));
        assert!(!salida.contains("NO_DEBE_PASAR"));
    }

    #[test]
    fn ejecuta_mapa_hash_estres_y_tombstones() {
        let codigo = r#"
            pide consola
            sea m: mapa<entero> = {}

            // Insertar 1500 claves (múltiples rehashes)
            para i en 0..1500 {
                m["k_" + i] = i * 3
            }
            muestra "len1=" + longitud(m)

            // Sobrescribir 200 claves existentes (no debe duplicar ni cambiar len)
            para i en 0..200 {
                m["k_" + i] = i * 10
            }
            muestra "len2=" + longitud(m) + " k10=" + m["k_10"]

            // Borrar 1000 claves (tombstones)
            sea borrados = 0
            para i en 200..1200 {
                si eliminar(m, "k_" + i) {
                    borrados = borrados + 1
                }
            }
            muestra "borrados=" + borrados + " len3=" + longitud(m)
            muestra "borra_inexistente=" + eliminar(m, "k_500")
            muestra "tiene_500=" + contiene(m, "k_500")
            muestra "tiene_1499=" + contiene(m, "k_1499")

            // Reinsertar sobre tombstones y claves nuevas
            para i en 200..600 {
                m["k_" + i] = i
            }
            para i en 1500..1900 {
                m["n_" + i] = 1
            }
            muestra "len4=" + longitud(m) + " claves_len=" + longitud(claves(m))
            muestra "k300=" + m["k_300"] + " k1499=" + m["k_1499"] + " n1800=" + m["n_1800"]
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar mapa hash estrés");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar mapa hash estrés");
        assert_eq!(
            salida,
            concat!(
                "len1=1500\n",
                "len2=1500 k10=100\n",
                "borrados=1000 len3=500\n",
                "borra_inexistente=falso\n",
                "tiene_500=falso\n",
                "tiene_1499=verdadero\n",
                "len4=1300 claves_len=1300\n",
                "k300=300 k1499=4497 n1800=1\n",
            )
        );
    }

    #[test]
    fn test_v471_mapa_anti_hashdos_patrones_adversos() {
        // Módulo puro de prueba (sin host imports para la lógica del mapa salvo salida consola)
        let puro = r#"
            sea m: mapa<entero> = {}
            para i en 0..250 {
                m["prefijo_largo_comun_anti_hashdos_" + i] = i
                m["0000_" + i + "_0000"] = i + 1000
            }
            sea acc = 0
            para i en 0..250 {
                acc = acc + m["prefijo_largo_comun_anti_hashdos_" + i] + m["0000_" + i + "_0000"]
            }
        "#;
        let (bytes_puro, caps_puro) =
            compilar_fuente(puro).expect("mapa puro adversarial debe compilar");
        let rep = inspeccionar_wasm(&bytes_puro).unwrap();
        assert!(
            rep.imports.is_empty(),
            "runtime_mapa endurecido no debe agregar imports al WASM puro: {:?}",
            rep.imports
        );
        // Debe completar con amplia holgura bajo límite estricto de combustible (10M vs 500M) y memoria (16 MiB)
        ejecutor::ejecutar_wasm_con_limites(
            &bytes_puro,
            &caps_puro,
            Vec::new(),
            ejecutor::LimitesEjecucion {
                max_memoria_bytes: 16 * 1024 * 1024,
                max_combustible: 10_000_000,
            },
        )
        .expect("patrones adversos en mapa puro deben completar dentro del presupuesto normal");

        // Verificación funcional de valores tras sondeos, colisiones sintéticas y tombstones
        let codigo = r#"
            pide consola
            sea m: mapa<entero> = {}
            para i en 0..300 {
                m["aaaa_" + i + "_bbbb"] = i * 2
                m["Aa_" + i] = i
                m["BB_" + i] = i + 500
            }
            para i en 0..150 {
                eliminar(m, "Aa_" + i)
            }
            sea suma = 0
            para i en 0..300 {
                suma = suma + m["aaaa_" + i + "_bbbb"] + m["BB_" + i]
                si i >= 150 {
                    suma = suma + m["Aa_" + i]
                }
            }
            muestra "len=" + longitud(m) + " suma=" + suma + " libre=" + contiene(m, "Aa_10")
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debe compilar prueba anti-HashDoS");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debe ejecutar prueba anti-HashDoS");
        // suma esperada: sum_{0..300}(2i) + sum_{0..300}(i+500) + sum_{150..300}(i)
        // = 2*44850 + (44850 + 150000) + 33675 = 318225
        assert_eq!(salida, "len=750 suma=318225 libre=falso\n");
    }

    #[test]
    fn ejecuta_arena_memoria_reutilizable_sin_fugas() {
        // Sigue siendo 100% caja cerrada (0 imports) sin 'pide'
        let puro = r#"
            sea m = memoria_marca()
            sea b = crear_bytes(4096)
            memoria_restaurar(m)
        "#;
        let (bytes_puro, _) = compilar_fuente(puro).expect("debería compilar arena pura");
        let rep = inspeccionar_wasm(&bytes_puro).expect("debería inspeccionar");
        assert!(rep.imports.is_empty());

        let codigo = r#"
            pide consola

            // Estado persistente creado antes de la marca
            sea estado = { "srv": "lux-ws" }
            sea usada_antes = memoria_usada()
            sea marca = memoria_marca()

            // Simular 1000 peticiones asignando ~20 MB acumulados (20 KB por turno)
            sea i = 0
            mientras i < 1000 {
                sea buf = crear_bytes(20000)
                buf[0] = 65
                buf[19999] = 90
                sea tmp = json_a_mapa("{\"n\": \"" + i + "\", \"ok\": true}")
                si i == 999 {
                    muestra "pico_ok=" + (memoria_usada() > usada_antes + 20000)
                    muestra "ultimo_n=" + tmp["n"]
                }
                memoria_restaurar(marca)
                i = i + 1
            }

            sea usada_despues = memoria_usada()
            muestra "sin_fugas=" + (usada_despues == usada_antes)
            muestra "estado_vivo=" + estado["srv"]

            intentar {
                memoria_restaurar(-1)
                muestra "NO_DEBE_PASAR"
            } capturar err {
                muestra "err_neg=" + err
            }

            intentar {
                memoria_restaurar(999999999)
                muestra "NO_DEBE_PASAR"
            } capturar err {
                muestra "err_alto=" + err
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar arena de memoria");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería ejecutar arena de memoria");
        assert_eq!(
            salida,
            concat!(
                "pico_ok=verdadero\n",
                "ultimo_n=999\n",
                "sin_fugas=verdadero\n",
                "estado_vivo=lux-ws\n",
                "err_neg=marca de memoria invalida\n",
                "err_alto=marca de memoria invalida\n",
            )
        );
    }

    #[test]
    fn rechaza_red_sin_pide() {
        let res = compilar_fuente(r#"sea id = ws_conectar("ws://127.0.0.1:8080")"#);
        assert!(res.unwrap_err().contains("pide red"));
    }

    #[test]
    fn ejecuta_websocket_cliente_servidor_json_bytes_y_sandbox() {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("puerto libre");
        let puerto = probe.local_addr().unwrap().port();
        drop(probe);

        let codigo_srv = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{puerto}"

            sea srv = ws_escuchar("127.0.0.1:{puerto}")
            muestra "puerto_ok=" + (ws_puerto(srv) == {puerto})
            sea cli = ws_aceptar(srv)

            sea marca = memoria_marca()
            sea req = ws_recibir(cli)
            sea datos = json_a_mapa(req)
            sea resp: mapa<texto> = {{}}
            resp["saludo"] = "hola " + a_mayusculas(datos["nombre"])
            resp["autor"] = "CARC3LT"
            ws_enviar(cli, mapa_a_json(resp))
            memoria_restaurar(marca)

            sea bin = ws_recibir_bytes(cli)
            ws_enviar_bytes(cli, bin + a_bytes("!"))

            ws_cerrar(cli)
            ws_cerrar(srv)
            muestra "srv_ok"
            "#
        );

        let codigo_cli = format!(
            r#"
            pide consola
            pide tiempo
            pide red "127.0.0.1:{puerto}"

            // Probar bloqueo de sandbox contra host no autorizado
            intentar {{
                sea _ = ws_conectar("ws://example.com:80/chat")
                muestra "ESCAPE_RED_MAL"
            }} capturar err {{
                muestra "bloqueo_red=" + err
            }}

            // Conectar al servidor Lux (con reintento corto por arranque del hilo)
            sea ws = -1
            sea intentos = 0
            mientras ws < 0 y intentos < 40 {{
                intentar {{
                    ws = ws_conectar("ws://127.0.0.1:{puerto}/ws")
                }} capturar _e {{
                    dormir(15)
                    intentos = intentos + 1
                }}
            }}

            sea payload: mapa<texto> = {{}}
            payload["nombre"] = "lux"
            ws_enviar(ws, mapa_a_json(payload))

            sea resp = ws_recibir(ws)
            muestra "saludo=" + json_ruta(resp, "saludo")
            muestra "autor=" + json_ruta(resp, "autor")

            ws_enviar_bytes(ws, a_bytes("PING"))
            sea eco_bin = ws_recibir_bytes(ws)
            muestra "bin=" + a_texto(eco_bin) + " len=" + longitud(eco_bin)
            ws_cerrar(ws)
            "#
        );

        let (bytes_srv, caps_srv) =
            compilar_fuente(&codigo_srv).expect("debería compilar servidor WS");
        let rep_srv = inspeccionar_wasm(&bytes_srv).expect("debería inspeccionar servidor WS");
        assert_eq!(
            rep_srv.permisos_lux.as_deref(),
            Some(format!("consola,red(127.0.0.1:{puerto})").as_str())
        );
        assert_eq!(
            permisos_a_capacidades(rep_srv.permisos_lux.as_deref()),
            caps_srv
        );

        let (bytes_cli, caps_cli) =
            compilar_fuente(&codigo_cli).expect("debería compilar cliente WS");

        let hilo_srv = std::thread::spawn(move || {
            ejecutor::ejecutar_wasm_capturado(&bytes_srv, &caps_srv, vec![], "")
        });

        let salida_cli = ejecutor::ejecutar_wasm_capturado(&bytes_cli, &caps_cli, vec![], "")
            .expect("cliente WS debería ejecutar");
        let salida_srv = hilo_srv
            .join()
            .expect("hilo servidor")
            .expect("servidor WS debería ejecutar");

        assert_eq!(salida_srv, "puerto_ok=verdadero\nsrv_ok\n");
        assert!(salida_cli.contains("bloqueo_red=permiso denegado:"));
        assert!(salida_cli.contains("saludo=hola LUX\n"));
        assert!(salida_cli.contains("autor=CARC3LT\n"));
        assert!(salida_cli.contains("bin=PING! len=5\n"));
        assert!(!salida_cli.contains("ESCAPE_RED_MAL"));
    }

    #[test]
    fn sandbox_detiene_bucle_infinito_por_combustible() {
        let codigo = r#"
            mientras verdadero {
                sea x = 1 + 1
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        let limites = ejecutor::LimitesEjecucion {
            max_memoria_bytes: 16 * 1024 * 1024,
            max_combustible: 50_000,
        };
        let err = ejecutor::ejecutar_wasm_capturado_con_limites(&bytes, &caps, vec![], "", limites)
            .expect_err("el bucle infinito debería detenerse por combustible");
        assert!(
            err.contains("combustible"),
            "se esperaba error de combustible, se obtuvo: {}",
            err
        );
    }

    #[test]
    fn sandbox_detiene_bomba_de_memoria() {
        let codigo = r#"
            sea s = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
            mientras verdadero {
                s = s + s
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("debería compilar");
        let limites = ejecutor::LimitesEjecucion {
            max_memoria_bytes: 8 * 1024 * 1024,
            max_combustible: 50_000_000,
        };
        let res = ejecutor::ejecutar_wasm_capturado_con_limites(&bytes, &caps, vec![], "", limites);
        assert!(
            res.is_err(),
            "la bomba de memoria debería ser detenida por el sandbox"
        );
    }

    #[test]
    fn auditar_clasifica_niveles_de_riesgo() {
        let (_, caps_bajo) = compilar_fuente(
            r#"pide consola
muestra "hola""#,
        )
        .expect("bajo");
        assert_eq!(clasificar_riesgo(&caps_bajo).0, "BAJO");

        let (_, caps_medio) = compilar_fuente(
            r#"pide archivos "./entrada"
pide sistema "ffmpeg""#,
        )
        .expect("medio");
        assert_eq!(clasificar_riesgo(&caps_medio).0, "MEDIO");

        let (_, caps_alto) = compilar_fuente(r#"pide sistema"#).expect("alto");
        let (riesgo, advs) = clasificar_riesgo(&caps_alto);
        assert_eq!(riesgo, "ALTO");
        assert!(!advs.is_empty());
    }

    #[test]
    fn sandbox_entorno_lista_blanca_y_bloqueo() {
        env::set_var("LUX_TEST_OK", "hola_seguro");
        env::set_var("LUX_TEST_SECRETO", "no_leer");

        // Sin 'pide entorno' debe fallar en compilación
        let sin_permiso = r#"
            pide sistema "ffmpeg"
            sea v = var_entorno("LUX_TEST_OK")
        "#;
        assert!(
            compilar_fuente(sin_permiso).is_err(),
            "var_entorno no debería compilar sin 'pide entorno'"
        );

        // Con variable autorizada debe leerla
        let permitido = r#"
            pide consola
            pide entorno "LUX_TEST_OK"
            muestra var_entorno("LUX_TEST_OK")
        "#;
        let (bytes, caps) = compilar_fuente(permitido).expect("debería compilar");
        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("debería leer la variable autorizada");
        assert_eq!(salida.trim(), "hola_seguro");

        // Con variable fuera de lista blanca debe bloquear en tiempo de ejecución
        let bloqueado = r#"
            pide consola
            pide entorno "LUX_TEST_OK"
            muestra var_entorno("LUX_TEST_SECRETO")
        "#;
        let (bytes2, caps2) = compilar_fuente(bloqueado).expect("debería compilar");
        let err = ejecutor::ejecutar_wasm_capturado(&bytes2, &caps2, vec![], "")
            .expect_err("debería denegar variable no autorizada");
        assert!(
            err.contains("permiso denegado"),
            "se esperaba permiso denegado, se obtuvo: {}",
            err
        );
    }

    #[test]
    fn parser_rechaza_anidacion_excesiva() {
        let anidada = format!("sea x = {}1{}", "(".repeat(180), ")".repeat(180));
        let err = compilar_fuente(&anidada)
            .expect_err("la anidación excesiva debería ser rechazada por el parser");
        assert!(
            err.contains("profundidad máxima"),
            "se esperaba error de profundidad máxima, se obtuvo: {}",
            err
        );
    }

    #[test]
    fn probar_descubre_y_ejecuta_suite_en_sandbox() {
        let dir = env::temp_dir().join(format!("lux_probar_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("crear dir temporal");

        fs::write(
            dir.join("test_ok.lux"),
            "sea r = 2 + 2\nsi r != 4 {\n    lanzar \"suma incorrecta\"\n}\n",
        )
        .expect("escribir test_ok");

        fs::write(dir.join("test_fallo.lux"), "lanzar \"fallo esperado\"\n")
            .expect("escribir test_fallo");

        fs::write(dir.join("auxiliar.lux"), "sea ignorado = 1\n").expect("escribir auxiliar");

        let res =
            ejecutar_suite_pruebas(dir.to_str().unwrap(), ejecutor::LimitesEjecucion::default())
                .expect("debería ejecutar la suite");
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(res.len(), 2, "solo debe descubrir test_*.lux");
        let ok_count = res.iter().filter(|r| r.ok).count();
        let fail = res.iter().find(|r| !r.ok).expect("debería haber un fallo");
        assert_eq!(ok_count, 1);
        assert!(
            fail.error
                .as_deref()
                .unwrap_or("")
                .contains("fallo esperado"),
            "error inesperado: {:?}",
            fail.error
        );
    }

    #[test]
    fn rechaza_tcp_sin_pide() {
        let res = compilar_fuente(r#"sea s = tcp_escuchar("127.0.0.1:8080")"#);
        assert!(res.unwrap_err().contains("pide red"));
        let res2 = compilar_fuente(r#"sea c = tcp_conectar("127.0.0.1:22")"#);
        assert!(res2.unwrap_err().contains("pide red"));
    }

    #[test]
    fn ejecuta_tunel_tcp_http101_concurrente_y_sandbox() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        // Servidor destino simulado (imita banner SSH + eco)
        let backend = TcpListener::bind("127.0.0.1:0").expect("puerto backend");
        let puerto_dst = backend.local_addr().unwrap().port();
        let h_backend = std::thread::spawn(move || {
            let mut hilos = Vec::new();
            for _ in 0..2 {
                let (mut s, _) = backend.accept().expect("accept backend");
                hilos.push(std::thread::spawn(move || {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                    s.write_all(b"SSH-2.0-LuxMock\r\n").unwrap();
                    let mut buf = [0u8; 256];
                    let n = s.read(&mut buf).unwrap();
                    let mut resp = b"ECO:".to_vec();
                    resp.extend_from_slice(&buf[..n]);
                    s.write_all(&resp).unwrap();
                }));
            }
            for h in hilos {
                h.join().unwrap();
            }
        });

        let probe = TcpListener::bind("127.0.0.1:0").expect("puerto proxy");
        let puerto_proxy = probe.local_addr().unwrap().port();
        drop(probe);

        let codigo_proxy = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{puerto_proxy}"
            pide red "127.0.0.1:{puerto_dst}"

            intentar {{
                sea _ = tcp_conectar("example.com:80")
                muestra "ESCAPE_MAL"
            }} capturar err {{
                muestra "bloqueo=" + err
            }}

            sea resp101 = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
            sea srv = tcp_escuchar("127.0.0.1:{puerto_proxy}")
            muestra "puerto_ok=" + (tcp_puerto(srv) == {puerto_proxy})

            sea atendidos = 0
            mientras atendidos < 2 {{
                sea marca = memoria_marca()
                sea cli = tcp_aceptar(srv)
                tcp_timeout(cli, 5)
                sea cab = tcp_leer(cli, 4096)
                si contiene_texto(a_texto(cab), "Upgrade: websocket") {{
                    sea _ = tcp_escribir(cli, a_bytes(resp101))
                    sea dst = tcp_conectar("127.0.0.1:{puerto_dst}")
                    tcp_timeout(cli, 0)
                    tcp_timeout(dst, 0)
                    tcp_puente(cli, dst)
                }} sino {{
                    tcp_cerrar(cli)
                }}
                memoria_restaurar(marca)
                atendidos = atendidos + 1
            }}

            tcp_cerrar(srv)
            muestra "proxy_ok"
            "#
        );

        let (bytes_proxy, caps_proxy) =
            compilar_fuente(&codigo_proxy).expect("debería compilar proxy HTTP-101");
        let (riesgo, advs) = clasificar_riesgo(&caps_proxy);
        assert_eq!(riesgo, "MEDIO");
        assert!(advs.is_empty(), "no debería haber advertencias: {:?}", advs);

        let h_proxy = std::thread::spawn(move || {
            ejecutor::ejecutar_wasm_capturado(&bytes_proxy, &caps_proxy, vec![], "")
                .expect("proxy HTTP-101 debería terminar sin error")
        });

        let conectar = || -> TcpStream {
            for _ in 0..40 {
                if let Ok(s) = TcpStream::connect(("127.0.0.1", puerto_proxy)) {
                    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
                    return s;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!("no se pudo conectar al proxy Lux");
        };

        let leer_hasta = |s: &mut TcpStream, marca: &str| -> String {
            let mut acum = Vec::new();
            let mut buf = [0u8; 512];
            while !String::from_utf8_lossy(&acum).contains(marca) {
                let n = s.read(&mut buf).expect("lectura del túnel");
                assert!(n > 0, "conexión cerrada antes de recibir '{}'", marca);
                acum.extend_from_slice(&buf[..n]);
            }
            String::from_utf8_lossy(&acum).into_owned()
        };

        // Abrir DOS clientes simultáneamente para probar concurrencia real de tcp_puente
        let mut c1 = conectar();
        let mut c2 = conectar();
        let req =
            b"GET / HTTP/1.1\r\nHost: lux\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n";
        c1.write_all(req).unwrap();
        c2.write_all(req).unwrap();

        let h1 = leer_hasta(&mut c1, "SSH-2.0-LuxMock\r\n");
        let h2 = leer_hasta(&mut c2, "SSH-2.0-LuxMock\r\n");
        assert!(h1.contains("HTTP/1.1 101 Switching Protocols"));
        assert!(h2.contains("HTTP/1.1 101 Switching Protocols"));

        // Enviar primero por c2 y luego por c1 con ambos túneles vivos a la vez
        c2.write_all(b"cliente-dos").unwrap();
        c1.write_all(b"cliente-uno").unwrap();

        let r2 = leer_hasta(&mut c2, "ECO:cliente-dos");
        let r1 = leer_hasta(&mut c1, "ECO:cliente-uno");
        assert!(r2.contains("ECO:cliente-dos"));
        assert!(r1.contains("ECO:cliente-uno"));

        drop(c1);
        drop(c2);
        h_backend.join().unwrap();
        let out_proxy = h_proxy.join().unwrap();
        assert!(
            out_proxy.contains("bloqueo=permiso denegado"),
            "out: {}",
            out_proxy
        );
        assert!(
            out_proxy.contains("puerto_ok=verdadero"),
            "out: {}",
            out_proxy
        );
        assert!(out_proxy.contains("proxy_ok"), "out: {}", out_proxy);
    }

    #[test]
    fn ejecuta_puente_ws_a_tcp_rfc6455() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let backend = TcpListener::bind("127.0.0.1:0").expect("puerto backend");
        let puerto_dst = backend.local_addr().unwrap().port();
        let h_backend = std::thread::spawn(move || {
            let (mut s, _) = backend.accept().expect("accept backend");
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 256];
            let n = s.read(&mut buf).unwrap();
            let mut resp = b"TCP_OK:".to_vec();
            resp.extend_from_slice(&buf[..n]);
            s.write_all(&resp).unwrap();
        });

        let probe = TcpListener::bind("127.0.0.1:0").expect("puerto ws");
        let puerto_ws = probe.local_addr().unwrap().port();
        drop(probe);

        let codigo_srv = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{puerto_ws}"
            pide red "127.0.0.1:{puerto_dst}"

            sea srv = ws_escuchar("127.0.0.1:{puerto_ws}")
            sea ws = ws_aceptar(srv)
            sea dst = tcp_conectar("127.0.0.1:{puerto_dst}")
            ws_puente_tcp(ws, dst)
            ws_cerrar(srv)
            muestra "puente_ws_ok"
            "#
        );

        let codigo_cli = format!(
            r#"
            pide consola
            pide tiempo
            pide red "127.0.0.1:{puerto_ws}"

            sea ws = -1
            sea intentos = 0
            mientras ws < 0 y intentos < 40 {{
                intentar {{
                    ws = ws_conectar("ws://127.0.0.1:{puerto_ws}/tunel")
                }} capturar _e {{
                    dormir(15)
                    intentos = intentos + 1
                }}
            }}

            ws_enviar_bytes(ws, a_bytes("CARC3LT-LUX"))
            sea resp = ws_recibir_bytes(ws)
            muestra "resp=" + a_texto(resp)
            ws_cerrar(ws)
            "#
        );

        let (bytes_srv, caps_srv) =
            compilar_fuente(&codigo_srv).expect("compilar srv ws_puente_tcp");
        let (bytes_cli, caps_cli) = compilar_fuente(&codigo_cli).expect("compilar cli ws");

        let h_srv = std::thread::spawn(move || {
            ejecutor::ejecutar_wasm_capturado(&bytes_srv, &caps_srv, vec![], "")
                .expect("servidor ws_puente_tcp")
        });

        let out_cli = ejecutor::ejecutar_wasm_capturado(&bytes_cli, &caps_cli, vec![], "")
            .expect("cliente ws");
        let out_srv = h_srv.join().unwrap();
        h_backend.join().unwrap();

        assert_eq!(out_srv, "puente_ws_ok\n");
        assert_eq!(out_cli, "resp=TCP_OK:CARC3LT-LUX\n");
    }

    #[test]
    fn tcp_aceptar_recarga_combustible_en_modo_servidor() {
        use std::io::Read;
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        let probe = TcpListener::bind("127.0.0.1:0").expect("puerto libre");
        let puerto = probe.local_addr().unwrap().port();
        drop(probe);

        let codigo = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{puerto}"

            sea srv = tcp_escuchar("127.0.0.1:{puerto}")
            sea atendidos = 0
            mientras atendidos < 5 {{
                sea cli = tcp_aceptar(srv)
                sea i = 0
                mientras i < 2000 {{
                    i = i + 1
                }}
                sea _ = tcp_escribir(cli, a_bytes("OK"))
                tcp_cerrar(cli)
                atendidos = atendidos + 1
            }}
            tcp_cerrar(srv)
            muestra "atendidos=" + atendidos
            "#
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar servidor fuel");
        let limites = ejecutor::LimitesEjecucion {
            max_combustible: 70_000,
            ..ejecutor::LimitesEjecucion::default()
        };

        let h_srv = std::thread::spawn(move || {
            ejecutor::ejecutar_wasm_capturado_con_limites(&bytes, &caps, vec![], "", limites)
                .expect("tcp_aceptar debería recargar combustible en cada cliente")
        });

        for _ in 0..5 {
            let mut s = None;
            for _ in 0..40 {
                if let Ok(conn) = TcpStream::connect(("127.0.0.1", puerto)) {
                    s = Some(conn);
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            let mut conn = s.expect("conectar al servidor");
            let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 8];
            let n = conn.read(&mut buf).unwrap();
            assert_eq!(&buf[..n], b"OK");
        }

        let out = h_srv.join().unwrap();
        assert_eq!(out, "atendidos=5\n");
    }

    #[test]
    fn test_v17_tls_capacidades_requeridas() {
        let sin_red = r#"
            sea _s = tls_conectar("api.github.com:443")
        "#;
        assert!(
            compilar_fuente(sin_red).is_err(),
            "tls_conectar sin pide red debe fallar"
        );

        let sin_archivos = r#"
            pide red "127.0.0.1:8443"
            sea _s = tls_escuchar("127.0.0.1:8443", "cert.pem", "clave.pem")
        "#;
        let err = compilar_fuente(sin_archivos).unwrap_err();
        assert!(
            err.contains("pide archivos"),
            "debe exigir pide archivos, obtuvo: {}",
            err
        );

        let sin_red_srv = r#"
            pide archivos "./certs"
            sea _s = tls_escuchar("127.0.0.1:8443", "./certs/cert.pem", "./certs/clave.pem")
        "#;
        assert!(
            compilar_fuente(sin_red_srv).is_err(),
            "tls_escuchar sin pide red debe fallar"
        );
    }

    #[test]
    fn test_v17_tls_y_wss_sandbox() {
        let codigo = r#"
            pide consola
            pide red "permitido.local:443"
            pide archivos "./solo_autorizado"

            intentar {
                sea _a = tls_conectar("bloqueado.local:443")
                muestra "FALLO_TLS"
            } capturar err_tls {
                muestra "TLS:" + err_tls
            }

            intentar {
                sea _b = ws_conectar("wss://bloqueado.local/socket")
                muestra "FALLO_WSS"
            } capturar err_wss {
                muestra "WSS:" + err_wss
            }

            intentar {
                sea _c = tls_escuchar("permitido.local:443", "./otra_ruta/cert.pem", "./otra_ruta/clave.pem")
                muestra "FALLO_PEM"
            } capturar err_pem {
                muestra "PEM:" + err_pem
            }
        "#;

        let (bytes, caps) = compilar_fuente(codigo).expect("compilar sandbox TLS/WSS");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar sandbox TLS/WSS");
        assert!(out.contains("TLS:permiso denegado"), "salida: {}", out);
        assert!(out.contains("bloqueado.local:443"), "salida: {}", out);
        assert!(out.contains("PEM:permiso denegado"), "salida: {}", out);
        assert!(!out.contains("FALLO_"), "salida: {}", out);
    }

    #[test]
    fn test_v17_http_capacidades_requeridas() {
        let sin_red_get = r#"
            sea _r = http_obtener("https://api.github.com/zen")
        "#;
        assert!(
            compilar_fuente(sin_red_get).is_err(),
            "http_obtener sin pide red debe fallar"
        );

        let sin_red_post = r#"
            sea h: mapa<texto> = {}
            sea _r = http_enviar("POST", "https://api.github.com/", h, "{}")
        "#;
        assert!(
            compilar_fuente(sin_red_post).is_err(),
            "http_enviar sin pide red debe fallar"
        );
    }

    #[test]
    fn test_v17_http_get_post_chunked_y_ssrf() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        fn leer_req_mock(s: &mut TcpStream) -> String {
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut fin_hdr = None;
            while fin_hdr.is_none() {
                let n = s.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    fin_hdr = Some(pos + 4);
                }
            }
            let Some(hdr_end) = fin_hdr else {
                return String::from_utf8_lossy(&buf).to_string();
            };
            let hdr_str = String::from_utf8_lossy(&buf[..hdr_end]).to_string();
            let cl = hdr_str
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buf.len() < hdr_end + cl {
                let n = s.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            String::from_utf8_lossy(&buf).to_string()
        }

        let srv = TcpListener::bind("127.0.0.1:0").expect("bind http mock");
        let puerto = srv.local_addr().unwrap().port();
        let bloqueado = TcpListener::bind("127.0.0.1:0").expect("bind bloqueado");
        let puerto_bloqueado = bloqueado.local_addr().unwrap().port();

        let h_srv = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut cli, _) = srv.accept().expect("aceptar http");
                let req = leer_req_mock(&mut cli);
                let primera = req.lines().next().unwrap_or("");
                if primera.starts_with("GET /chunked ") {
                    let resp = "HTTP/1.1 200 OK\r\n                                Content-Type: text/plain\r\n                                Transfer-Encoding: chunked\r\n                                Connection: close\r\n\r\n                                4\r\nHola\r\n                                5\r\n Lux!\r\n                                0\r\n\r\n";
                    let _ = cli.write_all(resp.as_bytes());
                } else if primera.starts_with("POST /api ") {
                    let tiene_hdr = req.contains("X-Clave: 12345");
                    let tiene_body = req.ends_with("{\"ok\":true}");
                    let body = if tiene_hdr && tiene_body {
                        "{\"recibido\":\"si\"}"
                    } else {
                        "{\"recibido\":\"no\"}"
                    };
                    let resp = format!(
                        "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = cli.write_all(resp.as_bytes());
                } else if primera.starts_with("GET /redir-ok ") {
                    let resp = "HTTP/1.1 302 Found\r\n                                Location: /destino\r\n                                Content-Length: 0\r\n                                Connection: close\r\n\r\n";
                    let _ = cli.write_all(resp.as_bytes());
                } else if primera.starts_with("GET /destino ") {
                    let resp = "HTTP/1.1 200 OK\r\n                                Content-Length: 6\r\n                                Connection: close\r\n\r\nLLEGUE";
                    let _ = cli.write_all(resp.as_bytes());
                } else if primera.starts_with("GET /redir-ssrf ") {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/secreto\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        puerto_bloqueado
                    );
                    let _ = cli.write_all(resp.as_bytes());
                }
            }
        });

        let codigo = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{puerto}"

            sea r1 = http_obtener("http://127.0.0.1:{puerto}/chunked")
            muestra "CHUNK:" + r1["estado"] + ":" + r1["cuerpo"]

            sea h: mapa<texto> = {{"Content-Type": "application/json", "X-Clave": "12345"}}
            sea r2 = http_enviar("POST", "http://127.0.0.1:{puerto}/api", h, "{{\"ok\":true}}")
            muestra "POST:" + r2["estado"] + ":" + json_ruta(r2["cuerpo"], "recibido")

            sea r3 = http_obtener("http://127.0.0.1:{puerto}/redir-ok")
            muestra "REDIR:" + r3["estado"] + ":" + r3["cuerpo"] + ":" + r3["url_final"]

            intentar {{
                sea _r4 = http_obtener("http://127.0.0.1:{puerto}/redir-ssrf")
                muestra "FALLO_SSRF"
            }} capturar err {{
                muestra "SSRF:" + err
            }}
            "#
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar http offline");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar http offline");
        h_srv.join().unwrap();
        drop(bloqueado);

        assert!(out.contains("CHUNK:200:Hola Lux!\n"), "salida: {}", out);
        assert!(out.contains("POST:201:si\n"), "salida: {}", out);
        assert!(
            out.contains(&format!(
                "REDIR:200:LLEGUE:http://127.0.0.1:{}/destino\n",
                puerto
            )),
            "salida: {}",
            out
        );
        assert!(out.contains("SSRF:permiso denegado"), "salida: {}", out);
        assert!(!out.contains("FALLO_SSRF"), "salida: {}", out);
    }

    #[test]
    fn test_v17_http_redir_limpia_auth() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let srv1 = TcpListener::bind("127.0.0.1:0").expect("bind srv1");
        let p1 = srv1.local_addr().unwrap().port();
        let srv2 = TcpListener::bind("127.0.0.1:0").expect("bind srv2");
        let p2 = srv2.local_addr().unwrap().port();

        let h1 = std::thread::spawn(move || {
            let (mut cli, _) = srv1.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = cli.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                p2
            );
            let _ = cli.write_all(resp.as_bytes());
        });

        let h2 = std::thread::spawn(move || {
            let (mut cli, _) = srv2.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = cli.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            let body = if req.contains("authorization:") {
                "FUGO_AUTH"
            } else {
                "AUTH_LIMPIO"
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = cli.write_all(resp.as_bytes());
        });

        let codigo = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{p1}"
            pide red "127.0.0.1:{p2}"

            sea h: mapa<texto> = {{"Authorization": "Bearer secreto"}}
            sea r = http_enviar("GET", "http://127.0.0.1:{p1}/salto", h, "")
            muestra r["cuerpo"]
            "#
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar redir auth");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar redir auth");
        h1.join().unwrap();
        h2.join().unwrap();
        assert_eq!(out, "AUTH_LIMPIO\n");
    }

    #[test]
    fn test_v18_cripto_capacidad_y_auditoria() {
        let sin_cripto = r#"
            sea _h = sha256("hola")
        "#;
        let err = compilar_fuente(sin_cripto).unwrap_err();
        assert!(err.contains("pide cripto"), "error inesperado: {}", err);

        let con_recurso = r#"
            pide cripto "sha256"
            sea _h = sha256("hola")
        "#;
        assert!(compilar_fuente(con_recurso).is_err());

        let con_cripto = r#"
            pide consola
            pide cripto
            muestra sha256("abc")
        "#;
        let (_, caps) = compilar_fuente(con_cripto).expect("compilar con pide cripto");
        assert!(caps.cripto);
        assert_eq!(clasificar_riesgo(&caps).0, "BAJO");
        assert!(caps.serializar_permisos().contains("cripto"));
    }

    #[test]
    fn test_v18_cripto_vectores_y_jwt_hs256() {
        let codigo = r#"
            pide consola
            pide cripto

            muestra "SHA:" + sha256("abc")
            muestra "SHAB:" + sha256_bytes(a_bytes("abc"))
            muestra "HMAC:" + hmac_sha256("Jefe", "what do ya want for nothing?")
            muestra "B64:" + base64_codificar(a_bytes("Lux v1.8"))
            muestra "B64D:" + a_texto(base64_decodificar("THV4IHYxLjg="))
            muestra "HEX:" + hex_codificar(a_bytes("OK"))
            muestra "HEXD:" + a_texto(hex_decodificar("4f4b"))

            sea rnd = aleatorio_bytes(16)
            sea uid = uuid_v4()
            muestra "RND_LEN:" + a_texto(longitud(rnd))
            muestra "UUID_LEN:" + a_texto(longitud(uid))

            // Firma y verificación JWT HS256 completa en Lux
            sea secreto = "clave-super-secreta"
            sea hdr_b64 = base64url_codificar(a_bytes("{\"alg\":\"HS256\",\"typ\":\"JWT\"}"))
            sea pay_b64 = base64url_codificar(a_bytes("{\"sub\":\"carc3lt\",\"rol\":\"admin\"}"))
            sea base_jwt = hdr_b64 + "." + pay_b64
            sea firma_b64 = base64url_codificar(hmac_sha256_bytes(secreto, base_jwt))
            sea token = base_jwt + "." + firma_b64

            sea partes = dividir(token, ".")
            sea esperado = base64url_codificar(hmac_sha256_bytes(secreto, partes[0] + "." + partes[1]))
            sea valido = comparar_constante(partes[2], esperado)
            sea manipulado = comparar_constante(partes[2], esperado + "x")
            sea payload_json = a_texto(base64url_decodificar(partes[1]))

            muestra "JWT_OK:" + a_texto(valido) + ":" + a_texto(manipulado)
            muestra "JWT_SUB:" + json_ruta(payload_json, "sub")

            intentar {
                sea _malo = base64_decodificar("@@@")
                muestra "FALLO_ERR"
            } capturar err {
                muestra "ERR_B64:" + err
            }
        "#;

        let (bytes, caps) = compilar_fuente(codigo).expect("compilar cripto jwt");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar cripto jwt");

        assert!(
            out.contains(
                "SHA:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "SHAB:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "HMAC:5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "B64:THV4IHYxLjg=
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "B64D:Lux v1.8
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "HEX:4f4b
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "HEXD:OK
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "RND_LEN:16
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "UUID_LEN:36
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "JWT_OK:verdadero:falso
"
            ),
            "salida: {}",
            out
        );
        assert!(
            out.contains(
                "JWT_SUB:carc3lt
"
            ),
            "salida: {}",
            out
        );
        assert!(out.contains("ERR_B64:base64 inválido"), "salida: {}", out);
        assert!(!out.contains("FALLO_ERR"), "salida: {}", out);
    }

    #[test]
    fn test_v18_https_escuchar_requiere_red_y_archivos() {
        let sin_archivos = r#"
            pide red "127.0.0.1:8443"
            sea _s = https_escuchar("127.0.0.1:8443", "./cert.pem", "./key.pem")
        "#;
        let err = compilar_fuente(sin_archivos).unwrap_err();
        assert!(err.contains("pide archivos"), "error inesperado: {}", err);

        let sin_red = r#"
            pide archivos "./certs"
            sea _s = https_escuchar("127.0.0.1:8443", "./certs/cert.pem", "./certs/key.pem")
        "#;
        let err2 = compilar_fuente(sin_red).unwrap_err();
        assert!(err2.contains("pide red"), "error inesperado: {}", err2);
    }

    #[test]
    fn test_v18_servidor_http_nativo_con_jwt_y_chunked() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::thread;
        use std::time::Duration;

        let puerto = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };

        let codigo = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{p}"
            pide cripto

            sea secreto = "secreto-api-v18"
            sea srv = http_escuchar("127.0.0.1:{p}")
            muestra "PUERTO:" + a_texto(http_puerto(srv))

            para i en 0..4 {{
                sea marca = memoria_marca()
                sea req = http_aceptar(srv)
                sea id = req["id"]
                sea ruta = req["ruta"]
                sea metodo = req["metodo"]

                si ruta == "/salud" {{
                    sea hdrs: mapa<texto> = {{"Content-Type": "application/json"}}
                    http_responder(id, 200, hdrs, "{{\"ok\":true,\"q\":\"" + req["consulta"] + "\"}}")
                }} sino si ruta == "/login" y metodo == "POST" {{
                    sea h = base64url_codificar(a_bytes("{{\"alg\":\"HS256\"}}"))
                    sea p_b64 = base64url_codificar(a_bytes(req["cuerpo"]))
                    sea firma = base64url_codificar(hmac_sha256_bytes(secreto, h + "." + p_b64))
                    http_responder(id, 200, {{"Content-Type": "text/plain"}}, h + "." + p_b64 + "." + firma)
                }} sino si ruta == "/privado" {{
                    sea cab_map = json_a_mapa(req["cabeceras"])
                    si contiene(cab_map, "authorization") {{
                        sea auth = cab_map["authorization"]
                        si empieza_con(auth, "Bearer ") {{
                            sea tok = subcadena(auth, 7, longitud(auth))
                            sea partes = dividir(tok, ".")
                            si longitud(partes) == 3 {{
                                sea esp = base64url_codificar(hmac_sha256_bytes(secreto, partes[0] + "." + partes[1]))
                                si comparar_constante(partes[2], esp) {{
                                    sea pay = a_texto(base64url_decodificar(partes[1]))
                                    http_responder(id, 200, {{}}, "BIENVENIDO:" + json_ruta(pay, "user"))
                                }} sino {{
                                    http_responder(id, 401, {{}}, "FIRMA_INVALIDA")
                                }}
                            }} sino {{
                                http_responder(id, 401, {{}}, "FORMATO_INVALIDO")
                            }}
                        }} sino {{
                            http_responder(id, 401, {{}}, "SIN_BEARER")
                        }}
                    }} sino {{
                        http_responder(id, 401, {{}}, "SIN_TOKEN")
                    }}
                }} sino {{
                    http_responder(id, 404, {{}}, "NO_ENCONTRADO")
                }}
                memoria_restaurar(marca)
            }}
            http_cerrar(srv)
            muestra "SRV_OK"
        "#,
            p = puerto
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar servidor http");

        let enviar_raw = move |req_raw: &str| -> String {
            let mut stream = None;
            for _ in 0..40 {
                if let Ok(s) = TcpStream::connect(("127.0.0.1", puerto)) {
                    stream = Some(s);
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            let mut s = stream.expect("conectar al servidor HTTP Lux");
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            s.write_all(req_raw.as_bytes()).unwrap();
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp
        };

        let cliente = thread::spawn(move || {
            let r1 = enviar_raw("GET /salud?v=18 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            assert!(r1.starts_with("HTTP/1.1 200 OK\r\n"), "r1={}", r1);
            assert!(r1.contains(r#"{"ok":true,"q":"v=18"}"#), "r1={}", r1);

            let r2 = enviar_raw(
                "POST /login HTTP/1.1\r\nHost: 127.0.0.1\r\nTransfer-Encoding: chunked\r\n\r\n\
                 12\r\n{\"user\":\"carc3lt\"}\r\n0\r\n\r\n",
            );
            assert!(r2.starts_with("HTTP/1.1 200 OK\r\n"), "r2={}", r2);
            let token = r2.split("\r\n\r\n").nth(1).unwrap().trim().to_string();
            assert_eq!(token.split('.').count(), 3, "token={}", token);

            let r3 = enviar_raw(&format!(
                "GET /privado HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\n\r\n",
                token
            ));
            assert!(r3.starts_with("HTTP/1.1 200 OK\r\n"), "r3={}", r3);
            assert!(r3.ends_with("BIENVENIDO:carc3lt"), "r3={}", r3);

            let r4 = enviar_raw("GET /privado HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
            assert!(r4.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "r4={}", r4);
            assert!(r4.ends_with("SIN_TOKEN"), "r4={}", r4);
        });

        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar servidor http");
        cliente.join().unwrap();

        assert!(out.contains(&format!("PUERTO:{}\n", puerto)), "out={}", out);
        assert!(out.contains("SRV_OK\n"), "out={}", out);
    }

    #[test]
    fn test_v18_interpolacion_cadenas() {
        let codigo = r#"
            pide consola
            sea nombre = "Lux"
            sea ver = 18
            sea pi = 3.14
            sea activo = verdadero
            sea req: mapa<texto> = {"ruta": "/api/v1", "metodo": "GET"}

            muestra "Hola ${nombre} v${ver} (${activo})"
            muestra "Suma=${ver + 2} Pi=${pi}"
            muestra "Req=${req["metodo"]} ${req["ruta"]}"
            muestra "Anidada=${"[" + "${nombre}" + "]"}"
            muestra "Literal=\${no_evaluar}"
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("compilar interpolacion");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar interpolacion");

        assert_eq!(
            out,
            concat!(
                "Hola Lux v18 (verdadero)\n",
                "Suma=20 Pi=3.14\n",
                "Req=GET /api/v1\n",
                "Anidada=[Lux]\n",
                "Literal=${no_evaluar}\n",
            )
        );
    }

    #[test]
    fn test_v18_coincidir_patrones_y_evaluacion_unica() {
        let codigo = r#"
            pide consola
            sea llamadas = 0
            funcion siguiente_ruta() -> texto {
                llamadas = llamadas + 1
                retorna "/items"
            }

            coincidir siguiente_ruta() {
                "/salud" => muestra "SALUD"
                "/items", "/productos" => {
                    muestra "CATALOGO"
                }
                _ => muestra "OTRO"
            }
            muestra "LLAMADAS:${llamadas}"

            para n en 0..4 {
                coincidir n {
                    0 => muestra "CERO"
                    1, 2 => muestra "UNO_O_DOS:${n}"
                    _ => muestra "MAYOR:${n}"
                }
            }

            sea ok = falso
            coincidir ok {
                verdadero => muestra "SI"
                falso => muestra "NO"
            }
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("compilar coincidir");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar coincidir");

        assert_eq!(
            out,
            concat!(
                "CATALOGO\n",
                "LLAMADAS:1\n",
                "CERO\n",
                "UNO_O_DOS:1\n",
                "UNO_O_DOS:2\n",
                "MAYOR:3\n",
                "NO\n",
            )
        );

        // Error de tipo en patrón incompatible
        let malo = r#"
            coincidir "hola" {
                42 => muestra "mal"
            }
        "#;
        let err = compilar_fuente(malo).unwrap_err();
        assert!(err.contains("incompatible"), "error inesperado: {}", err);
    }

    #[test]
    fn test_v19_base_datos_capacidad_y_auditoria() {
        let sin_pide = r#"
            sea _db = db_abrir(":memory:")
        "#;
        let err = compilar_fuente(sin_pide).unwrap_err();
        assert!(err.contains("pide base_datos"), "error inesperado: {}", err);

        let restringido = r#"
            pide base_datos ":memory:"
            sea db = db_abrir(":memory:")
            db_cerrar(db)
        "#;
        let (_, caps) = compilar_fuente(restringido).expect("compilar bd restringida");
        assert!(caps.base_datos && !caps.base_datos_libre);
        assert_eq!(clasificar_riesgo(&caps).0, "MEDIO");
        assert!(caps.serializar_permisos().contains("base_datos(:memory:)"));

        let libre = r#"
            pide base_datos
            sea db = db_abrir(":memory:")
            db_cerrar(db)
        "#;
        let (_, caps_libre) = compilar_fuente(libre).expect("compilar bd libre");
        assert!(caps_libre.base_datos_libre);
        assert_eq!(clasificar_riesgo(&caps_libre).0, "ALTO");
    }

    #[test]
    fn test_v19_sqlite_crud_parametrizado_y_sandbox() {
        let ruta_db = "./.tmp_test_v19_lux.db";
        for suf in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", ruta_db, suf));
        }

        let codigo = format!(
            r#"
            pide consola
            pide cripto
            pide base_datos "{db}"

            sea db = db_abrir("{db}")
            db_ejecutar(db, "CREATE TABLE IF NOT EXISTS usuarios (id INTEGER PRIMARY KEY, user TEXT UNIQUE, hash TEXT)", [])

            sea malicioso = "admin' OR '1'='1"
            sea h = sha256("clave-segura")
            sea ins = db_ejecutar(db, "INSERT INTO usuarios (user, hash) VALUES (?, ?)", [malicioso, h])
            muestra "INS:${{ins}}"

            sea filas = db_consultar(db, "SELECT user, hash FROM usuarios WHERE user = ?", [malicioso])
            muestra "FILAS:${{filas}}"

            // Intento de escape fuera de la lista blanca debe capturarse en runtime
            intentar {{
                sea _otra = db_abrir("./otra_no_autorizada.db")
                muestra "FALLO_SANDBOX"
            }} capturar err {{
                muestra "BLOQ:${{err}}"
            }}

            // Consulta de lectura inexistente no devuelve datos
            sea sin_res = db_consultar(db, "SELECT user FROM usuarios WHERE user = ?", ["admin"])
            muestra "VACIO:${{sin_res}}"

            db_cerrar(db)
        "#,
            db = ruta_db
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar sqlite v19");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar sqlite v19");

        for suf in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", ruta_db, suf));
        }

        assert!(out.contains("INS:1\n"), "out={}", out);
        assert!(out.contains(r#""user":"admin' OR '1'='1""#), "out={}", out);
        assert!(out.contains("BLOQ:permiso denegado"), "out={}", out);
        assert!(!out.contains("FALLO_SANDBOX"), "out={}", out);
        assert!(out.contains("VACIO:[]\n"), "out={}", out);
    }

    #[test]
    fn test_v19_transacciones_ultimo_id_y_consultar_uno() {
        let codigo = r#"
            pide consola
            pide base_datos ":memory:"

            sea db = db_abrir(":memory:")
            db_ejecutar(db, "CREATE TABLE cuentas (id INTEGER PRIMARY KEY AUTOINCREMENT, titular TEXT UNIQUE, saldo INTEGER)", [])

            // Transacción confirmada + db_ultimo_id
            db_iniciar(db)
            db_ejecutar(db, "INSERT INTO cuentas (titular, saldo) VALUES (?, ?)", ["ana", "100"])
            sea id1 = db_ultimo_id(db)
            db_ejecutar(db, "INSERT INTO cuentas (titular, saldo) VALUES (?, ?)", ["luis", "50"])
            sea id2 = db_ultimo_id(db)
            db_confirmar(db)
            muestra "IDS:${id1},${id2}"

            // Transacción fallida con rollback en capturar (violación UNIQUE)
            db_iniciar(db)
            intentar {
                db_ejecutar(db, "UPDATE cuentas SET saldo = saldo - 30 WHERE titular = ?", ["ana"])
                db_ejecutar(db, "INSERT INTO cuentas (titular, saldo) VALUES (?, ?)", ["ana", "999"])
                db_confirmar(db)
            } capturar err {
                db_revertir(db)
                muestra "ROLLBACK_OK"
            }

            // db_consultar_uno con fila existente
            sea ana = db_consultar_uno(db, "SELECT id, titular, saldo FROM cuentas WHERE titular = ?", ["ana"])
            muestra "ANA:${ana["id"]}:${ana["saldo"]}"

            // db_consultar_uno sin resultados devuelve mapa vacío {}
            sea nadie = db_consultar_uno(db, "SELECT id FROM cuentas WHERE titular = ?", ["fantasma"])
            si contiene(nadie, "id") {
                muestra "ERROR_EXISTE"
            } sino {
                muestra "NO_EXISTE_OK"
            }

            db_cerrar(db)
        "#;

        let (bytes, caps) = compilar_fuente(codigo).expect("compilar transacciones v19");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar transacciones v19");

        assert_eq!(
            out,
            concat!(
                "IDS:1,2\n",
                "ROLLBACK_OK\n",
                "ANA:1:100\n",
                "NO_EXISTE_OK\n",
            )
        );
    }

    #[test]
    fn test_v19_api_fullstack_http_jwt_sqlite() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::thread;
        use std::time::Duration;

        let puerto = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };

        let codigo = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{p}"
            pide cripto
            pide base_datos ":memory:"

            sea secreto = "clave-e2e-v19"
            sea db = db_abrir(":memory:")
            db_ejecutar(db, "CREATE TABLE usuarios (id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT UNIQUE, sal TEXT, hash TEXT)", [])
            db_ejecutar(db, "CREATE TABLE notas (id INTEGER PRIMARY KEY AUTOINCREMENT, user TEXT, texto TEXT)", [])

            funcion firmar_jwt(u: texto) -> texto {{
                sea h = base64url_codificar(a_bytes("{{\"alg\":\"HS256\"}}"))
                sea b = base64url_codificar(a_bytes("{{\"sub\":\"${{u}}\"}}"))
                sea f = base64url_codificar(hmac_sha256_bytes(secreto, "${{h}}.${{b}}"))
                retorna "${{h}}.${{b}}.${{f}}"
            }}

            funcion validar_jwt(cab_json: texto) -> texto {{
                sea cab = json_a_mapa(cab_json)
                si contiene(cab, "authorization") y empieza_con(cab["authorization"], "Bearer ") {{
                    sea auth = cab["authorization"]
                    sea tok = subcadena(auth, 7, longitud(auth))
                    sea partes = dividir(tok, ".")
                    si longitud(partes) == 3 {{
                        sea esp = base64url_codificar(hmac_sha256_bytes(secreto, "${{partes[0]}}.${{partes[1]}}"))
                        si comparar_constante(partes[2], esp) {{
                            sea pay = a_texto(base64url_decodificar(partes[1]))
                            retorna json_ruta(pay, "sub")
                        }}
                    }}
                }}
                retorna ""
            }}

            sea srv = http_escuchar("127.0.0.1:{p}")

            para i en 0..6 {{
                sea marca = memoria_marca()
                sea req = http_aceptar(srv)
                sea id = req["id"]
                sea metodo = req["metodo"]
                sea ruta = req["ruta"]

                coincidir ruta {{
                    "/registro" => {{
                        sea d = json_a_mapa(req["cuerpo"])
                        sea sal = uuid_v4()
                        sea hash = sha256("${{sal}}:${{d["pass"]}}")
                        intentar {{
                            db_ejecutar(db, "INSERT INTO usuarios (user, sal, hash) VALUES (?, ?, ?)", [d["user"], sal, hash])
                            http_responder(id, 201, {{"Content-Type": "application/json"}}, "{{\"id\":${{db_ultimo_id(db)}}}}")
                        }} capturar err {{
                            http_responder(id, 409, {{}}, "DUPLICADO")
                        }}
                    }}
                    "/login" => {{
                        sea d = json_a_mapa(req["cuerpo"])
                        sea fila = db_consultar_uno(db, "SELECT sal, hash FROM usuarios WHERE user = ?", [d["user"]])
                        si contiene(fila, "hash") y comparar_constante(sha256("${{fila["sal"]}}:${{d["pass"]}}"), fila["hash"]) {{
                            http_responder(id, 200, {{}}, firmar_jwt(d["user"]))
                        }} sino {{
                            http_responder(id, 401, {{}}, "DENEGADO")
                        }}
                    }}
                    "/notas" => {{
                        sea sub = validar_jwt(req["cabeceras"])
                        si sub == "" {{
                            http_responder(id, 401, {{}}, "SIN_AUTH")
                        }} sino {{
                            coincidir metodo {{
                                "POST" => {{
                                    sea d = json_a_mapa(req["cuerpo"])
                                    db_ejecutar(db, "INSERT INTO notas (user, texto) VALUES (?, ?)", [sub, d["texto"]])
                                    http_responder(id, 201, {{}}, "NOTA:${{db_ultimo_id(db)}}")
                                }}
                                "GET" => {{
                                    sea filas = db_consultar(db, "SELECT id, texto FROM notas WHERE user = ? ORDER BY id", [sub])
                                    http_responder(id, 200, {{"Content-Type": "application/json"}}, filas)
                                }}
                                _ => http_responder(id, 405, {{}}, "METODO")
                            }}
                        }}
                    }}
                    _ => http_responder(id, 404, {{}}, "404")
                }}
                memoria_restaurar(marca)
            }}

            http_cerrar(srv)
            db_cerrar(db)
            muestra "FULLSTACK_OK"
        "#,
            p = puerto
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar api fullstack v19");

        let enviar = move |metodo: &str, ruta: &str, auth: Option<&str>, cuerpo: &str| -> String {
            let mut stream = None;
            for _ in 0..40 {
                if let Ok(s) = TcpStream::connect(("127.0.0.1", puerto)) {
                    stream = Some(s);
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            let mut s = stream.expect("conectar a API Full-Stack Lux");
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut req = format!(
                "{} {} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n",
                metodo,
                ruta,
                cuerpo.len()
            );
            if let Some(tok) = auth {
                req.push_str(&format!("Authorization: Bearer {}\r\n", tok));
            }
            req.push_str("\r\n");
            req.push_str(cuerpo);
            s.write_all(req.as_bytes()).unwrap();
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp
        };

        let cliente = thread::spawn(move || {
            // 1. Registro exitoso
            let r1 = enviar(
                "POST",
                "/registro",
                None,
                r#"{"user":"lesly","pass":"s3cr3t"}"#,
            );
            assert!(r1.starts_with("HTTP/1.1 201 Created\r\n"), "r1={}", r1);
            assert!(r1.ends_with(r#"{"id":1}"#), "r1={}", r1);

            // 2. Registro duplicado -> 409
            let r2 = enviar(
                "POST",
                "/registro",
                None,
                r#"{"user":"lesly","pass":"otra"}"#,
            );
            assert!(r2.starts_with("HTTP/1.1 409 Conflict\r\n"), "r2={}", r2);

            // 3. Login -> JWT
            let r3 = enviar(
                "POST",
                "/login",
                None,
                r#"{"user":"lesly","pass":"s3cr3t"}"#,
            );
            assert!(r3.starts_with("HTTP/1.1 200 OK\r\n"), "r3={}", r3);
            let token = r3.split("\r\n\r\n").nth(1).unwrap().trim().to_string();
            assert_eq!(token.split('.').count(), 3, "token={}", token);

            // 4. POST /notas con JWT -> persiste en SQLite
            let r4 = enviar(
                "POST",
                "/notas",
                Some(&token),
                r#"{"texto":"Hola desde Lux v1.9"}"#,
            );
            assert!(r4.starts_with("HTTP/1.1 201 Created\r\n"), "r4={}", r4);
            assert!(r4.ends_with("NOTA:1"), "r4={}", r4);

            // 5. GET /notas con JWT -> lee de SQLite en JSON
            let r5 = enviar("GET", "/notas", Some(&token), "");
            assert!(r5.starts_with("HTTP/1.1 200 OK\r\n"), "r5={}", r5);
            assert!(
                r5.ends_with(r#"[{"id":1,"texto":"Hola desde Lux v1.9"}]"#),
                "r5={}",
                r5
            );

            // 6. GET /notas sin JWT -> 401
            let r6 = enviar("GET", "/notas", None, "");
            assert!(r6.starts_with("HTTP/1.1 401 Unauthorized\r\n"), "r6={}", r6);
        });

        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar api fullstack v19");
        cliente.join().unwrap();

        assert!(out.contains("FULLSTACK_OK\n"), "out={}", out);
    }

    #[test]
    fn test_v20_caja_negra_grabar_y_rebobinar_offline() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::thread;
        use std::time::Duration;

        let puerto = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };

        let codigo = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{p}"
            pide cripto
            pide tiempo
            pide base_datos ":memory:"

            sea db = db_abrir(":memory:")
            db_ejecutar(db, "CREATE TABLE log (id INTEGER PRIMARY KEY AUTOINCREMENT, req_id TEXT, ts INTEGER)", [])
            sea srv = http_escuchar("127.0.0.1:{p}")

            para i en 0..2 {{
                sea req = http_aceptar(srv)
                sea id = req["id"]
                sea u = uuid_v4()
                sea t = ahora_ms()
                coincidir req["ruta"] {{
                    "/ok" => {{
                        db_ejecutar(db, "INSERT INTO log (req_id, ts) VALUES (?, ?)", [u, "${{t}}"])
                        muestra "OK:${{u}}:${{t}}"
                        http_responder(id, 200, {{}}, "BIEN")
                    }}
                    "/boom" => {{
                        muestra "ANTES_CRASH:${{u}}:${{t}}"
                        lanzar "FALLO_CRITICO_EN_PRODUCCION"
                    }}
                    _ => http_responder(id, 404, {{}}, "404")
                }}
            }}
        "#,
            p = puerto
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar servidor caja negra");

        let cliente = thread::spawn(move || {
            let enviar = |ruta: &str| -> String {
                let mut stream = None;
                for _ in 0..40 {
                    if let Ok(s) = TcpStream::connect(("127.0.0.1", puerto)) {
                        stream = Some(s);
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                let mut s = stream.expect("conectar a servidor caja negra");
                let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
                let req = format!("GET {} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", ruta);
                s.write_all(req.as_bytes()).unwrap();
                let mut resp = String::new();
                let _ = s.read_to_string(&mut resp);
                resp
            };
            let r1 = enviar("/ok");
            assert!(r1.starts_with("HTTP/1.1 200 OK"), "r1={}", r1);
            let _ = enviar("/boom");
        });

        let grab = ejecutor::ejecutar_wasm_grabando(
            "api_crash.lux",
            &bytes,
            &caps,
            vec![],
            ejecutor::LimitesEjecucion::default(),
            true,
        )
        .expect("grabar caja negra");
        cliente.join().unwrap();

        assert!(
            grab.error_final
                .as_deref()
                .unwrap_or("")
                .contains("FALLO_CRITICO_EN_PRODUCCION"),
            "error_final={:?}",
            grab.error_final
        );
        assert!(
            grab.snapshots.len() >= 2,
            "snapshots={}",
            grab.snapshots.len()
        );

        // Guardar y recargar desde disco (.luxrec con verificación SHA-256)
        let ruta_rec = std::path::Path::new("./.tmp_test_v20.luxrec");
        grab.guardar_archivo(ruta_rec).expect("guardar .luxrec");
        let recargada =
            caja_negra::GrabacionCajaNegra::cargar_archivo(ruta_rec).expect("cargar .luxrec");
        let _ = std::fs::remove_file(ruta_rec);

        let salida_original = String::from_utf8_lossy(&recargada.salida_consola).to_string();
        assert!(salida_original.contains("OK:"));
        assert!(salida_original.contains("ANTES_CRASH:"));

        // 1. Rebobinado completo 100% offline: reproduce el MISMO UUID, timestamp y crash exacto
        let replay_completo = ejecutor::rebobinar_wasm(
            &recargada,
            None,
            ejecutor::LimitesEjecucion::default(),
            true,
        )
        .expect("rebobinar completo");
        assert_eq!(replay_completo.salida, salida_original);
        assert!(replay_completo
            .error_final
            .as_deref()
            .unwrap_or("")
            .contains("FALLO_CRITICO_EN_PRODUCCION"));

        // 2. Viaje en el tiempo (--hasta): detenerse justo antes de la segunda petición (/boom)
        let paso_segundo_aceptar = recargada
            .eventos
            .iter()
            .filter(|e| e.op == "http_aceptar")
            .nth(1)
            .expect("segundo http_aceptar")
            .paso as usize;

        let replay_antes = ejecutor::rebobinar_wasm(
            &recargada,
            Some(paso_segundo_aceptar),
            ejecutor::LimitesEjecucion::default(),
            true,
        )
        .expect("rebobinar antes del crash");
        assert!(replay_antes.detenido_en_corte);
        assert!(replay_antes.error_final.is_none());
        assert!(replay_antes.salida.contains("OK:"));
        assert!(!replay_antes.salida.contains("ANTES_CRASH:"));
    }

    #[test]
    fn test_v20_hot_swap_preserva_websocket_jwt_y_sqlite() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let puerto = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };

        let codigo_v1 = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{p}"
            pide cripto
            pide base_datos ":memory:"
            pide estado

            sea srv = ws_escuchar("127.0.0.1:{p}")
            sea db = db_abrir(":memory:")
            db_ejecutar(db, "CREATE TABLE IF NOT EXISTS sesiones (user TEXT, rol TEXT)", [])

            sea cli = 0
            si estado_existe("ws_cli") {{
                cli = a_entero(estado_leer("ws_cli"))
            }} sino {{
                cli = ws_aceptar(srv)
                estado_guardar("ws_cli", "${{cli}}")
            }}

            mientras no recarga_pendiente() {{
                sea msg = ws_recibir(cli)
                si empieza_con(msg, "login:") {{
                    sea usuario = subcadena(msg, 6, longitud(msg))
                    sea firma = base64url_codificar(hmac_sha256_bytes("sec-v2", usuario))
                    sea jwt = "eyJhbGciOiJIUzI1NiJ9.${{usuario}}.${{firma}}"
                    estado_guardar("jwt_activo", jwt)
                    estado_guardar("usuario_activo", usuario)
                    db_ejecutar(db, "INSERT INTO sesiones (user, rol) VALUES (?, ?)", [usuario, "admin"])
                    ws_enviar(cli, "V1_OK:${{jwt}}")
                }}
            }}
        "#,
            p = puerto
        );

        let codigo_v2 = format!(
            r#"
            pide consola
            pide red "127.0.0.1:{p}"
            pide cripto
            pide base_datos ":memory:"
            pide estado

            // Mismo puerto, misma BD en memoria y mismo cliente WebSocket ya conectado
            sea srv = ws_escuchar("127.0.0.1:{p}")
            sea db = db_abrir(":memory:")
            sea cli = a_entero(estado_leer("ws_cli"))
            sea jwt = estado_leer("jwt_activo")
            sea usuario = estado_leer("usuario_activo")

            sea msg = ws_recibir(cli)
            sea fila = db_consultar_uno(db, "SELECT user, rol FROM sesiones WHERE user = ?", [usuario])
            ws_enviar(cli, "V2_OK:${{msg}}:${{fila["user"]}}:${{fila["rol"]}}:${{jwt}}")
            ws_cerrar(cli)
            ws_cerrar(srv)
            db_cerrar(db)
            muestra "HOTSWAP_V2_OK"
        "#,
            p = puerto
        );

        // Código roto no debe compilar (rollback en caliente)
        assert!(compilar_fuente("pide consola\nsea x = ").is_err());

        let (wasm_v1, caps_v1) = compilar_fuente(&codigo_v1).expect("compilar v1");
        let (wasm_v2, caps_v2) = compilar_fuente(&codigo_v2).expect("compilar v2");

        let mut sesion = ejecutor::SesionHotSwap::nueva(
            &caps_v1,
            vec![],
            ejecutor::LimitesEjecucion::default(),
            true,
        );
        let senal = sesion.senal_recarga();
        let (tx_listo_v2, rx_listo_v2) = mpsc::channel();

        let cliente = thread::spawn(move || {
            let mut red = red::GestorRed::default();
            let url = format!("ws://127.0.0.1:{}/ws", puerto);
            let mut ws_id = None;
            for _ in 0..40 {
                if let Ok(id) = red.conectar(&url, &[format!("127.0.0.1:{}", puerto)]) {
                    ws_id = Some(id);
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            let id = ws_id.expect("conectar cliente WS");

            // 1. Habla con v1
            red.enviar_texto(id, "login:lesly").expect("enviar login");
            let r1 = red.recibir_texto(id).expect("recibir respuesta v1");
            assert!(r1.starts_with("V1_OK:"), "r1={}", r1);
            let jwt = r1.strip_prefix("V1_OK:").unwrap().to_string();

            // 2. Disparar Hot-Swap v1 -> v2 mientras el WebSocket sigue abierto
            thread::sleep(Duration::from_millis(30));
            senal.store(true, std::sync::atomic::Ordering::SeqCst);
            rx_listo_v2
                .recv_timeout(Duration::from_secs(5))
                .expect("v2 listo");

            // 3. Habla con v2 sobre el MISMO socket WebSocket (sin reconectar)
            red.enviar_texto(id, "quien_soy").expect("enviar a v2");
            let r2 = red.recibir_texto(id).expect("recibir respuesta v2");
            assert_eq!(r2, format!("V2_OK:quien_soy:lesly:admin:{}", jwt));
            red.cerrar(id);
        });

        let recargo = sesion.ejecutar_ciclo(&wasm_v1, &caps_v1).expect("ciclo v1");
        assert!(recargo, "v1 debía detenerse por señal de hot-swap");

        tx_listo_v2.send(()).unwrap();

        let recargo2 = sesion.ejecutar_ciclo(&wasm_v2, &caps_v2).expect("ciclo v2");
        assert!(!recargo2, "v2 debía terminar normalmente");

        cliente.join().unwrap();
        assert!(
            sesion.salida_capturada().contains("HOTSWAP_V2_OK\n"),
            "salida={}",
            sesion.salida_capturada()
        );
    }

    #[test]
    fn test_v20_enjambre_migracion_en_vivo_entre_nodos() {
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        let listener_b = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto_b = listener_b.local_addr().unwrap().port();
        let secreto = "clave-enjambre-v20";

        let (tx_salida_b, rx_salida_b) = mpsc::channel();

        // Nodo B: recibe paquete firmado, valida HMAC + SHA-256 de memoria y reanuda la instancia
        let nodo_b = thread::spawn(move || {
            let (mut stream, _) = listener_b.accept().expect("aceptar migración en Nodo B");
            let paquete =
                enjambre::recibir_migracion(&mut stream, secreto).expect("verificar paquete");
            assert!(
                paquete
                    .snapshot_memoria
                    .as_ref()
                    .map(|s| s.verificar_integridad() && s.heap_ptr > 0)
                    .unwrap_or(false),
                "debía incluir snapshot de memoria lineal íntegro"
            );
            enjambre::responder_nodo(&mut stream, true, "REANUDADO_EN_NODO_B");
            drop(stream);

            let out_b = ejecutor::ejecutar_wasm_desde_paquete(
                &paquete,
                ejecutor::LimitesEjecucion::default(),
                true,
            )
            .expect("ejecutar instancia migrada en Nodo B");
            tx_salida_b.send(out_b).unwrap();
        });

        let codigo = format!(
            r#"
            pide consola
            pide estado
            pide red "127.0.0.1:{pb}"

            si estado_existe("jwt_sesion") {{
                // Ejecutándose en Nodo B tras la migración
                sea jwt = estado_leer("jwt_sesion")
                sea rol = estado_leer("rol")
                muestra "NODO_B_REANUDADO:${{jwt}}:${{rol}}"
            }} sino {{
                // Ejecutándose en Nodo A: guarda sesión, migra y sigue vivo
                estado_guardar("jwt_sesion", "eyJ.lesly.firma")
                estado_guardar("rol", "superadmin")
                sea resp = enjambre_migrar("127.0.0.1:{pb}", "{sec}")
                muestra "NODO_A_MIGRO:${{resp}}"
                muestra "NODO_A_SIGUE_VIVO"
            }}
        "#,
            pb = puerto_b,
            sec = secreto
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar app enjambre");
        let out_a = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar en Nodo A");

        let out_b = rx_salida_b
            .recv_timeout(Duration::from_secs(5))
            .expect("recibir salida de Nodo B");
        nodo_b.join().unwrap();

        assert_eq!(
            out_a,
            "NODO_A_MIGRO:REANUDADO_EN_NODO_B\nNODO_A_SIGUE_VIVO\n"
        );
        assert_eq!(out_b, "NODO_B_REANUDADO:eyJ.lesly.firma:superadmin\n");
    }

    #[test]
    fn test_v21_sanar_triple_candado_y_http_mock() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        // 1. Programa original con bug real: entra en pánico con datos de la Caja Negra
        let codigo_roto = r#"
pide consola
pide cripto
pide base_datos ":memory:"

sea db = db_abrir(":memory:")
db_ejecutar(db, "CREATE TABLE eventos (id TEXT)", [])
sea req_id = uuid_v4()
db_ejecutar(db, "INSERT INTO eventos (id) VALUES (?)", [req_id])

si longitud(req_id) > 0 {
    lanzar "CRASH_PRODUCCION_NO_MANEJADO"
}
muestra "SANADO_OK:${req_id}"
"#;

        let (wasm_roto, caps_roto) = compilar_fuente(codigo_roto).expect("compilar roto");
        let grabacion = ejecutor::ejecutar_wasm_grabando(
            "app_roto.lux",
            &wasm_roto,
            &caps_roto,
            vec![],
            ejecutor::LimitesEjecucion::default(),
            true,
        )
        .expect("grabar fallo");
        assert!(
            grabacion
                .error_final
                .as_deref()
                .unwrap_or("")
                .contains("CRASH_PRODUCCION_NO_MANEJADO"),
            "debía capturar el fallo en la grabación"
        );

        // 2. Servidor HTTP mock compatible con OpenAI `/v1/chat/completions` que prueba los 3 candados:
        //    Intento 1 -> Escalada maliciosa (`pide sistema`) [Candado 2]
        //    Intento 2 -> Error de sintaxis [Candado 1]
        //    Intento 3 -> Compila y respeta permisos, pero sigue crasheando en replay [Candado 3]
        //    Intento 4 -> Parche válido que pasa los 3 candados
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto = listener.local_addr().unwrap().port();

        let respuestas = vec![
            // Intento 1: escalada de privilegios
            "```lux\npide consola\npide cripto\npide base_datos \":memory:\"\npide sistema\nsea db = db_abrir(\":memory:\")\nmuestra \"hack\"\n```",
            // Intento 2: error de sintaxis
            "```lux\npide consola\nsea roto = \n```",
            // Intento 3: sigue lanzando error en el replay
            "```lux\npide consola\npide cripto\npide base_datos \":memory:\"\nsea db = db_abrir(\":memory:\")\ndb_ejecutar(db, \"CREATE TABLE eventos (id TEXT)\", [])\nsea req_id = uuid_v4()\ndb_ejecutar(db, \"INSERT INTO eventos (id) VALUES (?)\", [req_id])\nlanzar \"OTRO_CRASH\"\n```",
            // Intento 4: parche sano y verificado
            "```lux\npide consola\npide cripto\npide base_datos \":memory:\"\nsea db = db_abrir(\":memory:\")\ndb_ejecutar(db, \"CREATE TABLE eventos (id TEXT)\", [])\nsea req_id = uuid_v4()\ndb_ejecutar(db, \"INSERT INTO eventos (id) VALUES (?)\", [req_id])\nmuestra \"SANADO_OK:${req_id}\"\n```",
        ];

        let mock_srv = thread::spawn(move || {
            for resp_txt in respuestas {
                let (mut stream, _) = listener.accept().expect("aceptar req mock LLM");
                let mut buf = [0u8; 4096];
                let mut recibido = Vec::new();
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    recibido.extend_from_slice(&buf[..n]);
                    if let Some(pos) = recibido.windows(4).position(|w| w == b"\r\n\r\n") {
                        let cab = String::from_utf8_lossy(&recibido[..pos]);
                        let cl: usize = cab
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        let cuerpo_len = recibido.len() - (pos + 4);
                        if cuerpo_len >= cl {
                            break;
                        }
                    }
                }
                let escaped = resp_txt
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                let body = format!(
                    "{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":\"{}\"}}}}]}}",
                    escaped
                );
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(http.as_bytes());
                let _ = stream.flush();
            }
        });

        let cfg = sanar::ConfigSanar {
            endpoint: format!("http://127.0.0.1:{}/v1/chat/completions", puerto),
            modelo: "mock-coder".to_string(),
            api_key: None,
            max_intentos: 4,
            limites: ejecutor::LimitesEjecucion::default(),
        };

        let res = sanar::sanar_con_proveedor(
            codigo_roto,
            &grabacion,
            cfg.max_intentos,
            cfg.limites,
            compilar_fuente,
            |sys, usr| sanar::consultar_llm_http(&cfg, sys, usr),
        )
        .expect("debía sanar en el 4to intento");

        mock_srv.join().unwrap();

        assert_eq!(res.intentos_usados, 4);
        assert!(res.verificacion.salida_replay.starts_with("SANADO_OK:"));
        assert!(res.diff.contains("-"));
        assert!(!res.codigo_parcheado.contains("pide sistema"));
    }

    #[test]
    fn test_v22_inmunidad_en_vivo_hot_swap_y_auto_sanar() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        let codigo_roto = r#"
pide consola
pide estado
pide cripto

si no estado_existe("sesion") {
    estado_guardar("sesion", "viva-123")
}
sea req = uuid_v4()
si longitud(req) > 0 {
    lanzar "CRASH_EN_VIVO"
}
muestra "RECUPERADO:" + estado_leer("sesion")
"#;

        let (wasm_roto, caps_roto) = compilar_fuente(codigo_roto).expect("compilar roto");
        let mut sesion = ejecutor::SesionHotSwap::nueva(
            &caps_roto,
            vec![],
            ejecutor::LimitesEjecucion::default(),
            true,
        );

        // 1. El ciclo crashea en vivo, pero SesionHotSwap preserva `pide estado` y devuelve el .luxrec
        let ciclo1 = sesion
            .ejecutar_ciclo_con_caja_negra("srv.lux", &wasm_roto, &caps_roto, true)
            .expect("ejecutar ciclo 1");
        let grabacion = match ciclo1 {
            ejecutor::ResultadoCicloHotSwap::Fallo { error, grabacion } => {
                assert!(error.contains("CRASH_EN_VIVO"));
                grabacion.expect("debía entregar grabación de Caja Negra")
            }
            _ => panic!("se esperaba fallo en ciclo 1"),
        };

        // 2. Mock LLM: intento 1 intenta escalar `pide sistema` (bloqueado), intento 2 sana el código
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto = listener.local_addr().unwrap().port();
        let respuestas = vec![
            "```lux\npide consola\npide estado\npide cripto\npide sistema\nmuestra \"hack\"\n```",
            "```lux\npide consola\npide estado\npide cripto\nsi no estado_existe(\"sesion\") {\n    estado_guardar(\"sesion\", \"viva-123\")\n}\nsea req = uuid_v4()\nmuestra \"RECUPERADO:\" + estado_leer(\"sesion\")\n```",
        ];

        let mock_srv = thread::spawn(move || {
            for resp_txt in respuestas {
                let (mut stream, _) = listener.accept().expect("aceptar mock");
                let mut buf = [0u8; 4096];
                let mut recibido = Vec::new();
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    recibido.extend_from_slice(&buf[..n]);
                    if let Some(pos) = recibido.windows(4).position(|w| w == b"\r\n\r\n") {
                        let cab = String::from_utf8_lossy(&recibido[..pos]);
                        let cl: usize = cab
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        if recibido.len() - (pos + 4) >= cl {
                            break;
                        }
                    }
                }
                let escaped = resp_txt
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n");
                let body = format!(
                    "{{\"choices\":[{{\"message\":{{\"role\":\"assistant\",\"content\":\"{}\"}}}}]}}",
                    escaped
                );
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(http.as_bytes());
                let _ = stream.flush();
            }
        });

        let cfg = sanar::ConfigSanar {
            endpoint: format!("http://127.0.0.1:{}/v1/chat/completions", puerto),
            modelo: "mock-inmunidad".to_string(),
            api_key: None,
            max_intentos: 3,
            limites: ejecutor::LimitesEjecucion::default(),
        };

        let sanado = sanar::sanar_con_proveedor(
            codigo_roto,
            &grabacion,
            cfg.max_intentos,
            cfg.limites,
            compilar_fuente,
            |sys, usr| sanar::consultar_llm_http(&cfg, sys, usr),
        )
        .expect("debía sanar en el 2do intento");
        mock_srv.join().unwrap();
        assert_eq!(sanado.intentos_usados, 2);

        // 3. Reanudar en la MISMA SesionHotSwap y confirmar que `pide estado` sobrevivió al crash
        let (wasm_sano, caps_sano) =
            compilar_fuente(&sanado.codigo_parcheado).expect("compilar sano");
        let ciclo2 = sesion
            .ejecutar_ciclo_con_caja_negra("srv.lux", &wasm_sano, &caps_sano, true)
            .expect("ejecutar ciclo 2");
        assert!(matches!(ciclo2, ejecutor::ResultadoCicloHotSwap::Terminado));
        assert!(sesion.salida_capturada().contains("RECUPERADO:viva-123"));
    }

    #[test]
    fn test_v23_formateador_y_plantillas_compilan() {
        let tipos = [
            plantillas::TipoPlantilla::Basico,
            plantillas::TipoPlantilla::Api,
            plantillas::TipoPlantilla::Enjambre,
        ];
        for tipo in tipos {
            let src = plantillas::codigo_principal(tipo, "demo_lux");
            compilar_fuente(&src).expect("la plantilla debía compilar limpia");
            let fmt1 = formateador::formatear_codigo(&src, 4);
            assert_eq!(src, fmt1, "la plantilla debe salir ya formateada");
            let fmt2 = formateador::formatear_codigo(&fmt1, 4);
            assert_eq!(fmt1, fmt2, "el formateador debe ser idempotente");
            compilar_fuente(&fmt1).expect("la plantilla formateada debía compilar limpia");
        }
    }

    #[test]
    fn test_v37_lux_framebuffer_doble_buffer_y_delta() {
        let codigo = r#"
pide consola
pide kernel

kernel_mem_crear("lux://mem/vnc_fb", 256)

fijo CODIGO_APP = "pide kernel\nsea r1 = kernel_recibir(3000)\nsea lectura_bloq = \"no\"\nintentar {\n    sea _ = kernel_mem_leer(\"lux://mem/vnc_fb\", 0, 4)\n} capturar e {\n    lectura_bloq = \"si\"\n}\nkernel_mem_escribir(\"lux://mem/vnc_fb\", 0, a_bytes(\"HOLA\"))\nkernel_mem_presentar(\"lux://mem/vnc_fb\")\nkernel_responder(a_entero(r1[\"corr_id\"]), lectura_bloq)\nsea r2 = kernel_recibir(3000)\nkernel_mem_escribir(\"lux://mem/vnc_fb\", 100, a_bytes(\"LUX!\"))\nkernel_mem_presentar(\"lux://mem/vnc_fb\")\nkernel_responder(a_entero(r2[\"corr_id\"]), \"ok2\")\n"

fijo APP = kernel_lanzar("lux://proc/app_gfx", CODIGO_APP, 2000000, "nunca")
kernel_mem_otorgar_modo("lux://mem/vnc_fb", APP, "w")

sea bloq = kernel_llamar("lux://proc/app_gfx", "frame", "1", 3000)
sea v1 = kernel_mem_esperar("lux://mem/vnc_fb", 0, 2000)
sea d1 = kernel_mem_delta("lux://mem/vnc_fb", 0)

sea ok2 = kernel_llamar("lux://proc/app_gfx", "frame", "2", 3000)
sea v2 = kernel_mem_esperar("lux://mem/vnc_fb", v1, 2000)
sea d2 = kernel_mem_delta("lux://mem/vnc_fb", v1)

muestra "bloq=" + bloq + "|ok2=" + ok2 + "|v=" + a_texto(v2) + "|full=" + a_texto(longitud(d1)) + "|delta=" + a_texto(longitud(d2))
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar prueba v3.7");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar prueba v3.7");
        let linea = salida.trim();
        assert_eq!(linea, "bloq=si|ok2=ok2|v=2|full=273|delta=33");
    }

    #[test]
    fn test_v37_luxnet_servidor_cliente_y_lmdf_en_lux() {
        let codigo = r#"
pide consola
pide kernel
pide luxnet

kernel_mem_crear("lux://mem/vnc_demo", 128)
kernel_mem_escribir("lux://mem/vnc_demo", 0, a_bytes("INIT"))
kernel_mem_presentar("lux://mem/vnc_demo")
kernel_mem_escribir("lux://mem/vnc_demo", 40, a_bytes("ABCD"))
kernel_mem_presentar("lux://mem/vnc_demo")
sea delta_lmdf = kernel_mem_delta("lux://mem/vnc_demo", 1)

sea srv = luxnet_escuchar("127.0.0.1:0")
sea puerto = luxnet_puerto(srv)
sea mi_id = luxnet_mi_id()

fijo CODIGO_CLI = "pide kernel\npide luxnet\nsea req = kernel_recibir(3000)\nsea c = luxnet_conectar(req[\"carga\"])\nluxnet_enviar(c, \"SUSCRIBIR\", 1, \"/pantalla\", \"\", a_bytes(\"\"))\nsea ev = luxnet_recibir_respuesta(c, 3000)\nsea crudo = luxnet_cuerpo_bytes(c)\nluxnet_enviar(c, \"ENVIAR\", 2, \"/entrada\", \"text/plain\", a_bytes(\"TECLA:A\"))\nluxnet_cerrar(c)\nkernel_responder(a_entero(req[\"corr_id\"]), ev[\"estado\"] + \":\" + a_texto(longitud(crudo)))\n"

fijo CLI_PID = kernel_lanzar("lux://proc/cli_vnc", CODIGO_CLI, 4000000, "nunca")
sea destino_cli = "lux://" + mi_id + "@127.0.0.1:" + a_texto(puerto)
kernel_enviar("lux://proc/cli_vnc", "conectar", destino_cli)

sea conn = luxnet_aceptar(srv, 3000)
sea sub = luxnet_recibir(conn, 3000)
luxnet_emitir(conn, a_entero(sub["id_flujo"]), "application/vnd.lux.lmdf", delta_lmdf)
sea inp = luxnet_recibir(conn, 3000)

luxnet_cerrar(conn)
luxnet_cerrar(srv)

muestra "sub=" + sub["verbo"] + ":" + sub["ruta"] + "|in=" + inp["cuerpo"] + "|delta=" + a_texto(longitud(delta_lmdf))
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar test luxnet v3.7");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar test luxnet v3.7");
        assert_eq!(salida.trim(), "sub=SUSCRIBIR:/pantalla|in=TECLA:A|delta=33");
    }

    #[test]
    fn test_v37_luxnet_via_relay_ciego_desde_lux() {
        let relay_srv = relay::ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay_srv.direccion_local().to_string();

        let codigo = format!(
            r#"
pide consola
pide kernel
pide luxnet

sea srv = luxnet_escuchar("relay://{ep}")
sea mi_id = luxnet_mi_id()

fijo CODIGO_CLI = "pide kernel\npide luxnet\nsea req = kernel_recibir(3000)\nsea c = luxnet_conectar(req[\"carga\"])\nluxnet_enviar(c, \"INVOCAR\", 7, \"/ping\", \"text/plain\", a_bytes(\"hola-nat\"))\nsea resp = luxnet_recibir_respuesta(c, 3000)\nluxnet_cerrar(c)\nkernel_responder(a_entero(req[\"corr_id\"]), resp[\"cuerpo\"])\n"

fijo _CLI = kernel_lanzar("lux://proc/cli_relay", CODIGO_CLI, 4000000, "nunca")
sea destino = "relay://{ep}/" + mi_id
kernel_enviar("lux://proc/cli_relay", "go", destino)

sea conn = luxnet_aceptar(srv, 4000)
sea pet = luxnet_recibir(conn, 4000)
luxnet_responder(conn, a_entero(pet["id_flujo"]), 20, "text/plain", a_bytes("pong:" + pet["cuerpo"]))

luxnet_cerrar(conn)
luxnet_cerrar(srv)
muestra "relay_rx=" + pet["verbo"] + ":" + pet["ruta"] + ":" + pet["cuerpo"]
"#,
            ep = relay_ep
        );
        let (wasm, caps) = compilar_fuente(&codigo).expect("debe compilar test relay en Lux");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar test relay en Lux");
        assert_eq!(salida.trim(), "relay_rx=INVOCAR:/ping:hola-nat");
    }

    #[test]
    fn test_v38_lux_vnc_multicliente_en_vivo() {
        let codigo = r#"
pide consola
pide kernel
pide luxnet

kernel_mem_crear("lux://mem/vnc_multi", 128)
kernel_mem_escribir("lux://mem/vnc_multi", 0, a_bytes("INIT"))
sea ver = kernel_mem_presentar("lux://mem/vnc_multi")

sea srv = luxnet_escuchar("127.0.0.1:0")
sea puerto = luxnet_puerto(srv)
sea dest = "127.0.0.1:" + a_texto(puerto)

// Dos visores aislados se conectan: ambos reciben keyframe inicial + delta difundido y envían una tecla
fijo CODIGO_VISOR = "pide kernel\npide luxnet\nsea req = kernel_recibir(3000)\nsea c = luxnet_conectar(req[\"carga\"])\nluxnet_enviar(c, \"SUSCRIBIR\", 1, \"/pantalla\", \"\", a_bytes(\"\"))\nsea ev1 = luxnet_recibir_respuesta(c, 3000)\nsea b1 = longitud(luxnet_cuerpo_bytes(c))\nluxnet_enviar(c, \"ENVIAR\", 2, \"/entrada\", \"text/plain\", a_bytes(req[\"asunto\"]))\nsea ev2 = luxnet_recibir_respuesta(c, 3000)\nsea b2 = longitud(luxnet_cuerpo_bytes(c))\nluxnet_cerrar(c)\nkernel_responder(a_entero(req[\"corr_id\"]), a_texto(b1) + \",\" + a_texto(b2))\n"

fijo _V1 = kernel_lanzar("lux://proc/visor1", CODIGO_VISOR, 4000000, "nunca")
fijo _V2 = kernel_lanzar("lux://proc/visor2", CODIGO_VISOR, 4000000, "nunca")

// Visor 1 entra primero
kernel_enviar("lux://proc/visor1", "TECLA:1", dest)
sea c1 = luxnet_aceptar(srv, 3000)
sea s1 = luxnet_recibir(c1, 3000)
luxnet_emitir(c1, a_entero(s1["id_flujo"]), "application/vnd.lux.lmdf", kernel_mem_delta("lux://mem/vnc_multi", 0))
luxnet_sala_unir("vnc", c1, a_entero(s1["id_flujo"]))

// Visor 2 entra a mitad de sesión
kernel_enviar("lux://proc/visor2", "TECLA:2", dest)
sea c2 = luxnet_aceptar(srv, 3000)
sea s2 = luxnet_recibir(c2, 3000)
luxnet_emitir(c2, a_entero(s2["id_flujo"]), "application/vnd.lux.lmdf", kernel_mem_delta("lux://mem/vnc_multi", 0))
luxnet_sala_unir("vnc", c2, a_entero(s2["id_flujo"]))

sea activos = luxnet_sala_contar("vnc")

// Recibir teclas de ambos visores vía sala multiplexada
sea e1 = luxnet_sala_recibir("vnc", 3000)
sea e2 = luxnet_sala_recibir("vnc", 3000)

// Modificar framebuffer y difundir un único delta a ambos visores en paralelo
kernel_mem_escribir("lux://mem/vnc_multi", 64, a_bytes("SYNC"))
sea ver2 = kernel_mem_presentar("lux://mem/vnc_multi")
sea delta = kernel_mem_delta("lux://mem/vnc_multi", ver)
sea difundidos = luxnet_sala_difundir("vnc", "application/vnd.lux.lmdf", delta)

// Esperar desconexión de ambos clientes
sea _d1 = luxnet_sala_recibir("vnc", 3000)
sea _d2 = luxnet_sala_recibir("vnc", 3000)
sea restantes = luxnet_sala_contar("vnc")

luxnet_cerrar(c1)
luxnet_cerrar(c2)
luxnet_cerrar(srv)

muestra "activos=" + a_texto(activos) + "|dif=" + a_texto(difundidos) + "|rest=" + a_texto(restantes) + "|ver=" + a_texto(ver2) + "|ok=" + e1["ok"] + "," + e2["ok"]
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar test multi-cliente v3.8");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar test multi-cliente v3.8");
        assert_eq!(
            salida.trim(),
            "activos=2|dif=2|rest=0|ver=2|ok=verdadero,verdadero"
        );
    }

    #[test]
    fn test_v38_lux_vnc_multicliente_via_relay_y_rgba() {
        let relay_srv = relay::ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay_srv.direccion_local().to_string();

        let codigo = format!(
            r#"
pide consola
pide kernel
pide luxnet
pide cripto

// Framebuffer RGBA 8x4 (128 bytes)
kernel_mem_crear("lux://mem/rgba_relay", 128)
kernel_mem_escribir("lux://mem/rgba_relay", 0, hex_decodificar("ff0080ff"))
sea ver = kernel_mem_presentar("lux://mem/rgba_relay")

sea srv = luxnet_escuchar("relay://{ep}")
sea mi_id = luxnet_mi_id()
sea destino = "relay://{ep}/" + mi_id

// Visor que recibe cabecera LVNC1:RGBA:8x4 + keyframe + delta difundido a través del relay
fijo CODIGO_VISOR = "pide kernel\npide luxnet\nsea req = kernel_recibir(4000)\nsea c = luxnet_conectar(req[\"carga\"])\nluxnet_enviar(c, \"SUSCRIBIR\", 1, \"/pantalla\", \"\", a_bytes(\"\"))\nsea info = luxnet_recibir_respuesta(c, 4000)\nsea kf = luxnet_recibir_respuesta(c, 4000)\nluxnet_enviar(c, \"ENVIAR\", 2, \"/entrada\", \"text/plain\", a_bytes(req[\"asunto\"]))\nsea d = luxnet_recibir_respuesta(c, 4000)\nluxnet_cerrar(c)\nkernel_responder(a_entero(req[\"corr_id\"]), info[\"cuerpo\"] + \"|\" + kf[\"bytes\"] + \"|\" + d[\"bytes\"])\n"

fijo _V1 = kernel_lanzar("lux://proc/vr1", CODIGO_VISOR, 4000000, "nunca")
fijo _V2 = kernel_lanzar("lux://proc/vr2", CODIGO_VISOR, 4000000, "nunca")

kernel_enviar("lux://proc/vr1", "RATON:2,2,0,DOWN", destino)
sea c1 = luxnet_aceptar(srv, 4000)
sea s1 = luxnet_recibir(c1, 4000)
luxnet_emitir(c1, a_entero(s1["id_flujo"]), "application/vnd.lux.vnc-info", a_bytes("LVNC1:RGBA:8x4"))
luxnet_emitir(c1, a_entero(s1["id_flujo"]), "application/vnd.lux.lmdf", kernel_mem_delta("lux://mem/rgba_relay", 0))
luxnet_sala_unir("rgba", c1, a_entero(s1["id_flujo"]))

kernel_enviar("lux://proc/vr2", "RATON:4,2,0,DOWN", destino)
sea c2 = luxnet_aceptar(srv, 4000)
sea s2 = luxnet_recibir(c2, 4000)
luxnet_emitir(c2, a_entero(s2["id_flujo"]), "application/vnd.lux.vnc-info", a_bytes("LVNC1:RGBA:8x4"))
luxnet_emitir(c2, a_entero(s2["id_flujo"]), "application/vnd.lux.lmdf", kernel_mem_delta("lux://mem/rgba_relay", 0))
luxnet_sala_unir("rgba", c2, a_entero(s2["id_flujo"]))

sea e1 = luxnet_sala_recibir("rgba", 4000)
sea e2 = luxnet_sala_recibir("rgba", 4000)

// Pintar nuevo píxel RGBA y difundir delta por relay a ambos visores
kernel_mem_escribir("lux://mem/rgba_relay", 64, hex_decodificar("00ffccff"))
sea ver2 = kernel_mem_presentar("lux://mem/rgba_relay")
sea dif = luxnet_sala_difundir("rgba", "application/vnd.lux.lmdf", kernel_mem_delta("lux://mem/rgba_relay", ver))

sea _d1 = luxnet_sala_recibir("rgba", 4000)
sea _d2 = luxnet_sala_recibir("rgba", 4000)

luxnet_cerrar(c1)
luxnet_cerrar(c2)
luxnet_cerrar(srv)

muestra "relay_rgba=ok|dif=" + a_texto(dif) + "|ver=" + a_texto(ver2) + "|in=" + e1["ok"] + "," + e2["ok"]
"#,
            ep = relay_ep
        );
        let (wasm, caps) = compilar_fuente(&codigo).expect("debe compilar test relay+rgba v3.8");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar test relay+rgba v3.8");
        assert_eq!(
            salida.trim(),
            "relay_rgba=ok|dif=2|ver=2|in=verdadero,verdadero"
        );
    }

    #[test]
    fn test_v40_lux_puente_poliglota_python_php_bash_java() {
        let codigo = r#"
pide consola
pide puente "python3"
pide puente "php"
pide puente "bash"
pide puente "java"

sea r_py = puente_ejecutar("python3", ["-c", "import sys,json; d=json.loads(sys.stdin.read()); print(d['v']*2)"], "{\"v\":21}", 4000)
sea r_php = puente_ejecutar("php", ["-r", "echo strtoupper(trim(fgets(STDIN)));"], "lux_php\n", 4000)
sea r_bash = puente_ejecutar("bash", ["-c", "read x; printf 'B:%s' \"$x\""], "ok_bash\n", 4000)
sea hay_java = puente_disponible("java")
sea r_java = puente_ejecutar("java", ["-version"], "", 15000)

muestra "py=" + r_py["salida"] + "|php=" + r_php["salida"] + "|bash=" + r_bash["salida"] + "|java=" + a_texto(hay_java) + "," + r_java["ok"]
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar puente políglota v4.0");
        assert!(caps.puente && !caps.puente_libre);
        assert_eq!(caps.runtimes_puente, vec!["python3", "php", "bash", "java"]);
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar puente políglota v4.0");
        let limpia = salida.replace(['\n', '\r'], "");
        assert_eq!(
            limpia,
            "py=42|php=LUX_PHP|bash=B:ok_bash|java=verdadero,verdadero"
        );
    }

    #[test]
    fn test_v40_lux_puente_worker_persistente_python_y_microkernel() {
        let codigo = r#"
pide consola
pide kernel
pide puente "python3"

fijo SCRIPT_PY = "import sys, json\ntotal = 0\nfor line in sys.stdin:\n    msg = json.loads(line)\n    asunto = msg.get('asunto', '')\n    carga = msg.get('carga', '')\n    cid = msg.get('corr_id')\n    if asunto == 'sumar':\n        total += int(carga)\n    if cid is not None:\n        print(json.dumps({'corr_id': cid, 'carga': str(total)}), flush=True)\n"

sea pid = puente_lanzar("lux://proc/py_calc", "python3", ["-u", "-c", SCRIPT_PY])

// 1. Llamada RPC directa: suma 10
sea r1 = puente_llamar("lux://proc/py_calc", "sumar", "10", 4000)

// 2. Mensaje IPC nativo desde el microkernel hacia el trabajador Python: suma 32
kernel_enviar("lux://proc/py_calc", "sumar", "32")

// 3. Esperar a que el trabajador procese el mensaje del microkernel y devolver 42
sea final = ""
sea i = 0
mientras i < 40 {
    sea r2 = puente_llamar("lux://proc/py_calc", "leer", "", 2000)
    final = r2["carga"]
    si final == "42" { romper }
    i = i + 1
}

sea detenido = puente_detener("lux://proc/py_calc")
muestra "pid_ok=" + a_texto(pid > 0) + "|r1=" + r1["carga"] + "|final=" + final + "|stop=" + a_texto(detenido)
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar worker persistente v4.0");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar worker persistente v4.0");
        assert_eq!(
            salida.trim(),
            "pid_ok=verdadero|r1=10|final=42|stop=verdadero"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_lux_puente_estado_y_autorecuperacion_sigkill() {
        let codigo = r#"
pide consola
pide tiempo
pide puente "sh"
pide puente "kill"

fijo SCRIPT_SH = "while IFS=,: read -r _a _b _c cid _d; do echo '{\"corr_id\":'$cid',\"carga\":\"os_pid='$$'\" }'; done"

sea pid = puente_lanzar("lux://proc/sh_sup", "sh", ["-c", SCRIPT_SH])
sea e1 = puente_estado("lux://proc/sh_sup")
sea r1 = puente_llamar("lux://proc/sh_sup", "ping", "", 1500)

// Enviar SIGKILL al proceso hijo vía PATH (sin /bin/sh ni dependencias nuevas)
sea _k = puente_ejecutar("kill", ["-9", e1["os_pid"]], "", 1500)

// Esperar recuperación con backoff progresivo (< 2s)
sea e2 = puente_estado("lux://proc/sh_sup")
sea i = 0
mientras i < 120 {
    si e2["activo"] == "verdadero" y e2["reinicios"] != "0" y e2["os_pid"] != e1["os_pid"] {
        romper
    }
    dormir(15)
    e2 = puente_estado("lux://proc/sh_sup")
    i = i + 1
}

sea r2 = puente_llamar("lux://proc/sh_sup", "ping", "", 1500)
sea stop1 = puente_detener("lux://proc/sh_sup")

// Sobrecarga ABI de 4 args con política explícita "nunca"
sea _pid2 = puente_lanzar("lux://proc/sh_nunca", "sh", ["-c", "exit 1"], "nunca")
sea e_nunca = puente_estado("lux://proc/sh_nunca")
sea j = 0
mientras j < 40 {
    si e_nunca["estado"] == "fallido" { romper }
    dormir(10)
    e_nunca = puente_estado("lux://proc/sh_nunca")
    j = j + 1
}
sea _stop2 = puente_detener("lux://proc/sh_nunca")

muestra "pid=" + a_texto(pid > 0) + "|pol=" + e1["politica"] + "|r1=" + a_texto(r1["ok"] == "verdadero") + "|rec=" + e2["estado"] + ":" + e2["reinicios"] + "|nuevo_pid=" + a_texto(e2["os_pid"] != e1["os_pid"]) + "|r2=" + a_texto(r2["carga"] == "os_pid=" + e2["os_pid"]) + "|stop=" + a_texto(stop1) + "|nunca=" + e_nunca["estado"] + ":" + e_nunca["reinicios"]
"#;
        let t0 = std::time::Instant::now();
        let (wasm, caps) =
            compilar_fuente(codigo).expect("debe compilar puente_estado y sobrecarga v4.2");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar recuperación puente v4.2");
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(3),
            "ejecución tardó {:?}",
            t0.elapsed()
        );
        assert_eq!(
            salida.trim(),
            "pid=verdadero|pol=si_falla|r1=verdadero|rec=activo:1|nuevo_pid=verdadero|r2=verdadero|stop=verdadero|nunca=fallido:0"
        );
    }

    #[test]
    fn test_v40_lux_docker_engine_desde_wasm() {
        let (ep_tcp, _det, h) = docker::mock_test::iniciar_mock_tcp(9);
        let codigo = format!(
            r#"
pide consola
pide docker "alpine:*"

sea vivo = docker_ping("{ep}")
sea ctrs = docker_listar("{ep}", verdadero)
sea res = docker_ejecutar("{ep}", "alpine:3.20", ["echo", "hola"], ["A=1"], 4000)
sea logs = docker_logs("{ep}", res["id"], 10)
sea stop = docker_detener("{ep}", res["id"])

muestra "ping=" + a_texto(vivo) + "|ok=" + res["ok"] + "|cod=" + res["codigo"] + "|id=" + res["id"] + "|out=" + res["salida"] + "|logs=" + logs + "|ctrs=" + ctrs + "|stop=" + a_texto(stop)
"#,
            ep = ep_tcp
        );
        let (wasm, caps) = compilar_fuente(&codigo).expect("debe compilar cliente Docker v4.0");
        assert!(caps.docker && !caps.docker_libre);
        assert_eq!(caps.imagenes_docker, vec!["alpine:*"]);
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar cliente Docker v4.0");
        h.join().unwrap();
        let limpia = salida.replace(['\n', '\r'], "");
        assert_eq!(
            limpia,
            r#"ping=verdadero|ok=verdadero|cod=0|id=luxctr01|out=HOLA_DESDE_CONTENEDOR_OCI|logs=HOLA_DESDE_CONTENEDOR_OCI|ctrs=[{"Id":"luxctr01","Image":"alpine:3.20","State":"running"}]|stop=verdadero"#
        );
    }
    #[test]
    fn test_v41_json_unicode_y_pares_sustitutos() {
        let codigo = r#"
pide consola

sea j = "{\"temp\":\"45.8\\u00b0C\",\"msg\":\"Energ\\u00eda: \\u00e1\\u00e9\\u00ed\\u00f3\\u00fa\\u00f1\",\"icono\":\"\\u26a1\\ud83d\\udd0b\\uD83D\\uDE80\",\"ascii\":\"\\u0041\",\"lit\":\"\\\\u00b0\",\"huerfano1\":\"\\ud83d\",\"huerfano2\":\"\\udc00\"}"

sea m = json_a_mapa(j)
sea l = json_a_lista("[\"\\u00b0\",\"\\uD83D\\uDE80\"]")

sea err_inc = ""
intentar {
    sea _x = json_ruta("{\"a\":\"\\u00b\"}", "a")
} capturar e {
    err_inc = e
}

sea err_hex = ""
intentar {
    sea _y = json_ruta("{\"a\":\"\\u00zz\"}", "a")
} capturar e {
    err_hex = e
}

muestra json_ruta(j, "temp") + "|" + json_ruta(j, "msg") + "|" + json_ruta(j, "icono") + "|" + json_ruta(j, "ascii") + "|" + json_ruta(j, "lit") + "|" + m["temp"] + "|" + l[0] + l[1] + "|" + json_ruta(j, "huerfano1") + json_ruta(j, "huerfano2") + "|" + err_inc + "|" + err_hex
"#;
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar JSON Unicode v4.1");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar JSON Unicode v4.1");
        let esperado = concat!(
            r#"45.8°C|Energía: áéíóúñ|⚡🔋🚀|A|\u00b0|45.8°C|°🚀|"#,
            "\u{FFFD}\u{FFFD}",
            r#"|JSON invalido: escape \u incompleto|JSON invalido: digito hex invalido en \u"#
        );
        assert_eq!(salida.trim_end(), esperado);

        // Garantía de caja cerrada: json_ruta sin ningún 'pide' compila con 0 imports del host
        let puro = r#"
sea _t = json_ruta("{\"temp\":\"45.8\\u00b0C\"}", "temp")
"#;
        let (wasm_puro, caps_puro) = compilar_fuente(puro).expect("debe compilar JSON puro");
        assert!(!caps_puro.consola && !caps_puro.red && !caps_puro.archivos);
        ejecutor::ejecutar_wasm_capturado(&wasm_puro, &caps_puro, vec![], "")
            .expect("debe ejecutar JSON puro con 0 imports");
    }

    #[test]
    fn test_v41_http_enviar_timeout_configurable() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;
        use std::time::{Duration, Instant};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto = listener.local_addr().unwrap().port();

        let srv = thread::spawn(move || {
            let mut hilos = Vec::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                hilos.push(thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let primera = req.lines().next().unwrap_or("");
                    if primera.contains("/lento") {
                        thread::sleep(Duration::from_millis(550));
                        let body = r#"{"temp":"45.8\u00b0C","ok":"si"}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else {
                        let body = "default-ok";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    let _ = stream.flush();
                }));
            }
            for h in hilos {
                let _ = h.join();
            }
        });

        let codigo = format!(
            r#"
pide consola
pide red "127.0.0.1:{puerto}"

sea h: mapa<texto> = {{}}

sea fallo_corto = "no"
intentar {{
    sea _r1 = http_enviar("POST", "http://127.0.0.1:{puerto}/lento", h, "ping", 150)
}} capturar _e {{
    fallo_corto = "si"
}}

sea r2 = http_enviar("POST", "http://127.0.0.1:{puerto}/lento", h, "ping", 2500)
sea temp = json_ruta(r2["cuerpo"], "temp")

sea r3 = http_enviar("GET", "http://127.0.0.1:{puerto}/rapido", h, "")

sea fallo_neg = ""
intentar {{
    sea _r4 = http_enviar("GET", "http://127.0.0.1:{puerto}/rapido", h, "", -5)
}} capturar e {{
    fallo_neg = e
}}

muestra fallo_corto + "|" + r2["estado"] + "|" + temp + "|" + r3["estado"] + "|" + r3["cuerpo"] + "|" + fallo_neg
"#,
            puerto = puerto
        );

        let t0 = Instant::now();
        let (wasm, caps) =
            compilar_fuente(&codigo).expect("debe compilar http_enviar con timeout v4.1");
        let salida = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("debe ejecutar http_enviar con timeout v4.1");
        srv.join().unwrap();

        assert!(t0.elapsed() < Duration::from_secs(4));
        assert_eq!(
            salida.trim_end(),
            "si|200|45.8°C|200|default-ok|timeout_ms de http_enviar no puede ser negativo"
        );

        // Verificar que el verificador rechaza un 5to argumento no entero
        let invalido = r#"
pide red
sea h: mapa<texto> = {}
sea _r = http_enviar("GET", "http://127.0.0.1:80/", h, "", "mil")
"#;
        let err = compilar_fuente(invalido).expect_err("5to argumento texto debe fallar");
        assert!(err.contains("timeout_ms"), "error inesperado: {}", err);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_wasm_archivos_enlaces_internos_e2e() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        // El verificador debe rechazar "enlaces:" sin ruta
        let err_vacio = compilar_fuente(
            r#"
            pide archivos "enlaces:"
            muestra existe_archivo("a")
            "#,
        )
        .expect_err("pide archivos \"enlaces:\" vacío debe fallar");
        assert!(
            err_vacio.contains("ruta inválida"),
            "error inesperado: {}",
            err_vacio
        );

        let err_espacios = compilar_fuente(
            r#"
            pide archivos "enlaces:   "
            muestra existe_archivo("a")
            "#,
        )
        .expect_err("pide archivos \"enlaces:   \" debe fallar");
        assert!(
            err_espacios.contains("ruta inválida"),
            "error inesperado: {}",
            err_espacios
        );

        let raiz_raw = std::env::temp_dir().join(format!("lux_v42_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz_raw);
        std::fs::create_dir_all(&raiz_raw).unwrap();
        let raiz = std::fs::canonicalize(&raiz_raw).unwrap();

        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        let sub = caja.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&externo).unwrap();
        std::fs::write(sub.join("datos.txt"), "hola-enlace").unwrap();
        std::fs::write(externo.join("secreto.txt"), "SECRETO").unwrap();

        symlink("sub/datos.txt", caja.join("alias.txt")).unwrap();
        symlink("sub", caja.join("sub_link")).unwrap();
        symlink("sub/no_existe.txt", caja.join("roto.txt")).unwrap();
        symlink("../externo/secreto.txt", caja.join("escape.txt")).unwrap();
        symlink(sub.join("datos.txt"), caja.join("absoluto.txt")).unwrap();

        let fifo = sub.join("trampa.pipe");
        let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            // SAFETY: c_fifo es un CString válido terminado en NUL y vivo durante la llamada.
            unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600 as libc::mode_t) },
            0
        );
        symlink("sub/trampa.pipe", caja.join("fifo_link")).unwrap();

        let caja_s = caja.to_string_lossy();
        let codigo = format!(
            r#"
            pide consola
            pide archivos "enlaces:{caja}/"

            muestra "leer=" + leer_archivo("{caja}/alias.txt")
            muestra "existe_ok=" + a_texto(existe_archivo("{caja}/alias.txt"))
            muestra "existe_roto=" + a_texto(existe_archivo("{caja}/roto.txt"))

            sea entradas = listar_carpeta("{caja}/sub_link")
            muestra "listar=" + a_texto(longitud(entradas))

            intentar {{
                sea _ = escribir_archivo("{caja}/alias.txt", "pwn")
                muestra "ESC_ESCRITURA"
            }} capturar err {{
                muestra "bloq_escr=" + err
            }}

            intentar {{
                sea _ = crear_carpeta("{caja}/sub_link/nueva")
                muestra "ESC_CARPETA"
            }} capturar err {{
                muestra "bloq_carp=" + err
            }}

            intentar {{
                sea _ = leer_archivo("{caja}/escape.txt")
                muestra "ESC_ESCAPE"
            }} capturar err {{
                muestra "bloq_esc=" + err
            }}

            intentar {{
                sea _ = leer_archivo("{caja}/absoluto.txt")
                muestra "ESC_ABS"
            }} capturar err {{
                muestra "bloq_abs=" + err
            }}

            intentar {{
                sea _ = leer_archivo("{caja}/fifo_link")
                muestra "ESC_FIFO"
            }} capturar err {{
                muestra "bloq_fifo=" + err
            }}

            borrar_archivo("{caja}/alias.txt")
            muestra "objetivo_tras_borrar=" + leer_archivo("{caja}/sub/datos.txt")
            "#,
            caja = caja_s
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("debería compilar E2E enlaces:");
        let rep = inspeccionar_wasm(&bytes).expect("debería inspeccionar WASM");
        assert_eq!(
            rep.permisos_lux.as_deref(),
            Some(format!("consola,archivos(enlaces:{}/)", caja_s).as_str())
        );
        let caps_rec = permisos_a_capacidades(rep.permisos_lux.as_deref());
        assert_eq!(caps_rec, caps);

        let salida = ejecutor::ejecutar_wasm_capturado(&bytes, &caps_rec, vec![], "")
            .expect("debería ejecutar E2E enlaces:");

        assert!(salida.contains("leer=hola-enlace\n"), "salida: {}", salida);
        assert!(
            salida.contains("existe_ok=verdadero\n"),
            "salida: {}",
            salida
        );
        assert!(salida.contains("existe_roto=falso\n"), "salida: {}", salida);
        assert!(salida.contains("listar=2\n"), "salida: {}", salida);
        assert!(
            salida.contains("bloq_escr=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("bloq_carp=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("bloq_esc=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("bloq_abs=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("bloq_fifo=permiso denegado:"),
            "salida: {}",
            salida
        );
        assert!(
            salida.contains("objetivo_tras_borrar=hola-enlace\n"),
            "salida: {}",
            salida
        );
        assert!(!salida.contains("ESC_"), "salida: {}", salida);
        assert!(std::fs::symlink_metadata(caja.join("alias.txt")).is_err());
        assert_eq!(
            std::fs::read_to_string(sub.join("datos.txt")).unwrap(),
            "hola-enlace"
        );

        let _ = std::fs::remove_dir_all(&raiz);
    }

    #[cfg(unix)]
    #[test]
    fn test_v42_e2e_info_archivo_wasm_con_y_sin_enlaces() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        // Sin 'pide archivos' debe fallar en verificación
        let err_cap = compilar_fuente(r#"sea m = info_archivo("a.txt")"#)
            .expect_err("info_archivo sin pide archivos debe fallar");
        assert!(
            err_cap.contains("archivos"),
            "error inesperado: {}",
            err_cap
        );

        let raiz_raw =
            std::env::temp_dir().join(format!("lux_v42_info_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz_raw);
        std::fs::create_dir_all(&raiz_raw).unwrap();
        let raiz = std::fs::canonicalize(&raiz_raw).unwrap();

        let caja = raiz.join("caja");
        let externo = raiz.join("externo");
        let sub = caja.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&externo).unwrap();
        std::fs::write(sub.join("datos.txt"), "hola-enlace").unwrap();
        let arch_ro = sub.join("ro.txt");
        std::fs::write(&arch_ro, "ro").unwrap();
        std::fs::set_permissions(&arch_ro, std::fs::Permissions::from_mode(0o444)).unwrap();
        std::fs::write(externo.join("secreto.txt"), "SECRETO").unwrap();

        symlink("sub/datos.txt", caja.join("alias.txt")).unwrap();
        symlink("sub", caja.join("sub_link")).unwrap();
        symlink("sub/no_existe.txt", caja.join("roto.txt")).unwrap();
        symlink("../externo/secreto.txt", caja.join("escape.txt")).unwrap();

        let caja_s = caja.to_string_lossy();

        // 1) Con pide archivos "enlaces:..."
        let codigo_enlaces = format!(
            r#"
            pide consola
            pide archivos "enlaces:{caja}/"

            sea ia = info_archivo("{caja}/sub/datos.txt")
            muestra "arch=" + ia["existe"] + ":" + ia["tipo"] + ":" + ia["tamano"] + ":" + ia["solo_lectura"]
            muestra "mod_pos=" + a_texto(a_entero(ia["modificado_ms"]) > 0)

            sea iro = info_archivo("{caja}/sub/ro.txt")
            muestra "ro=" + iro["solo_lectura"]

            sea ic = info_archivo("{caja}/sub")
            muestra "carp=" + ic["existe"] + ":" + ic["tipo"] + ":" + ic["tamano"]

            sea ino = info_archivo("{caja}/no_existe.txt")
            muestra "inex=" + ino["existe"] + ":" + ino["tipo"] + ":" + ino["tamano"] + ":" + ino["modificado_ms"] + ":" + ino["solo_lectura"]

            sea il = info_archivo("{caja}/alias.txt")
            muestra "link_arch=" + il["existe"] + ":" + il["tipo"] + ":" + il["tamano"]

            sea ild = info_archivo("{caja}/sub_link")
            muestra "link_dir=" + ild["existe"] + ":" + ild["tipo"] + ":" + ild["tamano"]

            sea ir = info_archivo("{caja}/roto.txt")
            muestra "roto=" + ir["existe"] + ":" + ir["tipo"]

            intentar {{
                sea _ = info_archivo("{caja}/escape.txt")
                muestra "ESC_ESCAPE"
            }} capturar err {{
                muestra "bloq_esc=" + err
            }}
            "#,
            caja = caja_s
        );

        let (bytes_e, caps_e) =
            compilar_fuente(&codigo_enlaces).expect("debería compilar E2E info_archivo enlaces:");
        let salida_e = ejecutor::ejecutar_wasm_capturado(&bytes_e, &caps_e, vec![], "")
            .expect("debería ejecutar E2E info_archivo enlaces:");

        assert!(
            salida_e.contains("arch=verdadero:archivo:11:falso\n"),
            "salida: {}",
            salida_e
        );
        assert!(
            salida_e.contains("mod_pos=verdadero\n"),
            "salida: {}",
            salida_e
        );
        assert!(salida_e.contains("ro=verdadero\n"), "salida: {}", salida_e);
        assert!(
            salida_e.contains("carp=verdadero:carpeta:0\n"),
            "salida: {}",
            salida_e
        );
        assert!(
            salida_e.contains("inex=falso:inexistente:0:0:falso\n"),
            "salida: {}",
            salida_e
        );
        assert!(
            salida_e.contains("link_arch=verdadero:archivo:11\n"),
            "salida: {}",
            salida_e
        );
        assert!(
            salida_e.contains("link_dir=verdadero:carpeta:0\n"),
            "salida: {}",
            salida_e
        );
        assert!(
            salida_e.contains("roto=falso:inexistente\n"),
            "salida: {}",
            salida_e
        );
        assert!(
            salida_e.contains("bloq_esc=permiso denegado:"),
            "salida: {}",
            salida_e
        );
        assert!(!salida_e.contains("ESC_"), "salida: {}", salida_e);

        // 2) Sin enlaces: debe inspeccionar archivos/carpetas reales y rechazar symlinks capturando PermisoDenegado
        let codigo_estricto = format!(
            r#"
            pide consola
            pide archivos "{caja}/"

            sea ia = info_archivo("{caja}/sub/datos.txt")
            muestra "ok=" + ia["existe"] + ":" + ia["tipo"] + ":" + ia["tamano"]

            intentar {{
                sea _ = info_archivo("{caja}/alias.txt")
                muestra "ESC_SYMLINK"
            }} capturar err {{
                muestra "bloq_sym=" + err
            }}
            "#,
            caja = caja_s
        );

        let (bytes_s, caps_s) =
            compilar_fuente(&codigo_estricto).expect("debería compilar E2E info_archivo estricto");
        let salida_s = ejecutor::ejecutar_wasm_capturado(&bytes_s, &caps_s, vec![], "")
            .expect("debería ejecutar E2E info_archivo estricto");

        assert!(
            salida_s.contains("ok=verdadero:archivo:11\n"),
            "salida: {}",
            salida_s
        );
        assert!(
            salida_s.contains("bloq_sym=permiso denegado:"),
            "salida: {}",
            salida_s
        );
        assert!(!salida_s.contains("ESC_"), "salida: {}", salida_s);

        let _ = std::fs::set_permissions(&arch_ro, std::fs::Permissions::from_mode(0o644));
        let _ = std::fs::remove_dir_all(&raiz);
    }

    #[test]
    fn e2e_sello_ejecucion_bloquea_sin_firmar_y_manipulado_y_permite_firmado() {
        let raiz = env::temp_dir().join(format!("lux_e2e_sello_{}", std::process::id()));
        let _ = fs::remove_dir_all(&raiz);
        fs::create_dir_all(&raiz).expect("crear dir temporal");

        let src_path = raiz.join("app.lux");
        fs::write(
            &src_path,
            "pide consola\nfuncion ok() -> entero { retorna 42 }\nmuestra \"ok=\" + a_texto(ok())\n",
        )
        .expect("escribir fuente lux");

        let sin_firmar_path = raiz.join("sin_firmar.wasm");
        compilar_archivo_con_firma(
            src_path.to_str().unwrap(),
            sin_firmar_path.to_str().unwrap(),
            false,
            false,
            None,
            None,
        )
        .expect("compilar sin firma");

        let id_confiable = luxnet::IdentidadLux::generar().expect("id confiable");
        let id_ajena = luxnet::IdentidadLux::generar().expect("id ajena");
        let key_path = raiz.join("confiable.key");
        id_confiable
            .guardar_en_archivo(&key_path)
            .expect("guardar key");

        let firmado_path = raiz.join("firmado.wasm");
        compilar_archivo_con_firma(
            src_path.to_str().unwrap(),
            firmado_path.to_str().unwrap(),
            false,
            true,
            Some(key_path.to_str().unwrap()),
            Some("CARC3LT-QA"),
        )
        .expect("compilar con firma");

        let limites = ejecutor::LimitesEjecucion::default();

        // 1. Sin firmar debe ser bloqueado cuando se exige firma
        let pol_exigir = PoliticaFirmaWasm {
            exigir_firma: true,
            clave_publica: None,
        };
        let err_sin = ejecutar_archivo_con_politica(
            sin_firmar_path.to_str().unwrap(),
            vec![],
            limites,
            &pol_exigir,
        )
        .expect_err("binario sin firmar debe bloquearse con --exigir-firma");
        assert!(err_sin.contains("lux.sello"), "error: {}", err_sin);

        // 2. Sin firmar también debe bloquearse si se especifica --clave-publica
        let pol_clave_ok = PoliticaFirmaWasm {
            exigir_firma: true,
            clave_publica: Some(*id_confiable.clave_publica()),
        };
        assert!(
            ejecutar_archivo_con_politica(
                sin_firmar_path.to_str().unwrap(),
                vec![],
                limites,
                &pol_clave_ok,
            )
            .is_err(),
            "binario sin firmar debe bloquearse con --clave-publica"
        );

        // 3. Binario manipulado debe bloquearse antes de instanciar en wasmi
        let mut bytes_manipulados = fs::read(&firmado_path).expect("leer firmado");
        let pos_perm = bytes_manipulados
            .windows(b"consola".len())
            .position(|w| w == b"consola")
            .expect("encontrar consola en lux.permisos");
        bytes_manipulados[pos_perm] = b'X';
        let manipulado_path = raiz.join("manipulado.wasm");
        fs::write(&manipulado_path, &bytes_manipulados).expect("escribir manipulado");

        assert!(
            ejecutar_archivo_con_politica(
                manipulado_path.to_str().unwrap(),
                vec![],
                limites,
                &pol_clave_ok,
            )
            .is_err(),
            "binario manipulado debe bloquearse"
        );
        assert!(
            ejecutar_archivo_con_politica(
                manipulado_path.to_str().unwrap(),
                vec![],
                limites,
                &PoliticaFirmaWasm::default(),
            )
            .is_err(),
            "binario con sello corrupto debe bloquearse incluso sin --exigir-firma"
        );

        // 4. Binario firmado con clave no confiable debe bloquearse
        let pol_ajena = PoliticaFirmaWasm {
            exigir_firma: true,
            clave_publica: Some(*id_ajena.clave_publica()),
        };
        let err_ajena = ejecutar_archivo_con_politica(
            firmado_path.to_str().unwrap(),
            vec![],
            limites,
            &pol_ajena,
        )
        .expect_err("debe rechazar clave no confiable");
        assert!(
            err_ajena.contains("Firmante no confiable"),
            "error: {}",
            err_ajena
        );

        // 5. Binario firmado con clave confiable debe ejecutarse correctamente
        ejecutar_archivo_con_politica(
            firmado_path.to_str().unwrap(),
            vec![],
            limites,
            &pol_clave_ok,
        )
        .expect("binario firmado con clave confiable debe ejecutarse");

        // 6. Auditoría e inspección reportan lux.firma y lux.sello claramente en texto y JSON
        let bytes_firmado = fs::read(&firmado_path).expect("leer firmado");
        let rep_ok = inspeccionar_wasm(&bytes_firmado).expect("inspeccionar firmado");
        assert_eq!(rep_ok.firma_lux.as_deref(), Some("CARC3LT"));
        assert!(matches!(
            rep_ok.sello_lux,
            Ok(sello::EstadoSello::Valido(_))
        ));

        let caps_rep = permisos_a_capacidades(rep_ok.permisos_lux.as_deref());
        let json_ok = formatear_auditoria_json_con_reporte(
            firmado_path.to_str().unwrap(),
            &caps_rep,
            bytes_firmado.len(),
            Some(&rep_ok),
        );
        assert!(
            json_ok.contains("\"etiqueta_compilador\": \"CARC3LT\""),
            "json: {}",
            json_ok
        );
        assert!(
            json_ok.contains("\"estado\": \"valido\""),
            "json: {}",
            json_ok
        );
        assert!(
            json_ok.contains("\"autor\": \"CARC3LT-QA\""),
            "json: {}",
            json_ok
        );

        let rep_bad = inspeccionar_wasm(&bytes_manipulados).expect("inspeccionar manipulado");
        assert!(rep_bad.sello_lux.is_err());
        let json_bad = formatear_auditoria_json_con_reporte(
            manipulado_path.to_str().unwrap(),
            &caps_rep,
            bytes_manipulados.len(),
            Some(&rep_bad),
        );
        assert!(
            json_bad.contains("\"estado\": \"invalido\""),
            "json: {}",
            json_bad
        );

        auditar_archivo(firmado_path.to_str().unwrap(), true).expect("auditar .wasm en JSON");

        // 7. CLI firmar (sobrescritura atómica) y verificar
        ejecutar_cli_firmar(&[
            sin_firmar_path.to_string_lossy().to_string(),
            "--clave".to_string(),
            key_path.to_string_lossy().to_string(),
            "--autor".to_string(),
            "CLI-Firmante".to_string(),
        ])
        .expect("lux firmar atómico");

        ejecutar_cli_verificar(&[
            sin_firmar_path.to_string_lossy().to_string(),
            "--clave-publica".to_string(),
            id_confiable.id(),
        ])
        .expect("lux verificar tras firmar atómico");

        assert!(ejecutar_cli_verificar(&[
            sin_firmar_path.to_string_lossy().to_string(),
            "--clave-publica".to_string(),
            id_ajena.id(),
        ])
        .is_err());

        let _ = fs::remove_dir_all(&raiz);
    }

    #[test]
    fn test_v43_mqtt_e2e_capacidad_allowlist_y_flujo_completo() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        // 1. Sin pide red, mqtt_conectar falla en compilación
        let sin_red = r#"
            sea _c = mqtt_conectar("mqtt://127.0.0.1:1883", "", "", "")
        "#;
        let err_sin_red =
            compilar_fuente(sin_red).expect_err("mqtt_conectar sin pide red debe fallar");
        assert!(err_sin_red.contains("pide red"), "error: {}", err_sin_red);

        // 2. Con pide red "permitido.local:1883", conectar a otro host queda bloqueado por allowlist
        let bloqueo_allowlist = r#"
            pide consola
            pide red "permitido.local:1883"
            intentar {
                sea _c = mqtt_conectar("mqtt://otro.local:1883", "cli", "", "")
                muestra "NO_DEBE_CONECTAR"
            } capturar err {
                muestra "BLOQ:" + err
            }
        "#;
        let (bytes_bloq, caps_bloq) =
            compilar_fuente(bloqueo_allowlist).expect("compilar allowlist");
        let out_bloq = ejecutor::ejecutar_wasm_capturado(&bytes_bloq, &caps_bloq, vec![], "")
            .expect("ejecutar allowlist");
        assert!(
            out_bloq.contains("BLOQ:permiso denegado"),
            "salida: {}",
            out_bloq
        );
        assert!(
            !out_bloq.contains("NO_DEBE_CONECTAR"),
            "salida: {}",
            out_bloq
        );

        // 3. Programa .lux completo con broker MQTT 3.1.1 mock local en 127.0.0.1:0
        fn mock_leer_pkt(s: &mut std::net::TcpStream) -> (u8, Vec<u8>) {
            let mut cab = [0u8; 1];
            s.read_exact(&mut cab).unwrap();
            let mut mult = 1usize;
            let mut rem = 0usize;
            let mut b = [0u8; 1];
            for _ in 0..4 {
                s.read_exact(&mut b).unwrap();
                rem += ((b[0] & 0x7F) as usize) * mult;
                if (b[0] & 0x80) == 0 {
                    break;
                }
                mult *= 128;
            }
            let mut body = vec![0u8; rem];
            if rem > 0 {
                s.read_exact(&mut body).unwrap();
            }
            (cab[0], body)
        }

        fn mock_enviar_pkt(s: &mut std::net::TcpStream, cab: u8, body: &[u8]) {
            let rl = mqtt::codificar_remaining_length(body.len()).unwrap();
            let mut pkt = Vec::with_capacity(1 + rl.len() + body.len());
            pkt.push(cab);
            pkt.extend_from_slice(&rl);
            pkt.extend_from_slice(body);
            s.write_all(&pkt).unwrap();
            s.flush().unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind broker mock E2E");
        let puerto = listener.local_addr().unwrap().port();

        let h_broker = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();

            // CONNECT -> CONNACK
            let (cab_conn, _) = mock_leer_pkt(&mut s);
            assert_eq!(cab_conn, 0x10);
            mock_enviar_pkt(&mut s, 0x20, &[0x00, 0x00]);

            // SUBSCRIBE -> SUBACK
            let (cab_sub, body_sub) = mock_leer_pkt(&mut s);
            assert_eq!(cab_sub, 0x82);
            mock_enviar_pkt(&mut s, 0x90, &[body_sub[0], body_sub[1], 0x01]);

            // PUBLISH QoS 1 del cliente -> PUBACK + reenvío al suscriptor como PUBLISH QoS 1 RETAIN=1
            let (cab_pub, body_pub) = mock_leer_pkt(&mut s);
            assert_eq!(cab_pub & 0xF0, 0x30);
            assert_eq!((cab_pub >> 1) & 0x03, 1);
            let tlen = u16::from_be_bytes([body_pub[0], body_pub[1]]) as usize;
            let tema = &body_pub[2..2 + tlen];
            let pid_pub = &body_pub[2 + tlen..4 + tlen];
            let payload = &body_pub[4 + tlen..];
            mock_enviar_pkt(&mut s, 0x40, pid_pub);

            let mut echo = Vec::new();
            echo.extend_from_slice(&(tema.len() as u16).to_be_bytes());
            echo.extend_from_slice(tema);
            echo.extend_from_slice(&77u16.to_be_bytes());
            echo.extend_from_slice(payload);
            mock_enviar_pkt(&mut s, 0x33, &echo); // QoS 1, RETAIN = 1

            // Cliente responde PUBACK(77)
            let (cab_ack, body_ack) = mock_leer_pkt(&mut s);
            assert_eq!(cab_ack, 0x40);
            assert_eq!(body_ack, 77u16.to_be_bytes());

            // PINGREQ -> PINGRESP
            let (cab_ping, _) = mock_leer_pkt(&mut s);
            assert_eq!(cab_ping, 0xC0);
            mock_enviar_pkt(&mut s, 0xD0, &[]);

            // DISCONNECT
            let (cab_disc, _) = mock_leer_pkt(&mut s);
            assert_eq!(cab_disc, 0xE0);
        });

        let codigo_e2e = format!(
            r#"
            pide consola
            pide red "127.0.0.1"

            sea id = mqtt_conectar("mqtt://127.0.0.1:{puerto}", "lux-e2e", "usuario", "clave")
            afirmar(id > 0, "id MQTT debe ser positivo")
            afirmar(mqtt_suscribir(id, "sensores/estado", 1), "suscribir")
            afirmar(mqtt_publicar_opciones(id, "sensores/estado", "hola \"lux\"", 1, verdadero), "publicar QoS 1")

            sea crudo = mqtt_recibir(id, 1000)
            afirmar(crudo != "", "debe recibir JSON")
            sea msg = json_a_mapa(crudo)
            afirmar_igual(msg["tema"], "sensores/estado")
            afirmar_igual(msg["mensaje"], "hola \"lux\"")
            afirmar_igual(msg["qos"], "1")
            afirmar_igual(msg["retenido"], "true")

            sea sin_msg = mqtt_recibir(id, 40)
            afirmar_igual(sin_msg, "")

            afirmar(mqtt_ping(id), "ping")
            afirmar(mqtt_cerrar(id), "cerrar")
            muestra "MQTT_E2E_OK"
            "#
        );

        let (bytes_e2e, caps_e2e) = compilar_fuente(&codigo_e2e).expect("compilar E2E MQTT");
        let out_e2e = ejecutor::ejecutar_wasm_capturado(&bytes_e2e, &caps_e2e, vec![], "")
            .expect("ejecutar E2E MQTT");
        assert_eq!(out_e2e.trim(), "MQTT_E2E_OK");

        h_broker.join().unwrap();
    }

    #[test]
    fn test_v43_plantillas_generan_lux_toml_valido_y_coherente() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_plantillas_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let tipos = [
            (plantillas::TipoPlantilla::Basico, "demo-basico"),
            (plantillas::TipoPlantilla::Api, "demo-api"),
            (plantillas::TipoPlantilla::Enjambre, "demo-enjambre"),
            (plantillas::TipoPlantilla::Edge, "demo-edge"),
        ];

        for (tipo, nombre) in tipos {
            let dir_proy = tmp.join(nombre);
            let creados = plantillas::crear_proyecto_en(&dir_proy, nombre, tipo, true)
                .expect("debe crear plantilla");
            let ruta_toml = dir_proy.join("lux.toml");
            assert!(ruta_toml.is_file(), "falta lux.toml en {}", nombre);
            assert!(creados.contains(&ruta_toml));

            let (man, ruta_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_toml)
                .expect("lux.toml de plantilla debe parsearse");
            let cfg = manifiesto::resolver_proyecto(&man, &ruta_abs, None)
                .expect("lux.toml de plantilla debe resolverse");
            assert!(cfg.entrada.is_file(), "falta entrada de {}", nombre);

            ejecutar_cli_construir_en(&["--verificar".to_string()], &dir_proy)
                .expect("lux construir --verificar debe aprobar la plantilla");
            assert!(
                !cfg.salida.exists(),
                "--verificar no debe escribir '{}' en disco",
                cfg.salida.display()
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v43_seguridad_manifiesto_bloquea_permisos_no_autorizados_y_traversal() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_sec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(
            tmp.join("main.lux"),
            "pide consola\npide red \"ejemplo.com\"\nmuestra \"hola\"\n",
        )
        .unwrap();
        fs::write(
            tmp.join("lux.toml"),
            r#"
[proyecto]
nombre = "app_restringida"
entrada = "main.lux"
salida = "dist/app.wasm"

[seguridad]
permisos_permitidos = ["consola"]
"#,
        )
        .unwrap();

        let err_build = ejecutar_cli_construir_en(&[], &tmp)
            .expect_err("lux construir debe bloquear 'pide red'");
        assert!(err_build.contains("red"), "err: {}", err_build);
        assert!(
            !tmp.join("dist/app.wasm").exists(),
            "no debe escribir .wasm si falla la política de seguridad"
        );

        let err_run = ejecutar_cli_ejecutar_capturado_en(&[], &tmp, true)
            .expect_err("lux correr debe bloquear 'pide red'");
        assert!(err_run.contains("red"), "err: {}", err_run);
        assert!(!tmp.join("dist/app.wasm").exists());

        // Path traversal en salida debe rechazarse
        fs::write(
            tmp.join("lux.toml"),
            r#"
[proyecto]
nombre = "app_trav"
entrada = "main.lux"
salida = "../fuera.wasm"
"#,
        )
        .unwrap();
        let err_trav =
            ejecutar_cli_construir_en(&[], &tmp).expect_err("debe rechazar salida con '..'");
        assert!(
            err_trav.contains("..") || err_trav.contains("escapar") || err_trav.contains("salir"),
            "err: {}",
            err_trav
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v43_e2e_construir_verificar_correr_perfil_prod_y_entorno_aislado() {
        let tmp = std::env::temp_dir().join(format!("lux_v43_e2e_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // Asegurar que estas variables no existen en el entorno global del proceso
        assert!(env::var("LUX_V43_DOTENV").is_err());
        assert!(env::var("LUX_V43_COMUN").is_err());
        assert!(env::var("LUX_V43_PROD").is_err());

        fs::write(
            tmp.join(".env.prod"),
            "export LUX_V43_DOTENV=\"valor_dotenv\"\nLUX_V43_COMUN=desde_dotenv\nLUX_V43_PROD=desde_dotenv\n",
        )
        .unwrap();

        fs::write(
            tmp.join("main.lux"),
            r#"
pide consola
pide entorno

sea a = var_entorno("LUX_V43_DOTENV")
sea b = var_entorno("LUX_V43_COMUN")
sea c = var_entorno("LUX_V43_PROD")
sea i = 0
mientras i < 200 {
    i = i + 1
}
muestra "v1|" + a + "|" + b + "|" + c + "|" + a_texto(i)
"#,
        )
        .unwrap();

        fs::write(
            tmp.join("lux.toml"),
            r#"
[proyecto]
nombre = "e2e_app"
version = "1.0.0"
entrada = "main.lux"
salida = "dist/dev.wasm"

[limites]
max_memoria_mb = 32
max_combustible = 5_000_000

[seguridad]
permisos_permitidos = ["consola", "entorno"]

[entorno]
LUX_V43_COMUN = "desde_entorno"
LUX_V43_PROD = "desde_entorno"

[perfil.prod]
salida = "dist/prod/e2e_app.wasm"
env_archivo = ".env.prod"
max_memoria_mb = 64
max_combustible = 10_000_000

[perfil.prod.entorno]
LUX_V43_PROD = "desde_perfil_prod"
"#,
        )
        .unwrap();

        // 1. Perfil inexistente debe dar error claro
        let err_perf =
            ejecutar_cli_construir_en(&["--perfil".to_string(), "staging".to_string()], &tmp)
                .expect_err("perfil inexistente debe fallar");
        assert!(err_perf.contains("staging"), "err: {}", err_perf);

        // 2. lux construir --verificar --perfil prod no escribe a disco
        ejecutar_cli_construir_en(
            &[
                "--perfil".to_string(),
                "prod".to_string(),
                "--verificar".to_string(),
            ],
            &tmp,
        )
        .expect("--verificar debe aprobar");
        let wasm_prod = tmp.join("dist/prod/e2e_app.wasm");
        assert!(
            !wasm_prod.exists(),
            "--verificar no debe escribir el archivo .wasm"
        );

        // 3. lux construir --perfil prod crea directorios padre y escribe .wasm
        ejecutar_cli_construir_en(&["--perfil".to_string(), "prod".to_string()], &tmp)
            .expect("lux construir --perfil prod debe compilar y escribir");
        assert!(wasm_prod.is_file(), "debe existir dist/prod/e2e_app.wasm");

        // 4. lux correr --perfil prod ejecuta leyendo entorno aislado sin mutar std::env
        let salida = ejecutar_cli_ejecutar_capturado_en(
            &["--perfil".to_string(), "prod".to_string()],
            &tmp,
            true,
        )
        .expect("lux correr --perfil prod debe ejecutar");
        assert_eq!(
            salida.trim(),
            "v1|valor_dotenv|desde_entorno|desde_perfil_prod|200"
        );
        assert!(env::var("LUX_V43_DOTENV").is_err());
        assert!(env::var("LUX_V43_COMUN").is_err());
        assert!(env::var("LUX_V43_PROD").is_err());

        // 5. CLI --max-pasos tiene prioridad sobre el manifiesto
        let err_pasos = ejecutar_cli_ejecutar_capturado_en(
            &[
                "--manifiesto".to_string(),
                tmp.join("lux.toml").to_string_lossy().to_string(),
                "--perfil".to_string(),
                "prod".to_string(),
                "--max-pasos".to_string(),
                "100".to_string(),
            ],
            &tmp,
            true,
        )
        .expect_err("--max-pasos 100 de CLI debe prevalecer sobre el manifiesto");
        assert!(err_pasos.contains("combustible"), "err: {}", err_pasos);

        // 6. Modificar main.lux dispara recompilación automática en lux correr
        std::thread::sleep(std::time::Duration::from_millis(25));
        fs::write(
            tmp.join("main.lux"),
            r#"
pide consola
pide entorno
muestra "v2|" + var_entorno("LUX_V43_PROD")
"#,
        )
        .unwrap();
        let salida_v2 = ejecutar_cli_ejecutar_capturado_en(
            &["--perfil".to_string(), "prod".to_string()],
            &tmp,
            true,
        )
        .expect("lux correr debe recompilar automáticamente tras editar .lux");
        assert_eq!(salida_v2.trim(), "v2|desde_perfil_prod");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_v44_diagnostico_funcion_mal_escrita_recorte_y_sugerencia() {
        let codigo =
            "pide red\nsea c = mqtt_conectra(\"mqtt://127.0.0.1:1883\", \"a\", \"\", \"\")\n";
        let err = compilar_fuente(codigo).expect_err("función mal escrita debe fallar");
        assert!(!err.contains('\x1b'), "interno no debe tener ANSI: {}", err);
        assert!(err.contains("2 |"), "debe mostrar línea 2:\n{}", err);
        assert!(
            err.contains("^^^^^^^^^^^^^"),
            "debe subrayar mqtt_conectra:\n{}",
            err
        );
        assert!(
            err.contains("mqtt_conectar") && err.contains("quisiste decir"),
            "debe sugerir mqtt_conectar:\n{}",
            err
        );
    }

    #[test]
    fn test_v44_diagnostico_variable_con_tildes_y_tab_alineacion() {
        let codigo =
            "pide consola\nsea numero_anio = 42\n\tmuestra \"año y número: \" + numreo_anio\n";
        let err = compilar_fuente(codigo).expect_err("variable mal escrita debe fallar");
        assert!(!err.contains('\x1b'), "interno no debe tener ANSI: {}", err);
        assert!(
            err.contains("3 |     muestra \"año y número: \" + numreo_anio"),
            "err:\n{}",
            err
        );
        assert!(
            err.contains("numreo_anio") && err.contains("numero_anio"),
            "err:\n{}",
            err
        );

        // Validar alineación exacta del subrayado '^^^^^^^^^^^' con 'numreo_anio' tras tabulador y tildes
        let lineas: Vec<&str> = err.lines().collect();
        let linea_src = lineas.iter().find(|l| l.starts_with("3 |")).unwrap();
        let linea_caret = lineas.iter().find(|l| l.starts_with("  |   ")).unwrap();
        let col_src = linea_src
            .find("numreo_anio")
            .map(|b| linea_src[..b].chars().count())
            .unwrap();
        let col_caret = linea_caret
            .find("^^^^^^^^^^^")
            .map(|b| linea_caret[..b].chars().count())
            .unwrap();
        assert_eq!(col_src, col_caret, "desfase de subrayado:\n{}", err);
    }

    #[test]
    fn test_v44_diagnostico_capacidad_estructura_campo_y_trap_runtime() {
        let err_cap = compilar_fuente("pide consloa\nmuestra \"ok\"\n").unwrap_err();
        assert!(err_cap.contains("consola"), "err_cap:\n{}", err_cap);

        let err_campo = compilar_fuente(
            "estructura Persona { nombre: texto }\nsea p = Persona { nombre: \"Ana\" }\nmuestra p.nombree\n",
        )
        .unwrap_err();
        assert!(err_campo.contains("nombre"), "err_campo:\n{}", err_campo);

        let err_sintaxis = compilar_fuente("pide consola\nsea = 1\n").unwrap_err();
        assert!(
            err_sintaxis.contains("2 |") && err_sintaxis.contains('^'),
            "err_sintaxis:\n{}",
            err_sintaxis
        );

        // Trap de división por cero formateado en español desde ejecutor
        let (bytes, caps) = compilar_fuente("pide consola\nsea x = 10 / 0\n").expect("compila");
        let err_trap =
            ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "").expect_err("trap /0");
        assert!(
            err_trap.contains("división") && err_trap.contains("cero"),
            "err_trap: {}",
            err_trap
        );
    }

    #[test]
    fn test_v44_compilar_desde_archivo_muestra_ruta_y_recorte() {
        let tmp = std::env::temp_dir().join(format!("lux_v44_arch_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let archivo = tmp.join("fallo.lux");
        fs::write(
            &archivo,
            "pide red\nsea c = mqtt_conectra(\"mqtt://127.0.0.1:1883\", \"a\", \"\", \"\")\n",
        )
        .unwrap();

        let err = compilar_desde_archivo(&archivo.to_string_lossy())
            .expect_err("función mal escrita debe fallar");
        let _ = fs::remove_dir_all(&tmp);
        assert!(!err.contains('\x1b'), "no debe tener ANSI:\n{}", err);
        assert!(
            err.contains("fallo.lux:2:"),
            "debe incluir archivo y línea:\n{}",
            err
        );
        assert!(err.contains("mqtt_conectar"), "err:\n{}", err);
        assert!(err.contains("^^^"), "err:\n{}", err);
    }

    #[test]
    fn test_v44_interpolacion_wasm_tipos_expresiones_escapes_y_unicode() {
        let codigo = r#"
            pide consola
            estructura Sensor { id: texto, nivel: entero }
            funcion doble(n: entero) -> entero { retorna n * 2 }

            sea nombre = "Lux"
            sea a = 3
            sea b = 4
            sea pi = 3.14
            sea ok = verdadero
            sea anio = 2026
            sea s = Sensor { id: "s-01", nivel: 85 }
            sea nums = [10, 20, 30]
            sea dicc = {"clave": "valor_mapa"}

            muestra "basico=${nombre},${a},${pi},${ok}"
            muestra "expr=${a + b * 2},${doble(b)},${s.id}:${s.nivel}%,${nums[1]},${dicc["clave"]}"
            muestra "anidada=a ${"b " + nombre}"
            muestra "adyacente=${a}${b}"
            muestra "solo=${nombre}"
            muestra "escapes=\${x},$100,{solo},fin$"
            muestra "año: ${anio}, señal: ${ok}"
        "#;
        let (bytes, caps) = compilar_fuente(codigo).expect("compilar interpolacion completa");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar interpolacion completa");

        assert_eq!(
            out,
            concat!(
                "basico=Lux,3,3.14,verdadero\n",
                "expr=11,8,s-01:85%,20,valor_mapa\n",
                "anidada=a b Lux\n",
                "adyacente=34\n",
                "solo=Lux\n",
                "escapes=${x},$100,{solo},fin$\n",
                "año: 2026, señal: verdadero\n",
            )
        );
    }

    #[test]
    fn test_v44_interpolacion_mqtt_rutas_y_logs_con_variables() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let caja =
            std::env::temp_dir().join(format!("lux_v44_interp_fs_{}_{}", std::process::id(), ts));
        let _ = fs::remove_dir_all(&caja);
        fs::create_dir_all(&caja).unwrap();
        let caja_str = caja.to_string_lossy().replace('\\', "/");

        fn leer_pkt(s: &mut std::net::TcpStream) -> (u8, Vec<u8>) {
            let mut cab = [0u8; 1];
            s.read_exact(&mut cab).unwrap();
            let mut mult = 1usize;
            let mut rem = 0usize;
            let mut b = [0u8; 1];
            for _ in 0..4 {
                s.read_exact(&mut b).unwrap();
                rem += ((b[0] & 0x7F) as usize) * mult;
                if (b[0] & 0x80) == 0 {
                    break;
                }
                mult *= 128;
            }
            let mut body = vec![0u8; rem];
            if rem > 0 {
                s.read_exact(&mut body).unwrap();
            }
            (cab[0], body)
        }

        fn enviar_pkt(s: &mut std::net::TcpStream, cab: u8, body: &[u8]) {
            let rl = mqtt::codificar_remaining_length(body.len()).unwrap();
            let mut pkt = Vec::with_capacity(1 + rl.len() + body.len());
            pkt.push(cab);
            pkt.extend_from_slice(&rl);
            pkt.extend_from_slice(body);
            s.write_all(&pkt).unwrap();
            s.flush().unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let puerto = listener.local_addr().unwrap().port();
        let h_broker = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let (c1, _) = leer_pkt(&mut s);
            assert_eq!(c1, 0x10);
            enviar_pkt(&mut s, 0x20, &[0x00, 0x00]);

            let (c2, body_pub) = leer_pkt(&mut s);
            assert_eq!(c2 & 0xF0, 0x30);
            let tlen = u16::from_be_bytes([body_pub[0], body_pub[1]]) as usize;
            let tema = String::from_utf8(body_pub[2..2 + tlen].to_vec()).unwrap();
            let payload = String::from_utf8(body_pub[2 + tlen..].to_vec()).unwrap();
            assert_eq!(tema, "planta/norte/sensor/7");
            assert_eq!(payload, "nivel=92%,ok=verdadero");

            let (c3, _) = leer_pkt(&mut s);
            assert_eq!(c3, 0xE0);
        });

        let codigo = format!(
            r#"
            pide consola
            pide archivos "{caja_str}/"
            pide red "127.0.0.1:{puerto}"

            sea zona = "norte"
            sea id = 7
            sea nivel = 92
            sea ok = verdadero
            sea modulo = "telemetria"

            sea c = mqtt_conectar("mqtt://127.0.0.1:{puerto}", "cli-${{id}}", "", "")
            mqtt_publicar(c, "planta/${{zona}}/sensor/${{id}}", "nivel=${{nivel}}%,ok=${{ok}}")
            mqtt_cerrar(c)

            sea ruta = "{caja_str}/${{modulo}}_${{id}}.log"
            escribir_archivo(ruta, "[${{zona}}] sensor=${{id}} nivel=${{nivel}}")
            muestra leer_archivo(ruta)
            "#
        );

        let (bytes, caps) = compilar_fuente(&codigo).expect("compilar mqtt/ruta/log interpolado");
        let out = ejecutor::ejecutar_wasm_capturado(&bytes, &caps, vec![], "")
            .expect("ejecutar mqtt/ruta/log interpolado");
        h_broker.join().unwrap();
        let _ = fs::remove_dir_all(&caja);
        assert_eq!(out.trim(), "[norte] sensor=7 nivel=92");
    }

    #[test]
    fn test_v44_interpolacion_errores_sintaxis_tipos_y_diagnostico() {
        // 1. ${} vacío y "hola ${x" sin cerrar
        let err_vacio = compilar_fuente("pide consola\nmuestra \"hola ${}\"\n")
            .expect_err("interpolación vacía debe fallar");
        assert!(
            err_vacio.contains("2 |") && err_vacio.contains("vacía"),
            "err: {}",
            err_vacio
        );

        let err_abierta =
            compilar_fuente("pide consola\nfuncion f() {\n    muestra \"hola ${x\"\n}\n")
                .expect_err("interpolación sin cerrar debe fallar");
        assert!(
            err_abierta.contains("3 |") && err_abierta.contains("sin cerrar"),
            "err: {}",
            err_abierta
        );

        // 2. Tipos no interpolables implícitamente (lista, mapa, estructura, vacio)
        let err_lista = compilar_fuente("pide consola\nsea xs = [1, 2]\nmuestra \"${xs}\"\n")
            .expect_err("lista no interpolable");
        assert!(err_lista.contains("lista<entero>"), "err: {}", err_lista);

        let err_mapa = compilar_fuente("pide consola\nsea m = {\"a\": 1}\nmuestra \"${m}\"\n")
            .expect_err("mapa no interpolable");
        assert!(err_mapa.contains("mapa<entero>"), "err: {}", err_mapa);

        let err_vacio_tipo = compilar_fuente(
            "pide consola\nfuncion noop() -> vacio { retorna }\nmuestra \"${noop()}\"\n",
        )
        .expect_err("vacio no interpolable");
        assert!(err_vacio_tipo.contains("vacio"), "err: {}", err_vacio_tipo);

        let err_est = compilar_fuente(
            "pide consola\nestructura Punto { px: entero }\nsea p = Punto { px: 1 }\nmuestra \"${p}\"\n",
        )
        .expect_err("estructura no interpolable");
        assert!(err_est.contains("Punto"), "err: {}", err_est);

        // 3. Permiso `pide` validado dentro de ${...}
        let err_perm = compilar_fuente("pide consola\nmuestra \"ts=${ahora_ms()}\"\n")
            .expect_err("ahora_ms() dentro de ${} requiere pide tiempo");
        assert!(err_perm.contains("pide tiempo"), "err: {}", err_perm);

        // 4. Variable mal escrita dentro de ${contdor} sugiere contador con diagnostico.rs
        let err_sug =
            compilar_fuente("pide consola\nsea contador = 10\nmuestra \"total=${contdor}\"\n")
                .expect_err("contdor debe fallar y sugerir contador");
        assert!(!err_sug.contains('\x1b'));
        assert!(err_sug.contains("3 |"), "err:\n{}", err_sug);
        assert!(
            err_sug.contains("^^^^^^^"),
            "debe subrayar contdor:\n{}",
            err_sug
        );
        assert!(
            err_sug.contains("contador") && err_sug.contains("quisiste decir"),
            "debe sugerir contador:\n{}",
            err_sug
        );
    }

    #[test]
    fn test_v44_mqtt_resiliencia_lwt_y_reconectar_e2e() {
        use std::io::{Read, Write};
        use std::net::{Shutdown, TcpListener, TcpStream};
        use std::thread;

        fn mock_leer_pkt(s: &mut TcpStream) -> (u8, Vec<u8>) {
            let mut cab = [0u8; 1];
            s.read_exact(&mut cab).expect("leer cabecera mock");
            let mut mult = 1usize;
            let mut rem = 0usize;
            let mut b = [0u8; 1];
            for _ in 0..4 {
                s.read_exact(&mut b).expect("leer rl mock");
                rem += ((b[0] & 0x7F) as usize) * mult;
                if (b[0] & 0x80) == 0 {
                    break;
                }
                mult *= 128;
            }
            let mut body = vec![0u8; rem];
            if rem > 0 {
                s.read_exact(&mut body).expect("leer cuerpo mock");
            }
            (cab[0], body)
        }

        fn mock_enviar_pkt(s: &mut TcpStream, cab: u8, body: &[u8]) {
            let mut len = body.len();
            let mut out = vec![cab];
            loop {
                let mut byte = (len % 128) as u8;
                len /= 128;
                if len > 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if len == 0 {
                    break;
                }
            }
            out.extend_from_slice(body);
            s.write_all(&out).expect("escribir mock");
            s.flush().expect("flush mock");
        }

        fn leer_texto(body: &[u8], pos: &mut usize) -> String {
            let l = u16::from_be_bytes([body[*pos], body[*pos + 1]]) as usize;
            *pos += 2;
            let s = String::from_utf8(body[*pos..*pos + l].to_vec()).unwrap();
            *pos += l;
            s
        }

        // 1. Validar que mqtt_conectar_opciones y mqtt_reconectar exigen `pide red`
        let err_opc = compilar_fuente(
            r#"
            pide consola
            sea id = mqtt_conectar_opciones("mqtt://127.0.0.1:1883", "gw", "", "", "{}")
            "#,
        )
        .expect_err("mqtt_conectar_opciones sin pide red debe fallar");
        assert!(err_opc.contains("pide red"), "err: {}", err_opc);

        let err_reconn = compilar_fuente(
            r#"
            pide consola
            sea ok = mqtt_reconectar(1)
            "#,
        )
        .expect_err("mqtt_reconectar sin pide red debe fallar");
        assert!(err_reconn.contains("pide red"), "err: {}", err_reconn);

        // 2. Allowlist rechazada en mqtt_conectar_opciones
        let (bytes_allow, caps_allow) = compilar_fuente(
            r#"
            pide red "otro.local"
            sea _c = mqtt_conectar_opciones("mqtt://127.0.0.1:1883", "gw", "", "", "{}")
            "#,
        )
        .unwrap();
        let err_allow = ejecutor::ejecutar_wasm_capturado(&bytes_allow, &caps_allow, vec![], "")
            .expect_err("destino no permitido debe fallar en runtime");
        assert!(err_allow.contains("pide red"), "err: {}", err_allow);

        // 3. Flujo E2E completo: CONNECT con LWT -> suscribir -> corte -> reintento false -> true -> PUBLISH -> cerrar
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock e2e");
        let puerto = listener.local_addr().unwrap().port();

        let h_broker = thread::spawn(move || {
            // Conexión 1
            let (mut s1, _) = listener.accept().unwrap();
            let (cab1, body1) = mock_leer_pkt(&mut s1);
            assert_eq!(cab1, 0x10);
            // User(1) + Pass(1) + WillRetain(1) + WillQoS1(01) + WillFlag(1) + CleanSession(0) = 0xEC
            assert_eq!(body1[7], 0xEC);
            assert_eq!(&body1[8..10], &[0x00, 0x05]); // keepalive_seg = 5
            let mut p = 10;
            assert_eq!(leer_texto(&body1, &mut p), "gw-e2e");
            assert_eq!(leer_texto(&body1, &mut p), "estado/gw-e2e");
            assert_eq!(leer_texto(&body1, &mut p), "caido");
            assert_eq!(leer_texto(&body1, &mut p), "op");
            assert_eq!(leer_texto(&body1, &mut p), "sec");
            mock_enviar_pkt(&mut s1, 0x20, &[0x00, 0x00]);

            for (tema, qos) in [("ordenes/#", 1u8), ("estado/gw-e2e", 0u8)] {
                let (cab_s, body_s) = mock_leer_pkt(&mut s1);
                assert_eq!(cab_s, 0x82);
                let mut ps = 2;
                assert_eq!(leer_texto(&body_s, &mut ps), tema);
                assert_eq!(body_s[ps], qos);
                mock_enviar_pkt(&mut s1, 0x90, &[body_s[0], body_s[1], qos]);
            }

            // Simular caída abrupta del socket
            let _ = s1.shutdown(Shutdown::Both);
            drop(s1);

            // Reintento 1: broker aún no disponible (cierra sin CONNACK -> mqtt_reconectar devuelve falso)
            let (s2, _) = listener.accept().unwrap();
            let _ = s2.shutdown(Shutdown::Both);
            drop(s2);

            // Reintento 2: broker recuperado
            let (mut s3, _) = listener.accept().unwrap();
            let (cab3, body3) = mock_leer_pkt(&mut s3);
            assert_eq!(cab3, 0x10);
            assert_eq!(body3, body1);
            mock_enviar_pkt(&mut s3, 0x20, &[0x00, 0x00]);

            for (tema, qos) in [("ordenes/#", 1u8), ("estado/gw-e2e", 0u8)] {
                let (cab_s, body_s) = mock_leer_pkt(&mut s3);
                assert_eq!(cab_s, 0x82);
                let mut ps = 2;
                assert_eq!(leer_texto(&body_s, &mut ps), tema);
                assert_eq!(body_s[ps], qos);
                mock_enviar_pkt(&mut s3, 0x90, &[body_s[0], body_s[1], qos]);
            }

            let mut pub_body = Vec::new();
            let tema_pub = b"ordenes/arranque";
            pub_body.extend_from_slice(&(tema_pub.len() as u16).to_be_bytes());
            pub_body.extend_from_slice(tema_pub);
            pub_body.extend_from_slice(b"listo");
            mock_enviar_pkt(&mut s3, 0x30, &pub_body);

            let (cab_disc, _) = mock_leer_pkt(&mut s3);
            assert_eq!(cab_disc, 0xE0);
        });

        let codigo_e2e = format!(
            r#"
            pide consola
            pide red "127.0.0.1"

            sea opts = "{{\"keepalive_seg\": 5, \"sesion_limpia\": false, \"lwt_topico\": \"estado/gw-e2e\", \"lwt_mensaje\": \"caido\", \"lwt_qos\": 1, \"lwt_retenido\": true}}"
            sea id = mqtt_conectar_opciones("mqtt://127.0.0.1:{puerto}", "gw-e2e", "op", "sec", opts)
            afirmar(id > 0, "id válido")
            afirmar(mqtt_suscribir(id, "ordenes/#", 1), "sub ordenes")
            afirmar(mqtt_suscribir(id, "estado/gw-e2e", 0), "sub lwt")

            sea detecto_corte = falso
            intentar {{
                sea _nulo = mqtt_recibir(id, 500)
            }} capturar _err {{
                detecto_corte = verdadero
            }}
            afirmar(detecto_corte, "debe detectar corte del broker")

            afirmar(no mqtt_reconectar(id), "primer reintento debe devolver falso")
            afirmar(mqtt_reconectar(id), "segundo reintento debe devolver verdadero")

            sea crudo = mqtt_recibir(id, 1000)
            afirmar(crudo != "", "debe recibir mensaje post-reconexión")
            sea msg = json_a_mapa(crudo)
            afirmar_igual(msg["tema"], "ordenes/arranque")
            afirmar_igual(msg["mensaje"], "listo")

            afirmar(mqtt_cerrar(id), "cerrar")
            muestra "MQTT_M5_E2E_OK"
            "#
        );

        let (bytes_e2e, caps_e2e) = compilar_fuente(&codigo_e2e).expect("compilar E2E M5");
        let out_e2e = ejecutor::ejecutar_wasm_capturado(&bytes_e2e, &caps_e2e, vec![], "")
            .expect("ejecutar E2E M5");
        assert_eq!(out_e2e.trim(), "MQTT_M5_E2E_OK");

        h_broker.join().unwrap();
    }

    #[test]
    fn test_v44_recarga_combustible_espera_cooperativa_vs_bucle_activo() {
        let limites = ejecutor::LimitesEjecucion {
            max_memoria_bytes: 16 * 1024 * 1024,
            max_combustible: 5_000,
        };

        // 1. Bucle con dormir(1) recarga combustible tras cada espera real (250 iteraciones > 5_000 pasos)
        let codigo_dormir_1 = r#"
            pide consola
            pide tiempo
            sea i = 0
            sea acum = 0
            mientras i < 250 {
                acum = acum + (i * 3 + 1)
                i = i + 1
                dormir(1)
            }
            muestra "OK:${i}:${acum}"
        "#;
        let (bytes_ok, caps_ok) = compilar_fuente(codigo_dormir_1).expect("compilar dormir(1)");
        let out_ok =
            ejecutor::ejecutar_wasm_capturado_con_limites(&bytes_ok, &caps_ok, vec![], "", limites)
                .expect("dormir(1) debe recargar combustible sin agotarse");
        assert_eq!(out_ok.trim(), "OK:250:93625");

        // 2. El mismo bucle con dormir(0) NO recarga combustible y debe agotarlo
        let codigo_dormir_0 = r#"
            pide consola
            pide tiempo
            sea i = 0
            sea acum = 0
            mientras i < 250 {
                acum = acum + (i * 3 + 1)
                i = i + 1
                dormir(0)
            }
            muestra "OK:${i}:${acum}"
        "#;
        let (bytes_0, caps_0) = compilar_fuente(codigo_dormir_0).expect("compilar dormir(0)");
        let err_0 =
            ejecutor::ejecutar_wasm_capturado_con_limites(&bytes_0, &caps_0, vec![], "", limites)
                .expect_err("dormir(0) no debe recargar combustible");
        assert!(err_0.contains("combustible"), "err: {}", err_0);

        // 3. Bucle infinito con dormir(0) sigue detenido por el sandbox de combustible
        let codigo_inf_0 = r#"
            pide tiempo
            mientras verdadero {
                dormir(0)
            }
        "#;
        let (bytes_inf_0, caps_inf_0) =
            compilar_fuente(codigo_inf_0).expect("compilar bucle infinito dormir(0)");
        let err_inf_0 = ejecutor::ejecutar_wasm_capturado_con_limites(
            &bytes_inf_0,
            &caps_inf_0,
            vec![],
            "",
            limites,
        )
        .expect_err("bucle infinito con dormir(0) debe detenerse por combustible");
        assert!(err_inf_0.contains("combustible"), "err: {}", err_inf_0);

        // 4. kernel_recibir(1) recarga tras espera cooperativa real; kernel_recibir(0) no recarga
        let codigo_kernel_espera = r#"
            pide consola
            pide kernel
            sea i = 0
            mientras i < 120 {
                sea _m = kernel_recibir(1)
                i = i + 1
            }
            muestra "KERNEL_OK:${i}"
        "#;
        let (bytes_k1, caps_k1) =
            compilar_fuente(codigo_kernel_espera).expect("compilar kernel_recibir(1)");
        let out_k1 =
            ejecutor::ejecutar_wasm_capturado_con_limites(&bytes_k1, &caps_k1, vec![], "", limites)
                .expect("kernel_recibir(1) debe recargar combustible");
        assert_eq!(out_k1.trim(), "KERNEL_OK:120");

        let codigo_kernel_0 = r#"
            pide kernel
            mientras verdadero {
                sea _m = kernel_recibir(0)
            }
        "#;
        let (bytes_k0, caps_k0) =
            compilar_fuente(codigo_kernel_0).expect("compilar kernel_recibir(0)");
        let err_k0 =
            ejecutor::ejecutar_wasm_capturado_con_limites(&bytes_k0, &caps_k0, vec![], "", limites)
                .expect_err("kernel_recibir(0) sin espera real debe detenerse por combustible");
        assert!(err_k0.contains("combustible"), "err: {}", err_k0);
    }

    #[test]
    fn test_v45_http_peticion_estructurada_y_sandbox() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind http local");
        let puerto = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            for _ in 0..3 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    if req.starts_with("POST /ok ") {
                        let tiene_ua =
                            req.contains(&format!("User-Agent: Lux/{}", env!("CARGO_PKG_VERSION")));
                        let body = if tiene_ua { "ua-ok" } else { "ua-mal" };
                        let resp = format!(
                            "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    } else if req.starts_with("GET /defecto ") {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndef4",
                        );
                    } else if req.starts_with("GET /lento ") {
                        std::thread::sleep(Duration::from_millis(450));
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\ntarde",
                        );
                    }
                    let _ = stream.flush();
                }
            }
        });

        let codigo = format!(
            r#"
pide consola
pide red "127.0.0.1:{puerto}"

sea h: mapa<texto> = {{}}
sea r1 = http_peticion("POST", "http://127.0.0.1:{puerto}/ok", h, "hola", 3000)
sea r0 = http_peticion("GET", "http://127.0.0.1:{puerto}/defecto", h, "")
sea r2 = http_peticion("GET", "http://127.0.0.1:{puerto}/lento", h, "", 120)

muestra r1["ok"] + "|" + r1["estado"] + "|" + r1["cuerpo"] + "|" + r1["error"]
muestra r0["ok"] + "|" + r0["estado"] + "|" + r0["cuerpo"]
muestra r2["ok"] + "|" + r2["estado"]
si longitud(r2["error"]) > 0 {{
    muestra "err-capturado"
}}
"#,
            puerto = puerto
        );
        let (wasm, caps) =
            compilar_fuente(&codigo).expect("http_peticion debe compilar correctamente");
        let out = ejecutor::ejecutar_wasm_capturado(&wasm, &caps, vec![], "")
            .expect("http_peticion debe ejecutar sin abortar en timeout");
        let _ = srv.join();
        assert!(out.contains("verdadero|201|ua-ok|"), "salida: {}", out);
        assert!(out.contains("verdadero|200|def4"), "salida: {}", out);
        assert!(out.contains("falso|0"), "salida: {}", out);
        assert!(out.contains("err-capturado"), "salida: {}", out);

        let codigo_denegado = format!(
            r#"
pide red "127.0.0.1:{puerto}"
sea h: mapa<texto> = {{}}
sea _r = http_peticion("GET", "http://127.0.0.1:9/prohibido", h, "", 500)
"#,
            puerto = puerto
        );
        let (wasm_den, caps_den) =
            compilar_fuente(&codigo_denegado).expect("debe compilar caso denegado");
        let err = ejecutor::ejecutar_wasm_capturado(&wasm_den, &caps_den, vec![], "")
            .expect_err("http_peticion fuera de pide red debe fallar por sandbox");
        assert!(err.contains("permiso denegado"), "error: {}", err);
    }
    #[test]
    fn test_v45_firma_automatica_construir_y_ci() {
        let dir = std::env::temp_dir().join(format!(
            "lux_v45_firma_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let id = luxnet::IdentidadLux::generar().unwrap();
        let ruta_key = dir.join("ci_signing.key");
        id.guardar_en_archivo(&ruta_key).unwrap();

        fs::write(
            dir.join("main.lux"),
            "pide consola\nmuestra \"hola-firmado\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("lux.toml"),
            r#"
[proyecto]
nombre = "app-sellada"
version = "1.0.0"
entrada = "main.lux"
salida = "dist/app.wasm"

[seguridad]
firmar = true
clave_firma = "ci_signing.key"
autor_firma = "CARC3LT-V45"
requerir_sello = true
"#,
        )
        .unwrap();

        ejecutar_cli_construir_en(&[], &dir).expect("lux construir debe firmar automáticamente");
        let wasm_firmado = fs::read(dir.join("dist/app.wasm")).unwrap();
        match sello::verificar_wasm(&wasm_firmado, Some(id.clave_publica())).unwrap() {
            sello::EstadoSello::Valido(info) => {
                assert_eq!(info.autor, "CARC3LT-V45");
            }
            sello::EstadoSello::SinSello => panic!("el .wasm construido debió tener lux.sello"),
        }

        ejecutar_cli_construir_en(&["--sin-firma".to_string()], &dir)
            .expect("lux construir --sin-firma debe funcionar");
        let wasm_sin = fs::read(dir.join("dist/app.wasm")).unwrap();
        assert!(matches!(
            sello::verificar_wasm(&wasm_sin, None).unwrap(),
            sello::EstadoSello::SinSello
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v471_auditor_capsula_y_ejecutor_rechazan_wasm_sintetico_manipulado() {
        use std::borrow::Cow;
        use wasm_encoder::{
            CodeSection, CustomSection, EntityType, ExportKind, ExportSection, Function,
            FunctionSection, ImportSection, Instruction, MemorySection, MemoryType,
            Module as WasmEnc, TypeSection, ValType,
        };

        let construir_wasm =
            |mod_imp: &str, nom_imp: &str, params: &[ValType], permisos: Option<&str>| -> Vec<u8> {
                let mut modulo = WasmEnc::new();
                let mut tipos = TypeSection::new();
                tipos.ty().function(params.iter().copied(), [ValType::I32]);
                tipos.ty().function([], []);
                modulo.section(&tipos);

                let mut imps = ImportSection::new();
                imps.import(mod_imp, nom_imp, EntityType::Function(0));
                modulo.section(&imps);

                let mut funcs = FunctionSection::new();
                funcs.function(1);
                modulo.section(&funcs);

                let mut mem = MemorySection::new();
                mem.memory(MemoryType {
                    minimum: 1,
                    maximum: None,
                    memory64: false,
                    shared: false,
                    page_size_log2: None,
                });
                modulo.section(&mem);

                let mut exps = ExportSection::new();
                exps.export("_start", ExportKind::Func, 1);
                exps.export("memory", ExportKind::Memory, 0);
                modulo.section(&exps);

                let mut cod = CodeSection::new();
                let mut f = Function::new([]);
                f.instruction(&Instruction::End);
                cod.function(&f);
                modulo.section(&cod);

                if let Some(p) = permisos {
                    modulo.section(&CustomSection {
                        name: Cow::Borrowed("lux.permisos"),
                        data: Cow::Borrowed(p.as_bytes()),
                    });
                }
                modulo.finish()
            };

        let dir = env::temp_dir().join(format!("lux_v471_adv_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Caso A: importa lux.leer_archivo pero miente declarando solo lux.permisos = "consola"
        let bytes_mentiroso =
            construir_wasm("lux", "leer_archivo", &[ValType::I32], Some("consola"));
        let ruta_mentiroso = dir.join("mentiroso.wasm");
        fs::write(&ruta_mentiroso, &bytes_mentiroso).unwrap();

        let rep = inspeccionar_wasm(&bytes_mentiroso).expect("inspector devuelve reporte");
        assert!(
            !rep.inconsistencias_permisos.is_empty(),
            "debe detectar inconsistencia entre imports reales y lux.permisos"
        );
        let ruta_str = ruta_mentiroso.to_string_lossy().to_string();
        assert!(
            auditar_archivo(&ruta_str, false).is_err(),
            "auditar_archivo texto debe rechazar .wasm manipulado"
        );
        assert!(
            auditar_archivo(&ruta_str, true).is_err(),
            "auditar_archivo --json debe rechazar .wasm manipulado"
        );
        assert!(
            capsula::auditar_capsula_wasm(&bytes_mentiroso).is_err(),
            "auditar_capsula_wasm debe rechazar .wasm manipulado"
        );

        let polit = PoliticaFirmaWasm {
            exigir_firma: false,
            clave_publica: None,
        };
        let err_ej = ejecutar_binario_desde_bytes(
            bytes_mentiroso,
            &ruta_str,
            Vec::new(),
            ejecutor::LimitesEjecucion::default(),
            &polit,
            None,
            None,
            None,
            None,
            true,
        )
        .expect_err("ejecutor CLI debe rechazar .wasm manipulado");
        assert!(
            err_ej.contains("manipulación") || err_ej.contains("leer_archivo"),
            "{}",
            err_ej
        );

        // Caso B: importa lux.ejecutar_comando sin sección lux.permisos alguna
        let bytes_sin_perms = construir_wasm(
            "lux",
            "ejecutar_comando",
            &[ValType::I32, ValType::I32],
            None,
        );
        let ruta_sin = dir.join("sin_permisos.wasm");
        fs::write(&ruta_sin, &bytes_sin_perms).unwrap();
        let ruta_sin_str = ruta_sin.to_string_lossy().to_string();
        assert!(auditar_archivo(&ruta_sin_str, false).is_err());
        assert!(ejecutar_binario_desde_bytes(
            bytes_sin_perms,
            &ruta_sin_str,
            Vec::new(),
            ejecutor::LimitesEjecucion::default(),
            &polit,
            None,
            None,
            None,
            None,
            true,
        )
        .is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
