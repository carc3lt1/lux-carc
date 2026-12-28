use crate::{
    ast, caja_negra, compilar_desde_archivo, compresion, ejecutor, empaquetar, enjambre,
    formateador, inspeccionar_wasm, permisos_a_capacidades, sanar,
};
use std::env;
use std::fs;

#[allow(dead_code)]
pub(crate) fn ejecutar_cli_empaquetar_autonomo(
    archivo: Option<String>,
    salida_opt: Option<String>,
) -> Result<(), String> {
    ejecutar_cli_empaquetar_autonomo_con_opciones(
        archivo,
        salida_opt,
        false,
        compresion::NIVEL_ZSTD_DEFECTO,
    )
}

pub(crate) fn ejecutar_cli_empaquetar_autonomo_con_opciones(
    archivo: Option<String>,
    salida_opt: Option<String>,
    usar_zstd: bool,
    nivel_zstd: i32,
) -> Result<(), String> {
    let ruta_str = archivo.ok_or_else(|| {
        "Falta el archivo fuente .lux, .wasm o .lxz. Uso: lux empaquetar <archivo.lux|.wasm|.lxz> [-o <salida>] [--zstd] [--nivel <1-19>]"
            .to_string()
    })?;
    let ruta_entrada = std::path::Path::new(&ruta_str);
    let es_binario = ruta_entrada
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("wasm") || e.eq_ignore_ascii_case("lxz"));

    let (wasm_bytes, caps) = if es_binario {
        let raw =
            fs::read(ruta_entrada).map_err(|e| format!("No se pudo leer '{}': {}", ruta_str, e))?;
        let bytes = if compresion::es_lxz1(&raw) {
            compresion::descomprimir_wasm_si_lxz1(&raw)?
        } else {
            raw
        };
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

    if usar_zstd {
        let (total, stats) = empaquetar::empaquetar_ejecutable_comprimido(
            &exe_actual,
            &wasm_bytes,
            &caps,
            &ruta_salida,
            nivel_zstd,
        )?;
        println!(
            "¡Listo! Binario autónomo generado en {} ({} bytes | WASM Zstd LXZ1: {} -> {} bytes, ahorro {:.1}% | Permisos: {})",
            ruta_salida.display(),
            total,
            stats.bytes_originales,
            stats.bytes_comprimidos,
            stats.ahorro_porcentaje,
            caps.serializar_permisos()
        );
    } else {
        let total =
            empaquetar::empaquetar_ejecutable(&exe_actual, &wasm_bytes, &caps, &ruta_salida)?;
        println!(
            "¡Listo! Binario autónomo generado en {} ({} bytes | WASM: {} bytes | Permisos: {})",
            ruta_salida.display(),
            total,
            wasm_bytes.len(),
            caps.serializar_permisos()
        );
    }
    Ok(())
}

pub(crate) fn formatear_ruta(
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

pub(crate) fn sanar_archivo(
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

pub(crate) fn iniciar_nodo_enjambre(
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
