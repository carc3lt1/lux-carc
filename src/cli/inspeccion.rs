use crate::cli::boveda::{imprimir_reporte_boveda_texto, modo_boveda_str};
use crate::cli::luxnet::{firmar_wasm_automatico, generar_html};
use crate::{
    ast, boveda, codegen, compilar_desde_archivo, compilar_desde_archivo_con_target, compresion,
    ejecutor, emitir_puente_edge_si_aplica, luxnet, sello,
};
use std::fs;

pub(crate) fn clasificar_riesgo(caps: &ast::Capacidades) -> (&'static str, Vec<String>) {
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

pub(crate) fn escapar_json(s: &str) -> String {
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

pub(crate) fn lista_json(items: &[String]) -> String {
    let partes: Vec<String> = items
        .iter()
        .map(|s| format!("\"{}\"", escapar_json(s)))
        .collect();
    format!("[{}]", partes.join(", "))
}

pub(crate) fn formatear_sello_json(reporte: Option<&WasmReporte>) -> String {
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

pub(crate) fn formatear_capacidades_json(caps: &ast::Capacidades) -> String {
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

pub(crate) fn formatear_auditoria_json_boveda(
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

fn formatear_estado_sello_lxz1_json(res: &Result<crate::sello::EstadoSello, String>) -> String {
    match res {
        Ok(crate::sello::EstadoSello::SinSello) => "{\"presente\": false, \"valido\": false, \"estado\": \"sin_sello\", \"autor\": null, \"id_firmante\": null, \"timestamp_unix\": null, \"sha256_contenido\": null, \"error\": null}".to_string(),
        Ok(crate::sello::EstadoSello::Valido(info)) => format!(
            "{{\"presente\": true, \"valido\": true, \"estado\": \"valido\", \"autor\": \"{}\", \"id_firmante\": \"{}\", \"timestamp_unix\": {}, \"sha256_contenido\": \"{}\", \"error\": null}}",
            escapar_json(&info.autor),
            escapar_json(&info.id_firmante),
            info.timestamp_unix,
            luxnet::a_hex(&info.sha256_contenido),
        ),
        Err(err) => format!(
            "{{\"presente\": true, \"valido\": false, \"estado\": \"invalido\", \"autor\": null, \"id_firmante\": null, \"timestamp_unix\": null, \"sha256_contenido\": null, \"error\": \"{}\"}}",
            escapar_json(err),
        ),
    }
}

fn imprimir_estado_sello_lxz1_texto(res: &Result<crate::sello::EstadoSello, String>) {
    match res {
        Ok(crate::sello::EstadoSello::Valido(info)) => {
            println!("Sello criptográfico Ed25519 (LXZ1): VÁLIDO");
            println!("  Autor       : {}", info.autor);
            println!("  ID firmante : {}", info.id_firmante);
            println!("  Timestamp   : {} (Unix)", info.timestamp_unix);
            println!("  SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
        }
        Ok(crate::sello::EstadoSello::SinSello) => {
            println!("Sello criptográfico Ed25519 (LXZ1): SIN SELLO (sin firma criptográfica)");
        }
        Err(err) => {
            println!("Sello criptográfico Ed25519 (LXZ1): INVÁLIDO ({})", err);
        }
    }
}

fn formatear_cabecera_lxz1_json(
    cab: &compresion::CabeceraLxz1,
    stats: &compresion::EstadisticasCompresion,
) -> String {
    format!(
        "{{\"tipo\": \"{}\", \"nivel_zstd\": {}, \"con_diccionario\": {}, \"con_sello\": {}, \"sha256\": \"{}\", \"sha256_valido\": true, \"bytes_originales\": {}, \"bytes_comprimidos\": {}, \"ahorro_porcentaje\": {:.2}}}",
        cab.tipo.como_str(),
        cab.nivel,
        cab.con_diccionario,
        cab.con_sello,
        luxnet::a_hex(&cab.sha256),
        stats.bytes_originales,
        stats.bytes_comprimidos,
        stats.ahorro_porcentaje,
    )
}

pub(crate) fn formatear_auditoria_json_lxz1_wasm(
    ruta: &str,
    caps: &ast::Capacidades,
    cab: &compresion::CabeceraLxz1,
    stats: &compresion::EstadisticasCompresion,
    bytes_wasm: usize,
    reporte: &WasmReporte,
    res_sello_lxz: &Result<crate::sello::EstadoSello, String>,
) -> String {
    let (riesgo, advertencias) = clasificar_riesgo(caps);
    let etiqueta_compilador = reporte
        .firma_lux
        .as_deref()
        .map(|f| format!("\"{}\"", escapar_json(f)))
        .unwrap_or_else(|| "null".to_string());
    let sello_json = match res_sello_lxz {
        Ok(crate::sello::EstadoSello::SinSello) => formatear_sello_json(Some(reporte)),
        otro => formatear_estado_sello_lxz1_json(otro),
    };
    let lxz1_json = formatear_cabecera_lxz1_json(cab, stats);
    format!(
        "{{\n  \"archivo\": \"{}\",\n  \"formato\": \"lxz1_wasm\",\n  \"riesgo\": \"{}\",\n  \"contenedor_bytes\": {},\n  \"wasm_bytes\": {},\n  \"etiqueta_compilador\": {},\n  \"lxz1\": {},\n  \"sello_criptografico\": {},\n  \"capacidades\": {},\n  \"advertencias\": {}\n}}",
        escapar_json(ruta),
        riesgo,
        stats.bytes_comprimidos,
        bytes_wasm,
        etiqueta_compilador,
        lxz1_json,
        sello_json,
        formatear_capacidades_json(caps),
        lista_json(&advertencias),
    )
}

pub(crate) fn formatear_auditoria_json_lxz1_aot(
    ruta: &str,
    caps: &ast::Capacidades,
    cab: &compresion::CabeceraLxz1,
    stats: &compresion::EstadisticasCompresion,
    aot_bytes: usize,
    consume_fuel: bool,
    res_sello_lxz: &Result<crate::sello::EstadoSello, String>,
) -> String {
    let (riesgo, advertencias) = clasificar_riesgo(caps);
    let lxz1_json = formatear_cabecera_lxz1_json(cab, stats);
    let sello_json = formatear_estado_sello_lxz1_json(res_sello_lxz);
    let lxa1_json = format!(
        "{{\"presente\": true, \"consume_fuel\": {}, \"permisos\": \"{}\", \"aot_bytes\": {}}}",
        consume_fuel,
        escapar_json(&caps.serializar_permisos()),
        aot_bytes,
    );
    format!(
        "{{\n  \"archivo\": \"{}\",\n  \"formato\": \"lxz1_aot\",\n  \"riesgo\": \"{}\",\n  \"contenedor_bytes\": {},\n  \"aot_bytes\": {},\n  \"wasm_bytes\": null,\n  \"etiqueta_compilador\": null,\n  \"lxz1\": {},\n  \"lxa1\": {},\n  \"sello_criptografico\": {sello_json},\n  \"capacidades\": {},\n  \"advertencias\": {}\n}}",
        escapar_json(ruta),
        riesgo,
        stats.bytes_comprimidos,
        aot_bytes,
        lxz1_json,
        lxa1_json,
        formatear_capacidades_json(caps),
        lista_json(&advertencias),
    )
}

pub(crate) fn formatear_auditoria_json_con_reporte(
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
pub(crate) fn formatear_auditoria_json(
    ruta: &str,
    caps: &ast::Capacidades,
    bytes_wasm: usize,
) -> String {
    formatear_auditoria_json_con_reporte(ruta, caps, bytes_wasm, None)
}

pub(crate) struct ResultadoPrueba {
    pub(crate) archivo: String,
    pub(crate) ok: bool,
    pub(crate) duracion_ms: u128,
    pub(crate) riesgo: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn es_archivo_prueba(nombre: &str) -> bool {
    nombre.ends_with(".lux")
        && (nombre.starts_with("test_")
            || nombre.starts_with("prueba_")
            || nombre.ends_with("_test.lux")
            || nombre.ends_with("_prueba.lux"))
}

pub(crate) fn descubrir_pruebas_dir(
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

pub(crate) fn descubrir_pruebas(objetivo: &str) -> Result<Vec<std::path::PathBuf>, String> {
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

pub(crate) fn ejecutar_suite_pruebas(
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

pub(crate) fn probar_ruta(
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

pub(crate) fn imprimir_estado_sello_texto(rep: &WasmReporte) {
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
    match &rep.notario_lux {
        Ok(sello::EstadoSello::Valido(info)) => {
            let etiqueta_origen = if info.id_firmante == sello::CLAVE_OFICIAL_NOTARIO {
                "VÁLIDO (COMPILADOR OFICIAL LUX)"
            } else {
                "VÁLIDO (notario externo)"
            };
            println!(
                "Sello Notario Compilador (lux.notario): {}",
                etiqueta_origen
            );
            println!("  Compilador  : {}", info.autor);
            println!("  ID notario  : {}", info.id_firmante);
            println!("  Timestamp   : {} (Unix)", info.timestamp_unix);
            println!("  SHA-256 base: {}", luxnet::a_hex(&info.sha256_contenido));
        }
        Ok(sello::EstadoSello::SinSello) => {
            println!("Sello Notario Compilador (lux.notario): sin certificación de notario");
        }
        Err(err) => {
            println!("Sello Notario Compilador (lux.notario): INVÁLIDO ({})", err);
        }
    }
}

pub(crate) fn inspeccionar_lxz1_texto(ruta: &str, bytes: &[u8]) -> Result<(), String> {
    let (cab, datos) = compresion::descomprimir_lxz1(bytes)?;
    let stats =
        compresion::EstadisticasCompresion::calcular(cab.tamano_original as usize, bytes.len());
    println!("=== Inspección de contenedor LXZ1: {} ===", ruta);
    println!("Tipo payload : {}", cab.tipo.como_str());
    println!("Nivel Zstd   : {}", cab.nivel);
    println!(
        "Diccionario  : {}",
        if cab.con_diccionario { "sí" } else { "no" }
    );
    println!("Contenedor   : {} bytes", bytes.len());
    println!(
        "Descomprimido: {} bytes (ahorro {:.1}%)",
        datos.len(),
        stats.ahorro_porcentaje
    );
    println!("SHA-256      : {} (VÁLIDO)", luxnet::a_hex(&cab.sha256));
    imprimir_estado_sello_lxz1_texto(&crate::sello::verificar_lxz1(bytes, None));

    match cab.tipo {
        compresion::TipoPayloadLxz::Wasm => {
            let reporte = inspeccionar_wasm(&datos)?;
            imprimir_reporte(ruta, &reporte);
            if !reporte.inconsistencias_permisos.is_empty() {
                return Err(format!(
                    "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                    ruta,
                    reporte.inconsistencias_permisos.join("; ")
                ));
            }
            Ok(())
        }
        compresion::TipoPayloadLxz::AotCranelift => {
            let Some(sobre) = compresion::desenvolver_lxa1(&datos)? else {
                return Err(format!(
                    "El artefacto Cranelift AOT '{}' no contiene metadatos de capacidades LXA1 verificables",
                    ruta
                ));
            };
            println!("Sobre LXA1   : presente (capacidades protegidas por SHA-256)");
            println!(
                "Código AOT   : {} bytes (Cranelift nativo)",
                sobre.aot_bytes.len()
            );
            println!(
                "Combustible  : {}",
                if sobre.consume_fuel {
                    "habilitado (--max-pasos compatible)"
                } else {
                    "deshabilitado"
                }
            );
            println!("Permisos LXA1: {}", sobre.caps.serializar_permisos());
            imprimir_capacidades_y_advertencias_texto(&sobre.caps);
            Ok(())
        }
        compresion::TipoPayloadLxz::Generico => {
            println!(
                "Nota         : payload genérico (no es módulo WASM ni artefacto Cranelift AOT)"
            );
            Ok(())
        }
    }
}

pub(crate) fn auditar_lxz1_bytes(
    entrada: &str,
    bytes: &[u8],
    en_json: bool,
) -> Result<Option<String>, String> {
    let res_sello_lxz = crate::sello::verificar_lxz1(bytes, None);
    let (cab, datos) = compresion::descomprimir_lxz1(bytes)?;
    let stats =
        compresion::EstadisticasCompresion::calcular(cab.tamano_original as usize, bytes.len());
    match cab.tipo {
        compresion::TipoPayloadLxz::Wasm => {
            let rep = inspeccionar_wasm(&datos)?;
            if !rep.inconsistencias_permisos.is_empty() {
                return Err(format!(
                    "Inconsistencia/manipulación de capacidades detectada en '{}': {}",
                    entrada,
                    rep.inconsistencias_permisos.join("; ")
                ));
            }
            let caps = permisos_a_capacidades(rep.permisos_lux.as_deref());
            if en_json {
                return Ok(Some(formatear_auditoria_json_lxz1_wasm(
                    entrada,
                    &caps,
                    &cab,
                    &stats,
                    datos.len(),
                    &rep,
                    &res_sello_lxz,
                )));
            }
            let (riesgo, _) = clasificar_riesgo(&caps);
            println!("=== Auditoría de seguridad Lux (.lxz / WASM) ===");
            println!("Archivo    : {}", entrada);
            println!("Riesgo     : {}", riesgo);
            println!(
                "Contenedor : {} bytes LXZ1 (nivel Zstd {} | ahorro {:.1}%)",
                bytes.len(),
                cab.nivel,
                stats.ahorro_porcentaje
            );
            println!(
                "WASM       : {} bytes (SHA-256: {} VÁLIDO)",
                datos.len(),
                luxnet::a_hex(&cab.sha256)
            );
            match &res_sello_lxz {
                Ok(crate::sello::EstadoSello::SinSello) => imprimir_estado_sello_texto(&rep),
                otro => imprimir_estado_sello_lxz1_texto(otro),
            }
            imprimir_capacidades_y_advertencias_texto(&caps);
            Ok(None)
        }
        compresion::TipoPayloadLxz::AotCranelift => {
            let Some(sobre) = compresion::desenvolver_lxa1(&datos)? else {
                return Err(format!(
                    "El artefacto Cranelift AOT '{}' no contiene metadatos de capacidades LXA1 verificables",
                    entrada
                ));
            };
            let caps = sobre.caps;
            if en_json {
                return Ok(Some(formatear_auditoria_json_lxz1_aot(
                    entrada,
                    &caps,
                    &cab,
                    &stats,
                    sobre.aot_bytes.len(),
                    sobre.consume_fuel,
                    &res_sello_lxz,
                )));
            }
            let (riesgo, _) = clasificar_riesgo(&caps);
            println!("=== Auditoría de seguridad Lux (.lxz / Cranelift AOT) ===");
            println!("Archivo      : {}", entrada);
            println!("Riesgo       : {}", riesgo);
            println!(
                "Contenedor   : {} bytes LXZ1 (nivel Zstd {} | ahorro {:.1}%)",
                bytes.len(),
                cab.nivel,
                stats.ahorro_porcentaje
            );
            println!(
                "Código AOT   : {} bytes (SHA-256: {} VÁLIDO)",
                sobre.aot_bytes.len(),
                luxnet::a_hex(&cab.sha256)
            );
            println!(
                "Sobre LXA1   : presente | combustible: {}",
                if sobre.consume_fuel {
                    "habilitado"
                } else {
                    "deshabilitado"
                }
            );
            imprimir_estado_sello_lxz1_texto(&res_sello_lxz);
            imprimir_capacidades_y_advertencias_texto(&caps);
            Ok(None)
        }
        compresion::TipoPayloadLxz::Generico => Err(format!(
            "El contenedor LXZ1 '{}' es de tipo 'generico' y no contiene un módulo ejecutable auditable (usa 'lux inspeccionar' para ver su cabecera)",
            entrada
        )),
    }
}

pub(crate) fn auditar_archivo(entrada: &str, en_json: bool) -> Result<(), String> {
    if entrada.ends_with(".wasm") || entrada.ends_with(".luxb") || entrada.ends_with(".lxz") {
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
        if compresion::es_lxz1(&bytes) {
            if let Some(json) = auditar_lxz1_bytes(entrada, &bytes, en_json)? {
                println!("{}", json);
            }
            return Ok(());
        }
        if entrada.ends_with(".lxz") {
            return Err(format!(
                "El archivo '{}' no tiene cabecera válida de contenedor LXZ1",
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

pub(crate) fn imprimir_capacidades_y_advertencias_texto(caps: &ast::Capacidades) {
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

pub(crate) fn compilar_archivo(entrada: &str, salida: &str, modo_web: bool) -> Result<(), String> {
    compilar_archivo_con_firma(entrada, salida, modo_web, false, None, None)
}

pub(crate) fn compilar_archivo_con_firma(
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

pub(crate) fn compilar_archivo_con_opciones(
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
    pub(crate) notario_lux: Result<sello::EstadoSello, String>,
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
    let notario_lux = sello::verificar_notario_wasm(bytes, None);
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
        notario_lux,
        imports,
        exports,
        inconsistencias_permisos,
    })
}

pub(crate) fn imprimir_reporte(ruta: &str, r: &WasmReporte) {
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

pub(crate) fn leer_u32_leb(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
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

pub(crate) fn leer_cadena_wasm(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = leer_u32_leb(bytes, pos)? as usize;
    let fin = pos
        .checked_add(len)
        .ok_or("Desbordamiento en cadena WASM")?;
    let slice = bytes.get(*pos..fin).ok_or("Cadena WASM truncada")?;
    *pos = fin;
    String::from_utf8(slice.to_vec()).map_err(|_| "Cadena UTF-8 inválida en WASM".to_string())
}

pub(crate) fn saltar_limites(bytes: &[u8], pos: &mut usize) -> Result<(), String> {
    let flags = *bytes.get(*pos).ok_or("Límites WASM truncados")?;
    *pos += 1;
    let _ = leer_u32_leb(bytes, pos)?;
    if flags & 0x01 != 0 {
        let _ = leer_u32_leb(bytes, pos)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests_inspeccion_lxz1 {
    use super::*;
    use crate::compilar_fuente;

    #[test]
    fn test_inspeccionar_y_auditar_lxz1_wasm_y_corrupcion() {
        let codigo = r#"
pide consola
pide entorno "APP_ENV"
muestra "hola lxz1"
"#;
        let (wasm, _) = compilar_fuente(codigo).expect("debe compilar fuente");
        let lxz = compresion::comprimir_lxz1(&wasm, compresion::TipoPayloadLxz::Wasm, 3)
            .expect("debe comprimir en LXZ1");

        // Inspección en texto
        inspeccionar_lxz1_texto("app.lxz", &lxz).expect("inspeccionar LXZ1 WASM debe pasar");

        // Auditoría JSON
        let json = auditar_lxz1_bytes("app.lxz", &lxz, true)
            .expect("auditar LXZ1 WASM JSON debe pasar")
            .expect("debe retornar JSON");
        assert!(json.contains("\"formato\": \"lxz1_wasm\""), "{}", json);
        assert!(json.contains("\"riesgo\": \"MEDIO\""), "{}", json);
        assert!(json.contains("\"sha256_valido\": true"), "{}", json);
        assert!(json.contains("\"APP_ENV\""), "{}", json);

        // Alterar 1 byte debe fallar verificación SHA-256 / Zstd
        let mut corrupto = lxz.clone();
        let ultimo = corrupto.len() - 1;
        corrupto[ultimo] ^= 0xFF;
        assert!(inspeccionar_lxz1_texto("app.lxz", &corrupto).is_err());
        assert!(auditar_lxz1_bytes("app.lxz", &corrupto, true).is_err());
    }

    #[test]
    fn test_inspeccionar_y_auditar_lxz1_aot_lxa1_sin_depender_de_turbo() {
        let caps = ast::Capacidades {
            consola: true,
            sistema: true,
            sistema_libre: true,
            ..Default::default()
        };

        let payload_aot_sintetico = vec![0x7F, b'E', b'L', b'F', 0x02, 0x01, 0x01, 0x00];
        let envuelto = compresion::envolver_lxa1(&payload_aot_sintetico, &caps, true)
            .expect("debe envolver en LXA1");
        let lxz_aot =
            compresion::comprimir_lxz1(&envuelto, compresion::TipoPayloadLxz::AotCranelift, 3)
                .expect("debe comprimir AOT en LXZ1");

        inspeccionar_lxz1_texto("app_aot.lxz", &lxz_aot)
            .expect("inspeccionar LXZ1 AOT debe funcionar incluso sin --features turbo");

        let json = auditar_lxz1_bytes("app_aot.lxz", &lxz_aot, true)
            .expect("auditar LXZ1 AOT JSON debe funcionar sin --features turbo")
            .expect("debe retornar JSON");
        assert!(json.contains("\"formato\": \"lxz1_aot\""), "{}", json);
        assert!(json.contains("\"riesgo\": \"ALTO\""), "{}", json);
        assert!(json.contains("\"consume_fuel\": true"), "{}", json);
        assert!(json.contains("\"aot_bytes\": 8"), "{}", json);
        assert!(json.contains("pide sistema"), "{}", json);

        // Un artefacto AOT sin sobre LXA1 debe ser rechazado
        let aot_sin_lxa1 = compresion::comprimir_lxz1(
            &payload_aot_sintetico,
            compresion::TipoPayloadLxz::AotCranelift,
            3,
        )
        .unwrap();
        let err = auditar_lxz1_bytes("inseguro.lxz", &aot_sin_lxa1, true).unwrap_err();
        assert!(err.contains("LXA1"), "{}", err);

        // Firmar AOT LXZ1 con Ed25519 y verificar auditoría JSON + política estricta
        let id = luxnet::IdentidadLux::generar().expect("identidad Ed25519");
        let lxz_aot_firmado =
            crate::sello::firmar_lxz1(&lxz_aot, &id, "CARC3LT").expect("firmar AOT LXZ1");
        let json_firmado = auditar_lxz1_bytes("app_aot_firmado.lxz", &lxz_aot_firmado, true)
            .expect("auditar AOT firmado")
            .expect("JSON");
        assert!(
            json_firmado.contains("\"con_sello\": true"),
            "{}",
            json_firmado
        );
        assert!(
            json_firmado.contains("\"estado\": \"valido\""),
            "{}",
            json_firmado
        );
        assert!(
            json_firmado.contains("\"autor\": \"CARC3LT\""),
            "{}",
            json_firmado
        );

        let pol_ok = crate::cli::boveda::PoliticaFirmaWasm {
            exigir_firma: true,
            clave_publica: Some(*id.clave_publica()),
        };
        assert!(crate::cli::boveda::validar_sello_antes_de_cargar_lxz1(
            &lxz_aot,
            &pol_ok,
            "app_aot.lxz"
        )
        .is_err());
        crate::cli::boveda::validar_sello_antes_de_cargar_lxz1(
            &lxz_aot_firmado,
            &pol_ok,
            "app_aot_firmado.lxz",
        )
        .expect("AOT firmado con clave esperada debe pasar");
    }

    #[cfg(feature = "turbo")]
    #[test]
    fn test_auditar_e2e_archivo_aot_cranelift_real() {
        let codigo = "pide consola\nmuestra 123\n";
        let (wasm, caps) = compilar_fuente(codigo).expect("debe compilar");
        let (aot_lxz, _) = ejecutor::turbo::precompilar_aot_lxz1_con_caps(
            &wasm,
            &caps,
            ejecutor::LimitesEjecucion::desde_entorno(),
            3,
        )
        .expect("debe precompilar AOT");

        let ruta = std::env::temp_dir().join(format!("lux_audit_aot_{}.lxz", std::process::id()));
        fs::write(&ruta, &aot_lxz).unwrap();
        let ruta_str = ruta.to_string_lossy().to_string();

        auditar_archivo(&ruta_str, false).expect("auditar texto en archivo .lxz AOT real");
        let json = auditar_lxz1_bytes(&ruta_str, &aot_lxz, true)
            .expect("auditar JSON AOT real")
            .unwrap();
        assert!(json.contains("\"formato\": \"lxz1_aot\""), "{}", json);
        assert!(json.contains("\"riesgo\": \"BAJO\""), "{}", json);
        assert!(json.contains("\"consola\": true"), "{}", json);

        let _ = fs::remove_file(&ruta);
    }
}
