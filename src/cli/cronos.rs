use crate::{
    compilar_desde_archivo, cronos, diagnostico, ejecutor, escapar_json, inspeccionar_wasm,
    permisos_a_capacidades,
};
use std::fs;

pub(crate) fn mostrar_ayuda_cronos() {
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

pub(crate) fn formatear_reporte_cronos_json(rep: &cronos::ReporteCronos) -> String {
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

pub(crate) fn ejecutar_cli_cronos(args: &[String]) -> Result<(), String> {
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

