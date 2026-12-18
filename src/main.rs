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
mod cli;
mod workers;

use cli::boveda::*;
use cli::cronos::*;
use cli::herramientas::*;
use cli::luxnet::*;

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

#[cfg(test)]
#[path = "cli/tests.rs"]
mod tests;
