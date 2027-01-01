use crate::cli::boveda::{
    escribir_archivo_atomico, fuente_credencial_manifiesto, modo_boveda_str, resolver_ruta_cli_en,
    sellar_wasm_a_boveda_cli, validar_sello_antes_de_cargar_wasm, PoliticaFirmaWasm,
    SelectorCredencialCli,
};
use crate::cli::inspeccion::{inspeccionar_wasm, permisos_a_capacidades};
use crate::cli::luxnet::{env_firmar_activo, firmar_wasm_automatico};
use crate::{
    boveda, codegen, compilar_desde_archivo, compilar_desde_archivo_con_dependencias, compresion,
    ejecutor, emitir_puente_edge_si_aplica, manifiesto, sello,
};
use std::fs;

fn es_ruta_binario_ejecutable(ruta: &str) -> bool {
    ruta.ends_with(".wasm") || ruta.ends_with(".luxb") || ruta.ends_with(".lxz")
}

fn parsear_nivel_zstd_cli(val: &str) -> Result<i32, String> {
    let n: i32 = val
        .parse()
        .map_err(|_| format!("Nivel Zstd inválido tras --nivel: '{}'", val))?;
    if !(1..=compresion::NIVEL_ZSTD_MAX).contains(&n) {
        return Err(format!(
            "Nivel Zstd fuera de rango en --nivel: {} (usa 1..={})",
            n,
            compresion::NIVEL_ZSTD_MAX
        ));
    }
    Ok(n)
}

fn ejecutar_wasm_segun_motor(
    wasm_bytes: &[u8],
    caps: &crate::ast::Capacidades,
    prog_args: Vec<String>,
    cfg_exec: ejecutor::ConfigEjecucion,
    capturar: bool,
    usar_turbo: bool,
) -> Result<String, String> {
    if usar_turbo {
        #[cfg(feature = "turbo")]
        {
            if capturar {
                return ejecutor::turbo::ejecutar_turbo_capturado_con_config(
                    wasm_bytes, caps, prog_args, cfg_exec,
                );
            } else {
                ejecutor::turbo::ejecutar_turbo_con_config(wasm_bytes, caps, prog_args, cfg_exec)?;
                return Ok(String::new());
            }
        }
        #[cfg(not(feature = "turbo"))]
        {
            return Err(
                "La opción '--turbo' requiere compilar Lux con el motor Cranelift (--features turbo)"
                    .to_string(),
            );
        }
    }
    if capturar {
        ejecutor::ejecutar_wasm_capturado_con_config(wasm_bytes, caps, prog_args, "", cfg_exec)
    } else {
        ejecutor::ejecutar_wasm_con_config(wasm_bytes, caps, prog_args, cfg_exec)?;
        Ok(String::new())
    }
}

#[allow(clippy::too_many_arguments)]
fn ejecutar_aot_lxz1_cli(
    bytes: &[u8],
    ruta_display: &str,
    prog_args: Vec<String>,
    cfg_exec: ejecutor::ConfigEjecucion,
    politica: &PoliticaFirmaWasm,
    permisos_permitidos: Option<&[String]>,
    permisos_bloqueados: Option<&[String]>,
    capturar: bool,
) -> Result<String, String> {
    crate::cli::boveda::validar_sello_antes_de_cargar_lxz1(bytes, politica, ruta_display)?;
    #[cfg(feature = "turbo")]
    {
        let caps = ejecutor::turbo::inspeccionar_aot_lxz1(bytes)?;
        manifiesto::validar_politica_permisos_completa(
            &caps,
            permisos_permitidos,
            permisos_bloqueados,
        )?;
        if capturar {
            ejecutor::turbo::ejecutar_turbo_capturado_con_config(bytes, &caps, prog_args, cfg_exec)
        } else {
            ejecutor::turbo::ejecutar_turbo_con_config(bytes, &caps, prog_args, cfg_exec)?;
            Ok(String::new())
        }
    }
    #[cfg(not(feature = "turbo"))]
    {
        let _ = (
            bytes,
            prog_args,
            cfg_exec,
            permisos_permitidos,
            permisos_bloqueados,
            capturar,
        );
        Err(format!(
            "El artefacto '{}' contiene código máquina Cranelift AOT (LXZ1) y requiere compilar Lux con '--features turbo'",
            ruta_display
        ))
    }
}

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
    ejecutar_binario_desde_bytes_con_motor(
        bytes,
        ruta_display,
        prog_args,
        limites,
        politica,
        permisos_permitidos,
        permisos_bloqueados,
        fuente_cred,
        entorno,
        capturar,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ejecutar_binario_desde_bytes_con_motor(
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
    usar_turbo: bool,
) -> Result<String, String> {
    if boveda::es_boveda_lux(&bytes) {
        if usar_turbo {
            return Err(
                "La opción '--turbo' no soporta todavía bóvedas blindadas (.luxb); ejecuta sin '--turbo'"
                    .to_string(),
            );
        }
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
    } else if compresion::es_lxz1(&bytes) {
        let cab = compresion::leer_cabecera_lxz1(&bytes)?;
        match cab.tipo {
            compresion::TipoPayloadLxz::AotCranelift => {
                let cfg_exec = ejecutor::ConfigEjecucion {
                    limites,
                    entorno: entorno.unwrap_or_default(),
                };
                ejecutar_aot_lxz1_cli(
                    &bytes,
                    ruta_display,
                    prog_args,
                    cfg_exec,
                    politica,
                    permisos_permitidos,
                    permisos_bloqueados,
                    capturar,
                )
            }
            compresion::TipoPayloadLxz::Wasm => {
                let sello_lxz =
                    crate::sello::verificar_lxz1(&bytes, politica.clave_publica.as_ref())?;
                let wasm_bytes = compresion::descomprimir_wasm_si_lxz1(&bytes)?;
                let sello_wasm =
                    crate::sello::verificar_wasm(&wasm_bytes, politica.clave_publica.as_ref())?;
                if politica.requiere_firma()
                    && matches!(sello_lxz, crate::sello::EstadoSello::SinSello)
                    && matches!(sello_wasm, crate::sello::EstadoSello::SinSello)
                {
                    return Err(format!(
                        "Ejecución bloqueada: '{}' no tiene firma criptográfica Ed25519 (ni sello LXZ1 ni sección '{}' presentes)",
                        ruta_display,
                        crate::sello::SECCION_SELLO
                    ));
                }
                let rep = inspeccionar_wasm(&wasm_bytes)?;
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
                ejecutar_wasm_segun_motor(
                    &wasm_bytes,
                    &caps,
                    prog_args,
                    cfg_exec,
                    capturar,
                    usar_turbo,
                )
            }
            compresion::TipoPayloadLxz::Generico => Err(format!(
                "El archivo LXZ1 '{}' es de tipo Generico y no es ejecutable",
                ruta_display
            )),
        }
    } else {
        if ruta_display.ends_with(".luxb") {
            return Err(format!(
                "El archivo '{}' no tiene cabecera válida de bóveda .luxb",
                ruta_display
            ));
        }
        if ruta_display.ends_with(".lxz") {
            return Err(format!(
                "El archivo '{}' no tiene cabecera válida de contenedor LXZ1",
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
        ejecutar_wasm_segun_motor(&bytes, &caps, prog_args, cfg_exec, capturar, usar_turbo)
    }
}

pub(crate) fn ejecutar_archivo_con_politica(
    entrada: &str,
    prog_args: Vec<String>,
    limites: ejecutor::LimitesEjecucion,
    politica: &PoliticaFirmaWasm,
) -> Result<(), String> {
    if es_ruta_binario_ejecutable(entrada) {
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
    let mut usar_zstd = false;
    let mut usar_aot = false;
    let mut nivel_zstd = compresion::NIVEL_ZSTD_DEFECTO;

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
            "--zstd" => {
                usar_zstd = true;
                i += 1;
            }
            "--aot" => {
                usar_aot = true;
                i += 1;
            }
            "--nivel" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el nivel de compresión Zstd (1-19) tras --nivel")?;
                nivel_zstd = parsear_nivel_zstd_cli(val)?;
                if !usar_aot {
                    usar_zstd = true;
                }
                i += 2;
            }
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux construir [--manifiesto <ruta>] [--perfil <nombre>] [--salida <ruta>] [--target <wasm|edge>] [--zstd] [--aot] [--nivel <1-19>] [--verificar] [--firmar|--sin-firma] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave <ruta>] [--autor <texto>]"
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

    let salida_cli_explicita = salida_cli.is_some();
    let salida_cli_path = salida_cli.map(|s| resolver_ruta_cli_en(&s, dir_actual));
    let mut destino = destino_salida_construir(&cfg, debe_blindar, salida_cli_path);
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
    if (usar_zstd || usar_aot) && debe_generar_boveda {
        return Err(
            "Las opciones --zstd y --aot son incompatibles con construcción blindada (.luxb)"
                .to_string(),
        );
    }
    if (usar_zstd || usar_aot) && target_efectivo == codegen::TargetCompilacion::Edge {
        return Err(
            "Las opciones --zstd y --aot requieren target = \"wasm\" (incompatibles con target 'edge')"
                .to_string(),
        );
    }
    if usar_aot && cfg!(not(feature = "turbo")) {
        return Err(
            "La opción '--aot' requiere compilar Lux con el motor Cranelift (--features turbo)"
                .to_string(),
        );
    }
    if (usar_zstd || usar_aot)
        && !salida_cli_explicita
        && !destino.to_string_lossy().ends_with(".lxz")
    {
        destino = destino.with_extension("lxz");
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

    if usar_aot {
        #[cfg(feature = "turbo")]
        {
            let (mut aot_lxz1, mut stats) = ejecutor::turbo::precompilar_aot_lxz1_con_caps(
                &wasm_bytes,
                &caps,
                ejecutor::LimitesEjecucion::desde_entorno(),
                nivel_zstd,
            )?;
            let info_sello_aot = if debe_firmar {
                let (firmado, id_firmante, autor_txt) = crate::cli::luxnet::firmar_lxz1_automatico(
                    &aot_lxz1,
                    clave_efectiva.as_deref(),
                    autor_efectivo.as_deref(),
                )?;
                stats = compresion::EstadisticasCompresion::calcular(
                    stats.bytes_originales,
                    firmado.len(),
                );
                aot_lxz1 = firmado;
                Some((id_firmante, autor_txt))
            } else {
                None
            };
            fs::write(&destino, &aot_lxz1)
                .map_err(|e| format!("No se pudo escribir '{}': {}", destino.display(), e))?;
            println!(
                "[Construir] {} v{} (perfil: {}) -> {} (Cranelift AOT+Zstd: {} -> {} bytes, ahorro {:.1}%) | Permisos: {}",
                cfg.nombre,
                cfg.version,
                etiqueta_perfil,
                destino.display(),
                stats.bytes_originales,
                stats.bytes_comprimidos,
                stats.ahorro_porcentaje,
                resumen_permisos
            );
            if let Some((id_firmante, autor_txt)) = info_sello_aot {
                println!(
                    "Sello Ed25519 (LXZ1) aplicado: autor='{}' | firmante={}",
                    autor_txt, id_firmante
                );
            }
            return Ok(());
        }
        #[cfg(not(feature = "turbo"))]
        {
            return Err(
                "La opción '--aot' requiere compilar Lux con el motor Cranelift (--features turbo)"
                    .to_string(),
            );
        }
    }

    if usar_zstd {
        let mut comprimido =
            compresion::comprimir_lxz1(&wasm_bytes, compresion::TipoPayloadLxz::Wasm, nivel_zstd)?;
        if debe_firmar {
            let (firmado, _, _) = crate::cli::luxnet::firmar_lxz1_automatico(
                &comprimido,
                clave_efectiva.as_deref(),
                autor_efectivo.as_deref(),
            )?;
            comprimido = firmado;
        }
        let stats =
            compresion::EstadisticasCompresion::calcular(wasm_bytes.len(), comprimido.len());
        fs::write(&destino, &comprimido)
            .map_err(|e| format!("No se pudo escribir '{}': {}", destino.display(), e))?;
        println!(
            "[Construir] {} v{} (perfil: {}) -> {} (Zstd LXZ1: {} -> {} bytes, ahorro {:.1}%) | Permisos: {}",
            cfg.nombre,
            cfg.version,
            etiqueta_perfil,
            destino.display(),
            stats.bytes_originales,
            stats.bytes_comprimidos,
            stats.ahorro_porcentaje,
            resumen_permisos
        );
        if let Some((id_firmante, autor_txt)) = info_firma {
            println!(
                "Sello Ed25519 (lux.sello + LXZ1) aplicado: autor='{}' | firmante={}",
                autor_txt, id_firmante
            );
        }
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
    let mut usar_turbo = false;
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
            "--turbo" => {
                usar_turbo = true;
                i += 1;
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

    if usar_turbo && cfg!(not(feature = "turbo")) {
        return Err(
            "La opción '--turbo' requiere compilar Lux con el motor Cranelift (--features turbo)"
                .to_string(),
        );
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
            if es_ruta_binario_ejecutable(archivo) {
                let bytes = fs::read(archivo)
                    .map_err(|e| format!("No se pudo leer '{}': {}", archivo, e))?;
                return ejecutar_binario_desde_bytes_con_motor(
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
                    usar_turbo,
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
                return ejecutar_wasm_segun_motor(
                    &wasm_bytes,
                    &caps,
                    prog_args,
                    cfg_exec,
                    capturar,
                    usar_turbo,
                );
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
                return ejecutar_wasm_segun_motor(
                    &bytes, &caps, prog_args, cfg_exec, capturar, usar_turbo,
                );
            }
        } else {
            let bytes = fs::read(&salida_objetivo)
                .map_err(|e| format!("No se pudo leer '{}': {}", salida_objetivo.display(), e))?;
            return ejecutar_binario_desde_bytes_con_motor(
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
                usar_turbo,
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

    if es_ruta_binario_ejecutable(&entrada) {
        let bytes =
            fs::read(&entrada).map_err(|e| format!("No se pudo leer '{}': {}", entrada, e))?;
        return ejecutar_binario_desde_bytes_con_motor(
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
            usar_turbo,
        );
    }

    if usar_turbo || capturar {
        let (wasm_bytes, caps) = compilar_desde_archivo(&entrada)?;
        if politica.requiere_firma() {
            validar_sello_antes_de_cargar_wasm(&wasm_bytes, &politica, &entrada)?;
        }
        let cfg_exec = ejecutor::ConfigEjecucion {
            limites,
            entorno: std::collections::BTreeMap::new(),
        };
        ejecutar_wasm_segun_motor(
            &wasm_bytes,
            &caps,
            prog_args,
            cfg_exec,
            capturar,
            usar_turbo,
        )
    } else {
        ejecutar_archivo_con_politica(&entrada, prog_args, limites, &politica)?;
        Ok(String::new())
    }
}

#[cfg(test)]
mod tests_modulo3_cli {
    use super::*;
    use std::path::PathBuf;

    fn dir_temporal(etiqueta: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lux_m3_{}_{}", etiqueta, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        dir
    }

    #[test]
    fn test_cli_construir_zstd_y_ejecutar_lxz_transparente() {
        let dir = dir_temporal("zstd");
        fs::write(
            dir.join("lux.toml"),
            "[proyecto]\nnombre = \"demo_zstd\"\nversion = \"0.1.0\"\nentrada = \"src/main.lux\"\nsalida = \"dist/app.wasm\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("src/main.lux"),
            "pide consola\nsea s = 0\npara i en 1..=25 { s += i }\nmuestra s\n",
        )
        .unwrap();

        let args_build = vec!["--zstd".to_string(), "--nivel".to_string(), "6".to_string()];
        ejecutar_cli_construir_en(&args_build, &dir).expect("lux construir --zstd debe funcionar");

        let salida_lxz = dir.join("dist/app.lxz");
        assert!(salida_lxz.is_file(), "debe emitir dist/app.lxz");
        let bytes = fs::read(&salida_lxz).unwrap();
        assert!(compresion::es_lxz1(&bytes), "debe tener cabecera LXZ1");

        let out = ejecutar_cli_ejecutar_capturado_en(
            &[salida_lxz.to_string_lossy().into_owned()],
            &dir,
            true,
        )
        .expect("lux ejecutar dist/app.lxz debe descomprimir y ejecutar");
        assert_eq!(out.trim(), "325");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(feature = "turbo"))]
    #[test]
    fn test_cli_sin_feature_turbo_informa_claramente() {
        let dir = dir_temporal("sin_turbo");
        fs::write(
            dir.join("lux.toml"),
            "[proyecto]\nnombre = \"demo\"\nversion = \"0.1.0\"\nentrada = \"src/main.lux\"\nsalida = \"dist/app.wasm\"\n",
        )
        .unwrap();
        fs::write(dir.join("src/main.lux"), "pide consola\nmuestra 42\n").unwrap();

        let err_aot = ejecutar_cli_construir_en(&["--aot".to_string()], &dir).unwrap_err();
        assert!(err_aot.contains("--features turbo"), "{}", err_aot);

        let err_run = ejecutar_cli_ejecutar_capturado_en(
            &[
                "--turbo".to_string(),
                dir.join("src/main.lux").to_string_lossy().into_owned(),
            ],
            &dir,
            true,
        )
        .unwrap_err();
        assert!(err_run.contains("--features turbo"), "{}", err_run);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "turbo")]
    #[test]
    fn test_cli_construir_aot_y_ejecutar_turbo_e2e_y_politica() {
        let dir = dir_temporal("aot_turbo");
        fs::write(
            dir.join("lux.toml"),
            "[proyecto]\nnombre = \"demo_aot\"\nversion = \"0.1.0\"\nentrada = \"src/main.lux\"\nsalida = \"dist/app.wasm\"\n",
        )
        .unwrap();
        let ruta_src = dir.join("src/main.lux");
        fs::write(
            &ruta_src,
            "pide consola\nsea s = 0\npara i en 1..=100 { s += i }\nmuestra s\n",
        )
        .unwrap();

        // 1. Ejecutar fuente directo con --turbo (Cranelift JIT)
        let out_jit = ejecutar_cli_ejecutar_capturado_en(
            &[
                "--turbo".to_string(),
                ruta_src.to_string_lossy().into_owned(),
            ],
            &dir,
            true,
        )
        .expect("lux ejecutar --turbo debe correr en Cranelift JIT");
        assert_eq!(out_jit.trim(), "5050");

        // 2. Precompilar con --aot -> dist/app.lxz (Cranelift AOT + Zstd)
        ejecutar_cli_construir_en(&["--aot".to_string()], &dir)
            .expect("lux construir --aot debe generar .lxz");
        let salida_aot = dir.join("dist/app.lxz");
        assert!(salida_aot.is_file());
        let cab = compresion::leer_cabecera_lxz1(&fs::read(&salida_aot).unwrap()).unwrap();
        assert_eq!(cab.tipo, compresion::TipoPayloadLxz::AotCranelift);

        // 3. Ejecutar el artefacto AOT+Zstd
        let out_aot = ejecutar_cli_ejecutar_capturado_en(
            &[salida_aot.to_string_lossy().into_owned()],
            &dir,
            true,
        )
        .expect("lux ejecutar dist/app.lxz debe ejecutar AOT+Zstd");
        assert_eq!(out_aot.trim(), "5050");

        // 4. Verificar que la política de permisos en lux.toml bloquea el AOT si consola está prohibida
        fs::write(
            dir.join("lux.toml"),
            "[proyecto]\nnombre = \"demo_aot\"\nversion = \"0.1.0\"\nentrada = \"src/main.lux\"\nsalida = \"dist/app.wasm\"\n[seguridad]\npermisos_bloqueados = [\"consola\"]\n",
        )
        .unwrap();
        let err_pol = ejecutar_cli_ejecutar_capturado_en(
            &[
                "--manifiesto".to_string(),
                dir.join("lux.toml").to_string_lossy().into_owned(),
                salida_aot.to_string_lossy().into_owned(),
            ],
            &dir,
            true,
        )
        .unwrap_err();
        assert!(
            err_pol.contains("consola") || err_pol.contains("bloquead"),
            "{}",
            err_pol
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
