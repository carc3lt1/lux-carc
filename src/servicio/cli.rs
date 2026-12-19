use super::estado::{
    dir_estado_desde_raiz, enviar_comando_control, leer_estado, serializar_estado_json,
};
use super::logs::{leer_ultimas_lineas, seguir_logs};
use super::supervisor::{detener_control, ejecutar_supervisor, iniciar_segundo_plano};
use super::*;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn resolver_manifiesto_cli(manifiesto_cli: Option<&str>) -> Result<PathBuf, String> {
    match manifiesto_cli {
        Some(r) => {
            let p = PathBuf::from(r);
            if p.is_file() {
                Ok(p)
            } else {
                Err(format!("No se encontró el archivo de manifiesto '{}'", r))
            }
        }
        None => manifiesto::buscar_manifiesto(Path::new(".")).ok_or_else(|| {
            "No se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)"
                .to_string()
        }),
    }
}

pub(super) fn resolver_dir_estado_cli(
    manifiesto_cli: Option<&str>,
    dir_estado_cli: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(d) = dir_estado_cli {
        return Ok(PathBuf::from(d));
    }
    if let Some(m) = manifiesto_cli {
        let p = PathBuf::from(m);
        let abs = fs::canonicalize(&p).unwrap_or(p);
        return Ok(dir_estado_desde_raiz(&raiz_desde_manifiesto(&abs), None));
    }
    if let Some(m) = manifiesto::buscar_manifiesto(Path::new(".")) {
        let abs = fs::canonicalize(&m).unwrap_or(m);
        return Ok(dir_estado_desde_raiz(&raiz_desde_manifiesto(&abs), None));
    }
    let local = PathBuf::from(".lux").join("servicios");
    if local.exists() {
        return Ok(local);
    }
    Err(
        "No se encontró 'lux.toml' ni '.lux/servicios' (usa --manifiesto <ruta> o --dir-estado <ruta>)"
            .to_string(),
    )
}

pub(super) fn imprimir_tabla_estado(rep: &ReporteEstadoSupervisor) {
    let estado_sup = if rep.supervisor_activo {
        "activo"
    } else {
        "inactivo"
    };
    println!(
        "Supervisor PID: {} ({}) | Manifiesto: {}",
        rep.supervisor_pid, estado_sup, rep.manifiesto
    );
    if rep.servicios.is_empty() {
        println!("(sin servicios registrados)");
        return;
    }
    println!(
        "{:<18} {:<8} {:<19} {:<10} {:<9} {:<8} {:<14} ERROR",
        "SERVICIO", "PID", "ESTADO", "POLÍTICA", "REINICIOS", "CHEQUEO", "SALUD"
    );
    for s in &rep.servicios {
        let pid_txt = s
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".to_string());
        let err_txt = s.ultimo_error.as_deref().unwrap_or("-");
        println!(
            "{:<18} {:<8} {:<19} {:<10} {:<9} {:<8} {:<14} {}",
            s.nombre,
            pid_txt,
            s.estado,
            s.politica_reinicio,
            s.reinicios,
            s.salud_tipo,
            s.salud_estado,
            err_txt
        );
    }
}

pub(super) fn mostrar_ayuda_servicio() {
    println!(
        "Uso: lux servicio <subcomando> [opciones]\n\n\
         Subcomandos:\n\
           iniciar   [--manifiesto <ruta>] [--dir-estado <ruta>] [--solo <s1,s2>] [--segundo-plano] [--max-log-bytes N]\n\
           estado    [--manifiesto <ruta>] [--dir-estado <ruta>] [--json]\n\
           detener   [--manifiesto <ruta>] [--dir-estado <ruta>] [--servicio <nombre>]\n\
           reiniciar [--manifiesto <ruta>] [--dir-estado <ruta>] [--servicio <nombre>]\n\
           recargar  [--manifiesto <ruta>] [--dir-estado <ruta>]\n\
           logs      <nombre> [--lineas N] [--seguir | -f] [--manifiesto <ruta>] [--dir-estado <ruta>]"
    );
}

/// Punto de entrada CLI para `lux servicio ...`.
pub fn ejecutar_cli_servicio(args: &[String]) -> Result<(), String> {
    let Some(subcmd) = args.first().map(|s| s.as_str()) else {
        mostrar_ayuda_servicio();
        return Err("Falta el subcomando de 'lux servicio' (iniciar, estado, detener, reiniciar, recargar, logs)".to_string());
    };
    if matches!(subcmd, "--ayuda" | "-h" | "ayuda") {
        mostrar_ayuda_servicio();
        return Ok(());
    }

    let mut manifiesto_cli: Option<String> = None;
    let mut dir_estado_cli: Option<String> = None;
    let mut solo_servicios: Vec<String> = Vec::new();
    let mut segundo_plano = false;
    let mut servicio_obj: Option<String> = None;
    let mut en_json = false;
    let mut seguir = false;
    let mut lineas = DEFAULT_LINEAS_LOGS;
    let mut max_log_bytes = DEFAULT_MAX_LOG_BYTES;
    let mut posicionales: Vec<String> = Vec::new();

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--manifiesto" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta tras --manifiesto")?;
                manifiesto_cli = Some(val);
                i += 2;
            }
            "--dir-estado" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta tras --dir-estado")?;
                dir_estado_cli = Some(val);
                i += 2;
            }
            "--solo" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el nombre de servicio tras --solo")?;
                for parte in val.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    solo_servicios.push(parte.to_string());
                }
                i += 2;
            }
            "--segundo-plano" => {
                segundo_plano = true;
                i += 1;
            }
            "--servicio" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el nombre tras --servicio")?;
                servicio_obj = Some(val);
                i += 2;
            }
            "--json" => {
                en_json = true;
                i += 1;
            }
            "--seguir" | "-f" => {
                seguir = true;
                i += 1;
            }
            "--lineas" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el número de líneas tras --lineas")?;
                lineas = val
                    .parse()
                    .map_err(|_| format!("Valor inválido para --lineas: '{}'", val))?;
                i += 2;
            }
            "--max-log-bytes" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el tamaño en bytes tras --max-log-bytes")?;
                let bytes: u64 = val
                    .parse()
                    .map_err(|_| format!("Valor inválido para --max-log-bytes: '{}'", val))?;
                if bytes == 0 {
                    return Err("--max-log-bytes debe ser mayor que 0".to_string());
                }
                max_log_bytes = bytes;
                i += 2;
            }
            "--ayuda" | "-h" => {
                mostrar_ayuda_servicio();
                return Ok(());
            }
            arg if arg.starts_with('-') => {
                return Err(format!(
                    "Opción desconocida para 'lux servicio {}': '{}'",
                    subcmd, arg
                ));
            }
            arg => {
                posicionales.push(arg.to_string());
                i += 1;
            }
        }
    }

    match subcmd {
        "iniciar" => {
            if !posicionales.is_empty() {
                return Err(format!(
                    "Argumento inesperado en 'lux servicio iniciar': '{}'",
                    posicionales[0]
                ));
            }
            let ruta_man = resolver_manifiesto_cli(manifiesto_cli.as_deref())?;
            let cfg = ConfigSupervisor {
                dir_estado: dir_estado_cli.map(PathBuf::from),
                solo_servicios,
                max_log_bytes,
                ..ConfigSupervisor::default()
            };
            if segundo_plano {
                let pid = iniciar_segundo_plano(&ruta_man, &cfg)?;
                let ruta_abs = fs::canonicalize(&ruta_man).unwrap_or(ruta_man);
                let dir_est =
                    dir_estado_desde_raiz(&raiz_desde_manifiesto(&ruta_abs), cfg.dir_estado.as_deref());
                println!("Supervisor Lux iniciado en segundo plano (PID: {})", pid);
                println!("Estado : lux servicio estado --dir-estado {}", dir_est.display());
                println!("Logs   : lux servicio logs <nombre> --dir-estado {}", dir_est.display());
                println!("Recarga: lux servicio recargar --dir-estado {}", dir_est.display());
                println!("Parada : lux servicio detener --dir-estado {}", dir_est.display());
                Ok(())
            } else {
                ejecutar_supervisor(&ruta_man, &cfg)
            }
        }
        "estado" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let rep = leer_estado(&dir_est)?;
            if en_json {
                print!("{}", serializar_estado_json(&rep));
            } else {
                imprimir_tabla_estado(&rep);
            }
            Ok(())
        }
        "detener" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let objetivo = servicio_obj
                .as_deref()
                .or_else(|| posicionales.first().map(|s| s.as_str()));
            detener_control(&dir_est, objetivo, 5_000)?;
            if let Some(n) = objetivo {
                println!("Servicio '{}' detenido correctamente.", n);
            } else {
                println!("Supervisor detenido correctamente.");
            }
            Ok(())
        }
        "reiniciar" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let objetivo = servicio_obj
                .as_deref()
                .or_else(|| posicionales.first().map(|s| s.as_str()));
            let cmd = if let Some(n) = objetivo {
                validar_nombre_servicio(n)?;
                format!("reiniciar:{}", n)
            } else {
                "reiniciar".to_string()
            };
            enviar_comando_control(&dir_est, &cmd)?;
            println!("Comando '{}' enviado al supervisor.", cmd);
            Ok(())
        }
        "recargar" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            enviar_comando_control(&dir_est, "recargar")?;
            println!("Comando 'recargar' enviado al supervisor.");
            Ok(())
        }
        "logs" => {
            let dir_est =
                resolver_dir_estado_cli(manifiesto_cli.as_deref(), dir_estado_cli.as_deref())?;
            let nombre = servicio_obj
                .as_deref()
                .or_else(|| posicionales.first().map(|s| s.as_str()))
                .ok_or("Uso: lux servicio logs <nombre> [--lineas N] [--seguir | -f]")?;
            validar_nombre_servicio(nombre)?;
            let ruta_log = dir_est.join("logs").join(format!("{}.log", nombre));
            if seguir {
                #[cfg(unix)]
                let _guardia = GuardiaSenales::instalar_solo_terminar()?;
                let stdout = std::io::stdout();
                let mut out = stdout.lock();
                #[cfg(unix)]
                let bandera = Some(&SENAL_TERMINAR);
                #[cfg(not(unix))]
                let bandera: Option<&AtomicBool> = None;
                seguir_logs(&ruta_log, lineas, &mut out, bandera)?;
            } else {
                let ultimas = leer_ultimas_lineas(&ruta_log, lineas)?;
                for l in ultimas {
                    println!("{}", l);
                }
            }
            Ok(())
        }
        otro => Err(format!(
            "Subcomando desconocido 'lux servicio {}' (válidos: iniciar, estado, detener, reiniciar, recargar, logs)",
            otro
        )),
    }
}
