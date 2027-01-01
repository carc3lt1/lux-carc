mod ast;
mod bd;
mod boveda;
mod boveda_remota;
mod cache;
mod caja_negra;
mod capsula;
mod cargador;
mod cli;
mod codegen;
mod colas;
mod compresion;
mod cripto;
mod cronos;
mod diagnostico;
#[cfg(feature = "diccionario")]
mod diccionario;
mod docker;
mod ebpf;
mod edge;
mod ejecutor;
mod empaquetar;
mod enjambre;
mod enrutador;
mod espectro;
mod firewall;
mod formateador;
#[cfg(test)]
mod fuzz_parsers;
mod herramientas;
mod kernel;
mod kernel_c;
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
mod sello;
mod servicio;
mod sidecar;
mod verificador;
mod vigilar;
mod vnc;
mod workers;

use cli::boveda::*;
use cli::cronos::*;
use cli::herramientas::*;
use cli::inspeccion::*;
use cli::luxnet::*;
use cli::proyecto::*;

use std::env;
use std::fs;
use std::process;

#[cfg(all(feature = "mimalloc", not(target_arch = "wasm32")))]
#[global_allocator]
static GLOBAL_ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
        Some("ebpf") => cli::ebpf::ejecutar(&args[2..]),
        Some("kernel-c") => cli::kernel_c::ejecutar(&args[2..]),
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
            let mut usar_zstd = false;
            let mut nivel_zstd = compresion::NIVEL_ZSTD_DEFECTO;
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
                    "--zstd" => {
                        usar_zstd = true;
                        i += 1;
                    }
                    "--nivel" => {
                        let val = args
                            .get(i + 1)
                            .ok_or("Falta el nivel de compresión Zstd (1-19) tras --nivel")?;
                        let n: i32 = val
                            .parse()
                            .map_err(|_| format!("Nivel Zstd inválido en --nivel: '{}'", val))?;
                        if !(1..=compresion::NIVEL_ZSTD_MAX).contains(&n) {
                            return Err(format!(
                                "Nivel Zstd fuera de rango en --nivel: {} (usa 1..={})",
                                n,
                                compresion::NIVEL_ZSTD_MAX
                            ));
                        }
                        nivel_zstd = n;
                        usar_zstd = true;
                        i += 2;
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
                        println!("  lux empaquetar <archivo.lux|.wasm|.lxz> [-o <salida>] [--zstd] [--nivel <1-19>]");
                        println!("    Empaqueta un programa en un binario nativo autónomo con verificación SHA-256 (y compresión Zstd opcional).");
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
                return ejecutar_cli_empaquetar_autonomo_con_opciones(
                    archivo, dir_salida, usar_zstd, nivel_zstd,
                );
            }
            if usar_zstd {
                return Err(
                    "Las opciones --zstd/--nivel en 'lux empaquetar' solo aplican a binarios autónomos (sin --docker)"
                        .to_string(),
                );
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
                "Indica un archivo .lux, .wasm, .lxz o .luxb para auditar (ej: lux auditar programa.lux --json)",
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
            } else if compresion::es_lxz1(&bytes) {
                cli::inspeccion::inspeccionar_lxz1_texto(&ruta, &bytes)
            } else if ruta.ends_with(".lxz") {
                Err(format!(
                    "El archivo '{}' no tiene cabecera válida de contenedor LXZ1",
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
           lux construir [--manifiesto <ruta>] [--perfil <nombre>] [--salida <ruta>] [--target <wasm|edge>] [--verificar] [--zstd|--aot] [--nivel <1-19>] [--firmar|--sin-firma] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave <ruta>] [--autor <texto>]\n\
                                                      Compila, valida y opcionalmente comprime/precompila AOT (LXZ1 .lxz), firma (.wasm) o blinda (.luxb) según lux.toml\n\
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
           lux ejecutar [--turbo] [--manifiesto <ruta>] [--perfil <nombre>] [--max-memoria MB] [--max-pasos N] [--exigir-firma] [--clave-publica <@hex|ruta>] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>|--llave-remota <h:p> --servidor-pub <@hex|ruta> [--identidad-nodo <key>] [--relay-boveda <h:p>]] [archivo.lux|.wasm|.lxz|.luxb] [args...]\n\
                                                      Ejecuta en sandbox WASM (wasmi, Cranelift JIT con --turbo o AOT LXZ1 .lxz automático; archivo o lux.toml)\n\
           lux correr [opciones] [archivo] [args...]  Alias de 'lux ejecutar'\n\
           lux auditar <archivo.lux|.wasm|.lxz|.luxb> [--json]\n\
                                                      Audita permisos, riesgo y firma sin descifrar ni ejecutar\n\
           lux probar [ruta] [--json] [--filtro txt]  Ejecuta pruebas en sandbox y funciones prueba_*()\n\
           lux compilar <archivo.lux> [salida] [-o <salida>] [--target <wasm|edge>] [--firmar] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave ruta] [--autor texto]\n\
                                                      Compila a WebAssembly nativo (.wasm), edge ESM (.wasm + .mjs) o bóveda (.luxb)\n\
           lux empaquetar <archivo.lux|.wasm> [-o <salida>]\n\
                                                      Empaqueta un programa en ejecutable nativo autónomo (LUXPACK1)\n\
           lux firmar <archivo.wasm|.lxz> [--clave ruta] [--autor texto] [--salida ruta]\n\
                                                      Firma criptográficamente un .wasm o .lxz con Ed25519 (lux.sello / LXZ1)\n\
           lux verificar <archivo.wasm|.lxz|.luxb> [--clave-publica <@hex|hex|ruta>]\n\
                                                      Verifica sello Ed25519 e integridad SHA-256 sin descifrar\n\
           lux web <archivo.lux>                      Compila y genera index.html autocontenido\n\
           lux inspeccionar <archivo.wasm|.lxz|.luxb> Audita permisos, imports/exports o cabecera LXZ1/.luxb\n\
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

#[cfg(test)]
#[path = "cli/tests.rs"]
mod tests;

#[cfg(test)]
mod tests_asignador {
    use crate::compilar_fuente;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn test_asignador_compilacion_concurrente_y_stress() {
        let nombre_alloc = if cfg!(feature = "mimalloc") {
            "mimalloc"
        } else {
            "sistema"
        };
        let fuente = r#"
pide consola
funcion acumular(n: entero) -> entero {
    sea total = 0
    para i en 1..=n {
        total += (i * 7 + 3) % 97
    }
    retorna total
}
sea a = acumular(40)
sea b = acumular(80)
muestra a + b
"#;

        let inicio = Instant::now();
        let mut hilos = Vec::new();
        for _ in 0..4 {
            let codigo = fuente.to_string();
            hilos.push(thread::spawn(move || {
                let mut bytes_totales = 0usize;
                for _ in 0..30 {
                    let (wasm, caps) =
                        compilar_fuente(&codigo).expect("debe compilar en hilo concurrente");
                    assert!(wasm.len() >= 8 && &wasm[0..4] == b"\0asm");
                    assert!(caps.consola);
                    bytes_totales += wasm.len();
                }
                bytes_totales
            }));
        }
        let total_bytes: usize = hilos
            .into_iter()
            .map(|h| h.join().expect("hilo no debe fallar ni corromper TLS"))
            .sum();
        let dt = inicio.elapsed();
        println!(
            "[Asignador: {}] 120 compilaciones (4 hilos) en {:.2}ms ({} bytes WASM generados)",
            nombre_alloc,
            dt.as_secs_f64() * 1000.0,
            total_bytes
        );
        assert!(total_bytes > 0);
    }
}
