use crate::{capsula, luxnet, lxp, relay, sello};
use std::fs;

// ======================== GENERADOR WEB AUTOCONTENIDO ========================

pub(crate) fn generar_html(wasm_bytes: &[u8], permisos: &str) -> Result<(), String> {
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

pub(crate) fn ruta_base_luxnet() -> std::path::PathBuf {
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

pub(crate) fn extraer_flag_valor(args: &[String], nombre: &str) -> Result<Option<String>, String> {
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

pub(crate) fn tiene_flag(args: &[String], nombre: &str) -> bool {
    args.iter().any(|a| a == nombre)
}

pub(crate) fn posicionales_sin_flags(args: &[String], flags_con_valor: &[&str]) -> Vec<String> {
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

pub(crate) fn ejecutar_cli_identidad(args: &[String]) -> Result<(), String> {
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

pub(crate) fn ejecutar_cli_libreta(args: &[String]) -> Result<(), String> {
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

pub(crate) fn ejecutar_cli_relay(args: &[String]) -> Result<(), String> {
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

pub(crate) fn firmar_lxz1_automatico(
    lxz_bytes: &[u8],
    clave_explicita: Option<&std::path::Path>,
    autor_explicito: Option<&str>,
) -> Result<(Vec<u8>, String, String), String> {
    let clave_str = clave_explicita.map(|p| p.to_string_lossy().into_owned());
    let identidad = cargar_o_crear_identidad_cli(clave_str)?;
    let autor_env = env_autor_firma();
    let autor_final = autor_explicito
        .or(autor_env.as_deref())
        .unwrap_or(sello::AUTOR_POR_DEFECTO);
    let firmado = sello::firmar_lxz1(lxz_bytes, &identidad, autor_final)?;
    let id_firmante = format!("@{}", luxnet::a_hex(identidad.clave_publica()));
    Ok((firmado, id_firmante, autor_final.to_string()))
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

pub(crate) fn ejecutar_cli_publicar(args: &[String]) -> Result<(), String> {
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

pub(crate) fn ejecutar_cli_navegar(args: &[String]) -> Result<(), String> {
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
