use crate::cli::boveda::{
    escribir_archivo_atomico, fuente_credencial_manifiesto, modo_boveda_str, resolver_ruta_cli_en,
    sellar_wasm_a_boveda_cli, validar_sello_antes_de_cargar_wasm, PoliticaFirmaWasm,
    SelectorCredencialCli,
};
use crate::cli::inspeccion::{inspeccionar_wasm, permisos_a_capacidades};
use crate::cli::luxnet::{env_firmar_activo, firmar_wasm_automatico};
use crate::{
    boveda, codegen, compilar_desde_archivo, compilar_desde_archivo_con_dependencias, ejecutor,
    emitir_puente_edge_si_aplica, manifiesto, sello,
};
use std::fs;

#[allow(clippy::too_many_arguments)]
pub(crate) fn ejecutar_binario_desde_bytes(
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

pub(crate) fn ejecutar_archivo_con_politica(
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

pub(crate) fn destino_salida_construir(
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

pub(crate) fn ejecutar_cli_construir(args: &[String]) -> Result<(), String> {
    ejecutar_cli_construir_en(args, std::path::Path::new("."))
}

pub(crate) fn ejecutar_cli_construir_en(
    args: &[String],
    dir_actual: &std::path::Path,
) -> Result<(), String> {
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

pub(crate) fn necesita_recompilar_manifiesto(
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

pub(crate) fn ejecutar_cli_ejecutar_en(
    args: &[String],
    dir_actual: &std::path::Path,
) -> Result<(), String> {
    let _ = ejecutar_cli_ejecutar_capturado_en(args, dir_actual, false)?;
    Ok(())
}

pub(crate) fn ejecutar_cli_ejecutar_capturado_en(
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
