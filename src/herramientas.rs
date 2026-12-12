use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

macro_rules! imprimir_o_salir {
    ($out:expr, $($arg:tt)*) => {
        match writeln!($out, $($arg)*) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(e) => return Err(format!("Error escribiendo salida estándar: {}", e)),
        }
    };
}

static CONTADOR_TMP: AtomicU64 = AtomicU64::new(1);

const DIRS_IGNORADOS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".lux",
    ".cache",
    "dist",
    "build",
];

fn escapar_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn es_binario(bytes: &[u8]) -> bool {
    let muestra = &bytes[..bytes.len().min(8192)];
    muestra.contains(&0)
}

fn coincide_ext(ruta: &Path, exts: &[String]) -> bool {
    if exts.is_empty() {
        return true;
    }
    let Some(ext) = ruta.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    exts.iter().any(|x| x.eq_ignore_ascii_case(ext))
}

fn recolectar_archivos(
    ruta: &Path,
    exts: &[String],
    incluir_ocultos: bool,
    salida: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if ruta.is_file() {
        if coincide_ext(ruta, exts) {
            salida.push(ruta.to_path_buf());
        }
        return Ok(());
    }
    if !ruta.is_dir() {
        return Err(format!("No existe la ruta '{}'", ruta.display()));
    }

    let mut entradas: Vec<PathBuf> = fs::read_dir(ruta)
        .map_err(|e| format!("No se pudo leer directorio '{}': {}", ruta.display(), e))?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .collect();
    entradas.sort();

    for p in entradas {
        let nombre = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if !incluir_ocultos && (nombre.starts_with('.') || DIRS_IGNORADOS.contains(&nombre)) {
                continue;
            }
            recolectar_archivos(&p, exts, incluir_ocultos, salida)?;
        } else if p.is_file() {
            if !incluir_ocultos && nombre.starts_with('.') {
                continue;
            }
            if coincide_ext(&p, exts) {
                salida.push(p);
            }
        }
    }
    Ok(())
}

fn parsear_rango_lineas(spec: &str) -> Result<(usize, usize), String> {
    let partes: Vec<&str> = spec.split(':').collect();
    if partes.len() != 2 {
        return Err(format!(
            "Rango de líneas inválido '{}': usa el formato inicio:fin (ej. 10:40)",
            spec
        ));
    }
    let inicio: usize = partes[0]
        .trim()
        .parse()
        .map_err(|_| format!("Número de línea inicial inválido en '{}'", spec))?;
    let fin: usize = partes[1]
        .trim()
        .parse()
        .map_err(|_| format!("Número de línea final inválido en '{}'", spec))?;
    if inicio == 0 || fin < inicio {
        return Err(format!(
            "Rango de líneas inválido '{}': debe cumplir 1 <= inicio <= fin",
            spec
        ));
    }
    Ok((inicio, fin))
}

fn linea_coincide(linea: &str, patrones: &[String], ignorar_mayus: bool) -> bool {
    if ignorar_mayus {
        let low = linea.to_lowercase();
        patrones.iter().any(|p| low.contains(&p.to_lowercase()))
    } else {
        patrones.iter().any(|p| linea.contains(p.as_str()))
    }
}

pub fn ejecutar_cli_buscar(args: &[String]) -> Result<(), String> {
    let mut patrones: Vec<String> = Vec::new();
    let mut rutas: Vec<String> = Vec::new();
    let mut exts: Vec<String> = Vec::new();
    let mut ignorar_mayus = false;
    let mut contexto: usize = 0;
    let mut solo_contar = false;
    let mut salida_json = false;
    let mut incluir_ocultos = false;
    let mut rango_lineas: Option<(usize, usize)> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => {
                println!("Uso:");
                println!("  lux buscar <patron> [rutas...] [-e <patron>] [--ext rs,lux] [-i] [-C <N>] [--contar] [--json] [--ocultos]");
                println!("  lux buscar --lineas <inicio>:<fin> <archivo>");
                return Ok(());
            }
            "-i" | "--ignorar-mayusculas" => {
                ignorar_mayus = true;
                i += 1;
            }
            "--contar" => {
                solo_contar = true;
                i += 1;
            }
            "--json" => {
                salida_json = true;
                i += 1;
            }
            "--ocultos" => {
                incluir_ocultos = true;
                i += 1;
            }
            "-C" | "--contexto" => {
                let val = args.get(i + 1).ok_or("Falta un número tras --contexto")?;
                contexto = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para --contexto: '{}'", val))?;
                i += 2;
            }
            "--ext" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta la lista de extensiones tras --ext")?;
                for ext in val.split(',') {
                    let limpia = ext.trim().trim_start_matches('.');
                    if !limpia.is_empty() {
                        exts.push(limpia.to_string());
                    }
                }
                i += 2;
            }
            "-e" | "--patron" => {
                let val = args.get(i + 1).ok_or("Falta el patrón tras -e/--patron")?;
                patrones.push(val.clone());
                i += 2;
            }
            "--lineas" | "-l" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el rango inicio:fin tras --lineas")?;
                rango_lineas = Some(parsear_rango_lineas(val)?);
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opción desconocida para 'lux buscar': '{}'", arg));
            }
            arg => {
                if rango_lineas.is_none() && patrones.is_empty() {
                    patrones.push(arg.to_string());
                } else {
                    rutas.push(arg.to_string());
                }
                i += 1;
            }
        }
    }

    if let Some((inicio, fin)) = rango_lineas {
        if rutas.is_empty() {
            return Err("Debes indicar al menos un archivo junto a --lineas".to_string());
        }
        let mut out = io::stdout().lock();
        for r in &rutas {
            let contenido =
                fs::read_to_string(r).map_err(|e| format!("No se pudo leer '{}': {}", r, e))?;
            if rutas.len() > 1 {
                imprimir_o_salir!(out, "=== {} ({}:{}) ===", r, inicio, fin);
            }
            for (idx, linea) in contenido.lines().enumerate() {
                let num = idx + 1;
                if num >= inicio && num <= fin {
                    imprimir_o_salir!(out, "{:>5} | {}", num, linea);
                }
            }
        }
        return Ok(());
    }

    if patrones.is_empty() {
        return Err("Falta el patrón de búsqueda. Usa 'lux buscar --ayuda'.".to_string());
    }
    if rutas.is_empty() {
        rutas.push(".".to_string());
    }

    let mut archivos = Vec::new();
    for r in &rutas {
        recolectar_archivos(Path::new(r), &exts, incluir_ocultos, &mut archivos)?;
    }

    let mut coincidencias_json: Vec<String> = Vec::new();
    let mut total_coincidencias: usize = 0;
    let mut out = io::stdout().lock();

    for archivo in archivos {
        let Ok(bytes) = fs::read(&archivo) else {
            continue;
        };
        if es_binario(&bytes) {
            continue;
        }
        let Ok(texto) = String::from_utf8(bytes) else {
            continue;
        };

        let lineas: Vec<&str> = texto.lines().collect();
        let mut hits: Vec<usize> = Vec::new();
        for (idx, linea) in lineas.iter().enumerate() {
            if linea_coincide(linea, &patrones, ignorar_mayus) {
                hits.push(idx);
            }
        }
        if hits.is_empty() {
            continue;
        }

        total_coincidencias += hits.len();
        let ruta_txt = archivo.display().to_string();

        if solo_contar {
            imprimir_o_salir!(out, "{}:{}", ruta_txt, hits.len());
            continue;
        }

        if salida_json {
            for idx in hits {
                coincidencias_json.push(format!(
                    "{{\"archivo\":{},\"linea\":{},\"texto\":{}}}",
                    escapar_json_str(&ruta_txt),
                    idx + 1,
                    escapar_json_str(lineas[idx])
                ));
            }
            continue;
        }

        if contexto == 0 {
            for idx in hits {
                imprimir_o_salir!(out, "{}:{}:{}", ruta_txt, idx + 1, lineas[idx]);
            }
        } else {
            let mut mostradas = vec![false; lineas.len()];
            let mut es_hit = vec![false; lineas.len()];
            for &h in &hits {
                es_hit[h] = true;
                let desde = h.saturating_sub(contexto);
                let hasta = (h + contexto).min(lineas.len().saturating_sub(1));
                for item in mostradas.iter_mut().take(hasta + 1).skip(desde) {
                    *item = true;
                }
            }
            let mut prev: Option<usize> = None;
            for idx in 0..lineas.len() {
                if !mostradas[idx] {
                    continue;
                }
                if let Some(p) = prev {
                    if idx > p + 1 {
                        imprimir_o_salir!(out, "--");
                    }
                }
                let sep = if es_hit[idx] { ':' } else { '-' };
                imprimir_o_salir!(out, "{}{}{}{}{}", ruta_txt, sep, idx + 1, sep, lineas[idx]);
                prev = Some(idx);
            }
        }
    }

    if salida_json {
        imprimir_o_salir!(out, "[{}]", coincidencias_json.join(","));
    } else if total_coincidencias == 0 {
        eprintln!("Sin coincidencias.");
    }
    Ok(())
}

fn escribir_atomico(destino: &Path, contenido: &str) -> Result<(), String> {
    let padre = destino
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let nombre = destino
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archivo");
    let seq = CONTADOR_TMP.fetch_add(1, Ordering::SeqCst);
    let tmp = padre.join(format!(".{}.luxtmp.{}.{}", nombre, std::process::id(), seq));
    fs::write(&tmp, contenido.as_bytes())
        .map_err(|e| format!("No se pudo escribir temporal '{}': {}", tmp.display(), e))?;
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

pub fn parchar_texto(
    contenido: &str,
    buscar: &str,
    reemplazar: &str,
    esperado: Option<usize>,
    todos: bool,
) -> Result<(String, usize), String> {
    if buscar.is_empty() {
        return Err("El texto a buscar (--buscar) no puede estar vacío".to_string());
    }
    let encontradas = contenido.matches(buscar).count();
    if encontradas == 0 {
        return Err("No se encontró ninguna coincidencia del texto indicado".to_string());
    }
    if !todos {
        let req = esperado.unwrap_or(1);
        if encontradas != req {
            return Err(format!(
                "Se esperaba(n) exactamente {} coincidencia(s), pero se encontraron {} (usa --esperado N o --todos si es intencional)",
                req, encontradas
            ));
        }
    }
    Ok((contenido.replace(buscar, reemplazar), encontradas))
}

fn formatear_vista_previa_diff(original: &str, nuevo: &str, contexto: usize) -> Vec<String> {
    let orig_lineas: Vec<&str> = original.lines().collect();
    let nuevo_lineas: Vec<&str> = nuevo.lines().collect();

    let min_len = orig_lineas.len().min(nuevo_lineas.len());
    let mut prefijo = 0usize;
    while prefijo < min_len && orig_lineas[prefijo] == nuevo_lineas[prefijo] {
        prefijo += 1;
    }

    let restante_min = (orig_lineas.len() - prefijo).min(nuevo_lineas.len() - prefijo);
    let mut sufijo = 0usize;
    while sufijo < restante_min
        && orig_lineas[orig_lineas.len() - 1 - sufijo]
            == nuevo_lineas[nuevo_lineas.len() - 1 - sufijo]
    {
        sufijo += 1;
    }

    let orig_fin = orig_lineas.len() - sufijo;
    let nuevo_fin = nuevo_lineas.len() - sufijo;

    if prefijo == orig_fin && prefijo == nuevo_fin {
        return vec![
            "  (sin diferencias de líneas visibles; cambio solo en salto de línea final)"
                .to_string(),
        ];
    }

    const MAX_LINEAS_BLOQUE: usize = 60;
    let mut out = Vec::new();

    let ctx_inicio = prefijo.saturating_sub(contexto);
    for (idx, linea) in orig_lineas
        .iter()
        .enumerate()
        .take(prefijo)
        .skip(ctx_inicio)
    {
        out.push(format!(" {:>4} | {}", idx + 1, linea));
    }

    let mut emitidas = 0usize;
    let mut omitidas = 0usize;

    for (idx, linea) in orig_lineas.iter().enumerate().take(orig_fin).skip(prefijo) {
        if emitidas < MAX_LINEAS_BLOQUE {
            out.push(format!("-{:>4} | {}", idx + 1, linea));
            emitidas += 1;
        } else {
            omitidas += 1;
        }
    }

    for (idx, linea) in nuevo_lineas
        .iter()
        .enumerate()
        .take(nuevo_fin)
        .skip(prefijo)
    {
        if emitidas < MAX_LINEAS_BLOQUE {
            out.push(format!("+{:>4} | {}", idx + 1, linea));
            emitidas += 1;
        } else {
            omitidas += 1;
        }
    }

    if omitidas > 0 {
        out.push(format!("... ({} línea(s) cambiada(s) omitidas)", omitidas));
    }

    let ctx_fin = (orig_fin + contexto).min(orig_lineas.len());
    for (offset, linea) in orig_lineas[orig_fin..ctx_fin].iter().enumerate() {
        let num_nuevo = nuevo_fin + offset + 1;
        out.push(format!(" {:>4} | {}", num_nuevo, linea));
    }

    out
}

pub fn ejecutar_cli_parchar(args: &[String]) -> Result<(), String> {
    let mut archivo: Option<String> = None;
    let mut buscar: Option<String> = None;
    let mut reemplazar: Option<String> = None;
    let mut esperado: Option<usize> = None;
    let mut todos = false;
    let mut simular = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => {
                println!("Uso:");
                println!("  lux parchar <archivo> --buscar <texto> --reemplazar <texto> [--esperado <N>|--todos] [--simular]");
                println!("  lux parchar <archivo> --buscar-archivo <ruta> --reemplazar-archivo <ruta> [--simular]");
                return Ok(());
            }
            "--buscar" | "-b" => {
                let val = args.get(i + 1).ok_or("Falta el texto tras --buscar")?;
                buscar = Some(val.clone());
                i += 2;
            }
            "--reemplazar" | "-r" => {
                let val = args.get(i + 1).ok_or("Falta el texto tras --reemplazar")?;
                reemplazar = Some(val.clone());
                i += 2;
            }
            "--buscar-archivo" => {
                let ruta = args
                    .get(i + 1)
                    .ok_or("Falta la ruta tras --buscar-archivo")?;
                let txt = fs::read_to_string(ruta)
                    .map_err(|e| format!("No se pudo leer --buscar-archivo '{}': {}", ruta, e))?;
                buscar = Some(txt);
                i += 2;
            }
            "--reemplazar-archivo" => {
                let ruta = args
                    .get(i + 1)
                    .ok_or("Falta la ruta tras --reemplazar-archivo")?;
                let txt = fs::read_to_string(ruta).map_err(|e| {
                    format!("No se pudo leer --reemplazar-archivo '{}': {}", ruta, e)
                })?;
                reemplazar = Some(txt);
                i += 2;
            }
            "--esperado" => {
                let val = args.get(i + 1).ok_or("Falta un número tras --esperado")?;
                let n = val
                    .parse::<usize>()
                    .map_err(|_| format!("Valor inválido para --esperado: '{}'", val))?;
                if n == 0 {
                    return Err("--esperado debe ser mayor que 0".to_string());
                }
                esperado = Some(n);
                i += 2;
            }
            "--todos" => {
                todos = true;
                i += 1;
            }
            "--simular" | "--dry-run" => {
                simular = true;
                i += 1;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opción desconocida para 'lux parchar': '{}'", arg));
            }
            arg => {
                if archivo.is_some() {
                    return Err(format!(
                        "Argumento posicional inesperado en 'lux parchar': '{}'",
                        arg
                    ));
                }
                archivo = Some(arg.to_string());
                i += 1;
            }
        }
    }

    let ruta_str =
        archivo.ok_or("Falta la ruta del archivo a parchar. Usa 'lux parchar --ayuda'.")?;
    let buscar_txt = buscar.ok_or("Falta --buscar o --buscar-archivo")?;
    let reemplazar_txt = reemplazar.ok_or("Falta --reemplazar o --reemplazar-archivo")?;

    let ruta = Path::new(&ruta_str);
    let original = fs::read_to_string(ruta)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta.display(), e))?;

    let (nuevo, count) = parchar_texto(&original, &buscar_txt, &reemplazar_txt, esperado, todos)?;

    let mut out = io::stdout().lock();
    if simular {
        imprimir_o_salir!(
            out,
            "[Simulación] {} coincidencia(s) en '{}' (archivo sin modificar):",
            count,
            ruta.display()
        );
        for linea in formatear_vista_previa_diff(&original, &nuevo, 2) {
            imprimir_o_salir!(out, "{}", linea);
        }
        return Ok(());
    }

    escribir_atomico(ruta, &nuevo)?;
    imprimir_o_salir!(
        out,
        "Parche aplicado en '{}': {} reemplazo(s) atómico(s).",
        ruta.display(),
        count
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_parchar_estricto_y_todos() {
        let base = "uno\ndos\nuno\n";
        let err = parchar_texto(base, "uno", "tres", None, false)
            .expect_err("2 coincidencias con modo estricto debe fallar");
        assert!(err.contains("exactamente 1"));

        let (ok2, c2) = parchar_texto(base, "uno", "tres", Some(2), false).unwrap();
        assert_eq!(c2, 2);
        assert_eq!(ok2, "tres\ndos\ntres\n");

        let (ok_all, ca) = parchar_texto(base, "uno", "cuatro", None, true).unwrap();
        assert_eq!(ca, 2);
        assert_eq!(ok_all, "cuatro\ndos\ncuatro\n");

        assert!(parchar_texto(base, "inexistente", "x", None, false).is_err());
    }

    #[test]
    fn unit_parchar_cli_atomico_y_simular() {
        let dir = std::env::temp_dir().join(format!(
            "lux_herr_parchar_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&dir).unwrap();
        let archivo = dir.join("demo.lux");
        fs::write(&archivo, "sea x = 1\nsea y = 2\n").unwrap();

        // Simular no modifica el archivo
        ejecutar_cli_parchar(&[
            archivo.to_string_lossy().into_owned(),
            "--buscar".to_string(),
            "sea x = 1".to_string(),
            "--reemplazar".to_string(),
            "sea x = 42".to_string(),
            "--simular".to_string(),
        ])
        .unwrap();
        assert_eq!(
            fs::read_to_string(&archivo).unwrap(),
            "sea x = 1\nsea y = 2\n"
        );

        // Aplicar real modifica atómicamente
        ejecutar_cli_parchar(&[
            archivo.to_string_lossy().into_owned(),
            "--buscar".to_string(),
            "sea x = 1".to_string(),
            "--reemplazar".to_string(),
            "sea x = 42".to_string(),
        ])
        .unwrap();
        assert_eq!(
            fs::read_to_string(&archivo).unwrap(),
            "sea x = 42\nsea y = 2\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_buscar_ignora_target_y_filtra_ext() {
        let dir = std::env::temp_dir().join(format!(
            "lux_herr_buscar_{}",
            CONTADOR_TMP.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("target")).unwrap();
        fs::write(dir.join("src/a.rs"), "fn hola() {}\n").unwrap();
        fs::write(dir.join("src/b.txt"), "fn hola() {}\n").unwrap();
        fs::write(dir.join("target/c.rs"), "fn hola() {}\n").unwrap();

        let mut encontrados = Vec::new();
        recolectar_archivos(&dir, &["rs".to_string()], false, &mut encontrados).unwrap();
        assert_eq!(encontrados.len(), 1);
        assert!(encontrados[0].ends_with("src/a.rs"));

        // Probar rango de líneas
        assert_eq!(parsear_rango_lineas("10:25").unwrap(), (10, 25));
        assert!(parsear_rango_lineas("0:5").is_err());
        assert!(parsear_rango_lineas("10:5").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unit_vista_previa_recorta_prefijo_y_sufijo_comun() {
        let orig = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\n";
        let nuevo = "l1\nl2\nl3\nl4_a\nl4_b\nl4_c\nl5\nl6\nl7\nl8\n";
        let diff = formatear_vista_previa_diff(orig, nuevo, 2);

        assert_eq!(
            diff,
            vec![
                "    2 | l2",
                "    3 | l3",
                "-   4 | l4",
                "+   4 | l4_a",
                "+   5 | l4_b",
                "+   6 | l4_c",
                "    7 | l5",
                "    8 | l6",
            ]
        );

        // Inserción pura (sin líneas eliminadas)
        let diff_ins = formatear_vista_previa_diff("a\nb\nc\n", "a\nx\ny\nb\nc\n", 1);
        assert_eq!(
            diff_ins,
            vec!["    1 | a", "+   2 | x", "+   3 | y", "    4 | b",]
        );
    }
}
