use crate::cli::luxnet::{
    cargar_o_crear_identidad_cli, env_autor_firma, env_firmar_activo, firmar_wasm_automatico,
};
use crate::{
    boveda, boveda_remota, codegen, compilar_archivo_con_opciones, compilar_desde_archivo, luxnet,
    manifiesto, sello,
};
use std::fs;

#[derive(Debug, Clone, Default)]
pub(crate) struct PoliticaFirmaWasm {
    pub(crate) exigir_firma: bool,
    pub(crate) clave_publica: Option<[u8; 32]>,
}

impl PoliticaFirmaWasm {
    pub(crate) fn requiere_firma(&self) -> bool {
        self.exigir_firma || self.clave_publica.is_some()
    }
}

pub(crate) fn resolver_ruta_cli_en(raw: &str, dir_actual: &std::path::Path) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(raw);
    if p.is_relative() && dir_actual != std::path::Path::new(".") {
        dir_actual.join(p)
    } else {
        p
    }
}

#[derive(Debug, Default, Clone)]
pub(crate) struct SelectorCredencialCli {
    pub(crate) llave_archivo: Option<String>,
    pub(crate) llave_env: Option<String>,
    pub(crate) frase_env: Option<String>,
    pub(crate) llave_remota: Option<String>,
    pub(crate) servidor_pub: Option<String>,
    pub(crate) identidad_nodo: Option<String>,
    pub(crate) relay_boveda: Option<String>,
}

pub(crate) fn consumir_valor_unico(
    args: &[String],
    i: &mut usize,
    flag: &str,
    slot: &mut Option<String>,
) -> Result<(), String> {
    let val = args
        .get(*i + 1)
        .cloned()
        .ok_or_else(|| format!("Falta el valor tras {}", flag))?;
    if slot.is_some() {
        return Err(format!("Opción '{}' duplicada", flag));
    }
    *slot = Some(val);
    *i += 2;
    Ok(())
}

pub(crate) fn parsear_spec_pub_cli(
    spec: &str,
    dir_actual: &std::path::Path,
) -> Result<[u8; 32], String> {
    let trimmed = spec.trim();
    let sin_arroba = trimmed.strip_prefix('@').unwrap_or(trimmed);
    if trimmed.starts_with('@')
        || (sin_arroba.len() == 64 && sin_arroba.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return sello::parsear_clave_publica(trimmed);
    }
    let ruta = resolver_ruta_cli_en(trimmed, dir_actual);
    sello::parsear_clave_publica(&ruta.to_string_lossy())
}

impl SelectorCredencialCli {
    pub(crate) fn es_modo_remoto(&self) -> bool {
        self.llave_remota.is_some()
            || self.servidor_pub.is_some()
            || self.identidad_nodo.is_some()
            || self.relay_boveda.is_some()
    }

    pub(crate) fn intentar_consumir(
        &mut self,
        args: &[String],
        i: &mut usize,
    ) -> Result<bool, String> {
        let flag = args[*i].as_str();
        let slot = match flag {
            "--llave-archivo" => &mut self.llave_archivo,
            "--llave-env" => &mut self.llave_env,
            "--frase-env" => &mut self.frase_env,
            "--llave-remota" => &mut self.llave_remota,
            "--servidor-pub" => &mut self.servidor_pub,
            "--identidad-nodo" => &mut self.identidad_nodo,
            "--relay-boveda" => &mut self.relay_boveda,
            _ => return Ok(false),
        };
        consumir_valor_unico(args, i, flag, slot)?;
        Ok(true)
    }

    pub(crate) fn a_fuente_en(
        &self,
        dir_actual: &std::path::Path,
    ) -> Result<Option<boveda::FuenteCredencial>, String> {
        let locales = usize::from(self.llave_archivo.is_some())
            + usize::from(self.llave_env.is_some())
            + usize::from(self.frase_env.is_some());
        let hay_transporte_remoto = self.llave_remota.is_some() || self.relay_boveda.is_some();
        let hay_meta_remota = self.servidor_pub.is_some() || self.identidad_nodo.is_some();
        if locales > 1 || (locales > 0 && (hay_transporte_remoto || hay_meta_remota)) {
            return Err(
                "Especifica solo una credencial (--llave-archivo, --llave-env, --frase-env o modo remoto --llave-remota/--relay-boveda)"
                    .to_string(),
            );
        }
        if hay_transporte_remoto || hay_meta_remota {
            if !hay_transporte_remoto {
                return Err(
                    "Las opciones --servidor-pub / --identidad-nodo requieren --llave-remota o --relay-boveda"
                        .to_string(),
                );
            }
            let spec_pub = self.servidor_pub.as_deref().ok_or(
                "El desbloqueo remoto (--llave-remota / --relay-boveda) requiere --servidor-pub <@hex|ruta> para prevenir MITM",
            )?;
            let servidor_pub = parsear_spec_pub_cli(spec_pub, dir_actual)?;
            let identidad_nodo = self
                .identidad_nodo
                .as_deref()
                .map(|r| resolver_ruta_cli_en(r, dir_actual));
            return Ok(Some(boveda::FuenteCredencial::RemotaLxp {
                endpoint: self.llave_remota.clone().unwrap_or_default(),
                servidor_pub,
                identidad_nodo,
                relay: self.relay_boveda.clone(),
            }));
        }
        if let Some(ref ruta) = self.llave_archivo {
            Ok(Some(boveda::FuenteCredencial::LlaveArchivo(
                resolver_ruta_cli_en(ruta, dir_actual),
            )))
        } else if let Some(ref var) = self.llave_env {
            Ok(Some(boveda::FuenteCredencial::LlaveEnv(var.clone())))
        } else if let Some(ref var) = self.frase_env {
            Ok(Some(boveda::FuenteCredencial::FraseEnv(var.clone())))
        } else {
            Ok(None)
        }
    }
}

pub(crate) fn fuente_credencial_manifiesto(
    cfg: &manifiesto::ConfigResueltaProyecto,
) -> Result<Option<boveda::FuenteCredencial>, String> {
    if let Some(ref ruta) = cfg.llave_archivo {
        return Ok(Some(boveda::FuenteCredencial::LlaveArchivo(ruta.clone())));
    }
    if let Some(ref var) = cfg.llave_env {
        return Ok(Some(boveda::FuenteCredencial::LlaveEnv(var.clone())));
    }
    if let Some(ref var) = cfg.frase_env {
        return Ok(Some(boveda::FuenteCredencial::FraseEnv(var.clone())));
    }
    if cfg.llave_remota.is_some() || cfg.relay_boveda.is_some() {
        let spec_pub = cfg
            .servidor_boveda_pub
            .as_deref()
            .ok_or("El desbloqueo remoto en lux.toml requiere 'servidor_boveda_pub'")?;
        let servidor_pub = parsear_spec_pub_cli(spec_pub, &cfg.raiz_proyecto)?;
        return Ok(Some(boveda::FuenteCredencial::RemotaLxp {
            endpoint: cfg.llave_remota.clone().unwrap_or_default(),
            servidor_pub,
            identidad_nodo: cfg.identidad_nodo.clone(),
            relay: cfg.relay_boveda.clone(),
        }));
    }
    Ok(None)
}

pub(crate) fn modo_boveda_str(modo: boveda::ModoBoveda) -> &'static str {
    match modo {
        boveda::ModoBoveda::Llave256 => "Llave256",
        boveda::ModoBoveda::FrasePbkdf2 => "FrasePbkdf2",
    }
}

pub(crate) fn imprimir_reporte_boveda_texto(
    ruta: &str,
    info: &boveda::ReporteBoveda,
    clave_esperada: Option<&[u8; 32]>,
) {
    println!("Estado        : VÁLIDA (Bóveda .luxb Ed25519 + ChaCha20-Poly1305)");
    println!("Archivo       : {} (v{})", ruta, info.version);
    println!("Firma Ed25519 : VÁLIDA (verificada sin descifrar)");
    println!("Autor         : {}", info.autor);
    println!("ID firmante   : {}", info.id_firmante);
    println!("Clave pública : {}", luxnet::a_hex(&info.clave_pub_ed25519));
    println!("Modo          : {}", modo_boveda_str(info.modo));
    println!("Iteraciones   : {} (PBKDF2)", info.iteraciones_pbkdf2);
    println!("Bloque padding: {} bytes", info.tamano_bloque_padding);
    println!(
        "Permisos AAD  : {}",
        if info.permisos_aad.is_empty() {
            "(ninguno)"
        } else {
            &info.permisos_aad
        }
    );
    println!("Timestamp     : {} (Unix)", info.timestamp_unix);
    println!(
        "Ciphertext    : {} bytes (total bóveda: {} bytes)",
        info.tamano_ciphertext, info.tamano_total_boveda
    );
    if clave_esperada.is_some() {
        println!("Confianza     : coincide exactamente con la clave pública esperada");
    }
}

pub(crate) fn sellar_wasm_a_boveda_cli(
    wasm_bytes: &[u8],
    fuente: &boveda::FuenteCredencial,
    clave_explicita: Option<&std::path::Path>,
    autor_explicito: Option<&str>,
    entorno_extra: Option<&std::collections::BTreeMap<String, String>>,
) -> Result<(Vec<u8>, boveda::ReporteBoveda), String> {
    let cred = boveda::cargar_credencial_desde_fuente(fuente, entorno_extra)?;
    let clave_str = clave_explicita.map(|p| p.to_string_lossy().into_owned());
    let identidad = cargar_o_crear_identidad_cli(clave_str)?;
    let autor_env = env_autor_firma();
    let autor_final = autor_explicito
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or(autor_env.as_deref())
        .unwrap_or(sello::AUTOR_POR_DEFECTO);
    let opts = boveda::OpcionesBoveda {
        autor: autor_final.to_string(),
        ..boveda::OpcionesBoveda::default()
    };
    let bov_bytes = boveda::sellar_boveda(wasm_bytes, &identidad, cred.como_credencial()?, &opts)?;
    let rep = boveda::inspeccionar_boveda(&bov_bytes, None)?;
    Ok((bov_bytes, rep))
}

pub(crate) fn ejecutar_cli_boveda(args: &[String]) -> Result<(), String> {
    use std::io::Write;

    let Some(sub) = args.first().map(|s| s.as_str()) else {
        return Err(
            "Uso: lux boveda <generar-llave|sellar|servir|inspeccionar> [opciones]".to_string(),
        );
    };
    let resto = &args[1..];
    match sub {
        "--ayuda" | "-h" | "ayuda" => {
            println!(
                "Uso:\n  lux boveda generar-llave [-o <ruta>]\n  lux boveda sellar <entrada.wasm> -o <salida.luxb> (--llave-archivo <ruta> | --llave-env <VAR> | --frase-env <VAR>) [--clave <identidad.key>] [--autor <txt>]\n  lux boveda servir [--escuchar <host:p>] [--relay <host:p>] --llave-archivo <ruta> (--permitir <@hex|ruta>)+ [--huella <sha256> | --boveda <app.luxb>] [--clave <identidad.key>]\n  lux boveda inspeccionar <archivo.luxb> [--clave-publica <@hex|ruta>]"
            );
            Ok(())
        }
        "generar-llave" => {
            let mut salida: Option<String> = None;
            let mut i = 0usize;
            while i < resto.len() {
                match resto[i].as_str() {
                    "--ayuda" | "-h" => {
                        println!("Uso: lux boveda generar-llave [-o <ruta>]");
                        return Ok(());
                    }
                    "-o" | "--salida" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta tras -o/--salida")?;
                        salida = Some(val);
                        i += 2;
                    }
                    otro => {
                        return Err(format!(
                            "Argumento desconocido en 'lux boveda generar-llave': '{}'",
                            otro
                        ));
                    }
                }
            }
            let llave = boveda::generar_llave_256()?;
            if let Some(ruta) = salida {
                boveda::escribir_archivo_llave_seguro(
                    std::path::Path::new(&ruta),
                    llave.como_slice(),
                )?;
                println!(
                    "Llave de 256 bits generada y guardada (modo 0600) en: {}",
                    ruta
                );
            } else {
                let hex = boveda::codificar_llave_hex_secreta(llave.como_slice())?;
                let mut stdout = std::io::stdout().lock();
                stdout
                    .write_all(hex.como_slice())
                    .and_then(|_| stdout.write_all(b"\n"))
                    .map_err(|e| format!("Error escribiendo llave en stdout: {}", e))?;
            }
            Ok(())
        }
        "sellar" => {
            let mut entrada: Option<String> = None;
            let mut salida: Option<String> = None;
            let mut selector = SelectorCredencialCli::default();
            let mut clave: Option<String> = None;
            let mut autor: Option<String> = None;
            let mut i = 0usize;
            while i < resto.len() {
                if selector.intentar_consumir(resto, &mut i)? {
                    continue;
                }
                match resto[i].as_str() {
                    "--ayuda" | "-h" => {
                        println!(
                            "Uso: lux boveda sellar <entrada.wasm> -o <salida.luxb> (--llave-archivo <ruta> | --llave-env <VAR> | --frase-env <VAR>) [--clave <identidad.key>] [--autor <texto>]"
                        );
                        return Ok(());
                    }
                    "-o" | "--salida" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta tras -o/--salida")?;
                        salida = Some(val);
                        i += 2;
                    }
                    "--clave" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta la ruta tras --clave")?;
                        clave = Some(val);
                        i += 2;
                    }
                    "--autor" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta el nombre de autor tras --autor")?;
                        autor = Some(val);
                        i += 2;
                    }
                    arg if arg.starts_with('-') => {
                        return Err(format!(
                            "Opción desconocida en 'lux boveda sellar': '{}'",
                            arg
                        ));
                    }
                    arg => {
                        if entrada.is_none() {
                            entrada = Some(arg.to_string());
                        } else {
                            return Err(format!(
                                "Argumento inesperado en 'lux boveda sellar': '{}'",
                                arg
                            ));
                        }
                        i += 1;
                    }
                }
            }
            let ruta_entrada = entrada.ok_or(
                "Falta <entrada.wasm>. Uso: lux boveda sellar <entrada.wasm> -o <salida.luxb> (--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>)",
            )?;
            if selector.es_modo_remoto() {
                return Err(
                    "No se puede sellar un archivo nuevo con opciones de desbloqueo remoto; usa --llave-archivo, --llave-env o --frase-env"
                        .to_string(),
                );
            }
            let fuente = selector
                .a_fuente_en(std::path::Path::new("."))?
                .ok_or("Falta credencial para sellar bóveda (--llave-archivo, --llave-env o --frase-env)")?;
            let destino = salida.unwrap_or_else(|| {
                std::path::Path::new(&ruta_entrada)
                    .with_extension("luxb")
                    .to_string_lossy()
                    .into_owned()
            });
            if destino == ruta_entrada {
                return Err("La ruta de salida .luxb no puede ser igual a la entrada .wasm".to_string());
            }
            let wasm_bytes = fs::read(&ruta_entrada)
                .map_err(|e| format!("No se pudo leer '{}': {}", ruta_entrada, e))?;
            let (boveda_bytes, rep) = sellar_wasm_a_boveda_cli(
                &wasm_bytes,
                &fuente,
                clave.as_deref().map(std::path::Path::new),
                autor.as_deref(),
                None,
            )?;
            escribir_archivo_atomico(std::path::Path::new(&destino), &boveda_bytes)?;
            println!(
                "Bóveda .luxb sellada: {} ({} bytes)",
                destino,
                boveda_bytes.len()
            );
            imprimir_reporte_boveda_texto(&destino, &rep, None);
            Ok(())
        }
        "servir" => {
            let mut escuchar: Option<String> = None;
            let mut relay: Option<String> = None;
            let mut llave_archivo: Option<String> = None;
            let mut huella_hex: Option<String> = None;
            let mut boveda_path: Option<String> = None;
            let mut clave_srv: Option<String> = None;
            let mut permitidos_raw: Vec<String> = Vec::new();
            let mut i = 0usize;
            while i < resto.len() {
                match resto[i].as_str() {
                    "--ayuda" | "-h" => {
                        println!(
                            "Uso: lux boveda servir [--escuchar <host:puerto>] [--relay <host:puerto>] --llave-archivo <ruta> (--permitir <@hex|ruta>)+ [--huella <sha256_hex> | --boveda <app.luxb>] [--clave <identidad_servidor.key>]"
                        );
                        return Ok(());
                    }
                    "--escuchar" => consumir_valor_unico(resto, &mut i, "--escuchar", &mut escuchar)?,
                    "--relay" => consumir_valor_unico(resto, &mut i, "--relay", &mut relay)?,
                    "--llave-archivo" => {
                        consumir_valor_unico(resto, &mut i, "--llave-archivo", &mut llave_archivo)?
                    }
                    "--huella" => consumir_valor_unico(resto, &mut i, "--huella", &mut huella_hex)?,
                    "--boveda" => consumir_valor_unico(resto, &mut i, "--boveda", &mut boveda_path)?,
                    "--clave" => consumir_valor_unico(resto, &mut i, "--clave", &mut clave_srv)?,
                    "--permitir" => {
                        let val = resto
                            .get(i + 1)
                            .cloned()
                            .ok_or("Falta clave pública o ruta tras --permitir")?;
                        permitidos_raw.push(val);
                        i += 2;
                    }
                    otro => {
                        return Err(format!(
                            "Opción desconocida en 'lux boveda servir': '{}'",
                            otro
                        ));
                    }
                }
            }
            if escuchar.is_none() && relay.is_none() {
                return Err(
                    "Uso: lux boveda servir requiere --escuchar <host:puerto> y/o --relay <host:puerto>"
                        .to_string(),
                );
            }
            let ruta_llave = llave_archivo
                .ok_or("Falta '--llave-archivo <ruta>' en 'lux boveda servir'")?;
            if permitidos_raw.is_empty() {
                return Err(
                    "Política deny-by-default: 'lux boveda servir' requiere al menos un '--permitir <pub_ed25519_hex|ruta>'"
                        .to_string(),
                );
            }
            if huella_hex.is_some() && boveda_path.is_some() {
                return Err("Especifica '--huella' o '--boveda', no ambos".to_string());
            }

            let mut permitidos = std::collections::HashSet::new();
            for spec in &permitidos_raw {
                let pk = parsear_spec_pub_cli(spec, std::path::Path::new("."))?;
                permitidos.insert(pk);
            }

            let huella_efectiva: Option<String> = if let Some(ref ruta_bov) = boveda_path {
                let bytes_bov = fs::read(ruta_bov).map_err(|e| {
                    format!(
                        "No se pudo leer la bóveda '{}' para calcular huella: {}",
                        ruta_bov, e
                    )
                })?;
                let _ = boveda::inspeccionar_boveda(&bytes_bov, None)?;
                Some(boveda::huella_boveda_sha256(&bytes_bov))
            } else if let Some(ref h) = huella_hex {
                Some(boveda_remota::normalizar_huella_sha256(h)?)
            } else {
                None
            };

            let llave = boveda::leer_archivo_llave_seguro(std::path::Path::new(&ruta_llave))?;
            let identidad = std::sync::Arc::new(cargar_o_crear_identidad_cli(clave_srv)?);
            let mut registro = boveda_remota::RegistroBovedaRemota::nuevo();
            let huella_registrada =
                registro.registrar(huella_efectiva.as_deref(), llave, permitidos)?;

            let srv = boveda_remota::ServidorBovedaLxp::iniciar_con_opciones(
                escuchar.as_deref(),
                relay.as_deref(),
                std::sync::Arc::clone(&identidad),
                registro,
                boveda_remota::ConfigServidorBovedaLxp::default(),
            )?;

            println!("=== Servidor Soberano de Bóveda Lux LXP/2 ===");
            if let Some(addr) = srv.direccion_local() {
                println!("Escuchando en    : {}", addr);
            }
            if let Some(ref r) = relay {
                println!("Relay conectado  : {}", r);
            }
            println!("Identidad pub    : {}", identidad.id());
            println!("Huella vinculada : {}", huella_registrada);
            println!("Nodos permitidos : {}", permitidos_raw.len());
            let _ = std::io::stdout().flush();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        "inspeccionar" => ejecutar_cli_verificar(resto),
        otro => Err(format!(
            "Subcomando desconocido en 'lux boveda': '{}' (usa generar-llave, sellar, servir o inspeccionar)",
            otro
        )),
    }
}

pub(crate) fn ejecutar_cli_compilar(args: &[String]) -> Result<(), String> {
    let mut firmar = false;
    let mut blindar = false;
    let mut selector = SelectorCredencialCli::default();
    let mut clave: Option<String> = None;
    let mut autor: Option<String> = None;
    let mut salida_flag: Option<String> = None;
    let mut target = codegen::TargetCompilacion::Wasm;
    let mut posicionales = Vec::new();
    let mut i = 0usize;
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
                target = codegen::TargetCompilacion::desde_str(&val)?;
                i += 2;
            }
            arg if arg.starts_with("--target=") => {
                let val = arg.trim_start_matches("--target=");
                target = codegen::TargetCompilacion::desde_str(val)?;
                i += 1;
            }
            "--firmar" => {
                firmar = true;
                i += 1;
            }
            "--blindar" => {
                blindar = true;
                i += 1;
            }
            "-o" | "--salida" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de salida tras -o/--salida")?;
                salida_flag = Some(val);
                i += 2;
            }
            "--clave" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de clave privada tras --clave")?;
                clave = Some(val);
                i += 2;
            }
            "--autor" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el texto de autor tras --autor")?;
                autor = Some(val);
                i += 2;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opción desconocida para 'lux compilar': '{}'", arg));
            }
            arg => {
                posicionales.push(arg.to_string());
                i += 1;
            }
        }
    }
    if selector.es_modo_remoto() {
        return Err(
            "Las opciones de desbloqueo remoto (--llave-remota, --servidor-pub, --identidad-nodo, --relay-boveda) son solo para ejecutar/correr bóvedas .luxb"
                .to_string(),
        );
    }
    let fuente_cred = selector.a_fuente_en(std::path::Path::new("."))?;
    if !blindar && fuente_cred.is_some() {
        return Err(
            "Las opciones --llave-archivo, --llave-env y --frase-env en 'lux compilar' requieren --blindar"
                .to_string(),
        );
    }
    if blindar && fuente_cred.is_none() {
        return Err(
            "La opción '--blindar' requiere una credencial (--llave-archivo, --llave-env o --frase-env)"
                .to_string(),
        );
    }
    if target == codegen::TargetCompilacion::Edge && blindar {
        return Err(
            "Las opciones '--target edge' y '--blindar' son incompatibles (.luxb requiere ejecutor nativo, no puente ESM)"
                .to_string(),
        );
    }
    if !firmar && env_firmar_activo() == Some(true) {
        firmar = true;
    }
    if !firmar && !blindar && (clave.is_some() || autor.is_some()) {
        return Err(
            "Las opciones --clave y --autor en 'lux compilar' requieren --firmar o --blindar"
                .to_string(),
        );
    }
    let entrada = posicionales
        .first()
        .cloned()
        .unwrap_or_else(|| "programa.lux".to_string());
    let salida = if let Some(s) = salida_flag {
        s
    } else if let Some(s_pos) = posicionales.get(1) {
        if blindar && !s_pos.ends_with(".luxb") {
            std::path::Path::new(s_pos)
                .with_extension("luxb")
                .to_string_lossy()
                .into_owned()
        } else {
            s_pos.clone()
        }
    } else if blindar {
        "salida.luxb".to_string()
    } else {
        "salida.wasm".to_string()
    };

    if let Some(ref fuente) = fuente_cred {
        println!("1. Cargando módulos y parseando {}...", entrada);
        println!("2. Verificando tipos y permisos (pide)...");
        println!("3. Compilando y blindando en bóveda .luxb...");
        let (mut wasm_bytes, caps) = compilar_desde_archivo(&entrada)?;
        if firmar {
            let (firmado, _, _) = firmar_wasm_automatico(
                &wasm_bytes,
                clave.as_deref().map(std::path::Path::new),
                autor.as_deref(),
            )?;
            wasm_bytes = firmado;
        }
        let (boveda_bytes, rep) = sellar_wasm_a_boveda_cli(
            &wasm_bytes,
            fuente,
            clave.as_deref().map(std::path::Path::new),
            autor.as_deref(),
            None,
        )?;
        boveda::limpiar_memoria_volatil(&mut wasm_bytes);
        escribir_archivo_atomico(std::path::Path::new(&salida), &boveda_bytes)?;
        let resumen = caps.serializar_permisos();
        println!(
            "¡Listo! Bóveda .luxb generada en {} ({} bytes) | Permisos: {}",
            salida,
            boveda_bytes.len(),
            resumen
        );
        println!(
            "Bóveda .luxb sellada: autor='{}' | firmante={} | modo={}",
            rep.autor,
            rep.id_firmante,
            modo_boveda_str(rep.modo)
        );
        Ok(())
    } else {
        if target == codegen::TargetCompilacion::Edge
            && salida.to_ascii_lowercase().ends_with(".luxb")
        {
            return Err(
                "No se puede usar salida '.luxb' con '--target edge'; especifica un destino '.wasm'"
                    .to_string(),
            );
        }
        compilar_archivo_con_opciones(
            &entrada,
            &salida,
            false,
            firmar,
            clave.as_deref(),
            autor.as_deref(),
            target,
        )
    }
}

pub(crate) fn validar_sello_antes_de_cargar_wasm(
    bytes: &[u8],
    politica: &PoliticaFirmaWasm,
    ruta: &str,
) -> Result<(), String> {
    match sello::verificar_wasm(bytes, politica.clave_publica.as_ref())? {
        sello::EstadoSello::Valido(_) => Ok(()),
        sello::EstadoSello::SinSello => {
            if politica.requiere_firma() {
                Err(format!(
                    "Ejecución bloqueada: '{}' no tiene firma criptográfica Ed25519 (sección '{}' ausente)",
                    ruta,
                    sello::SECCION_SELLO
                ))
            } else {
                Ok(())
            }
        }
    }
}

pub(crate) fn validar_sello_antes_de_cargar_lxz1(
    bytes: &[u8],
    politica: &PoliticaFirmaWasm,
    ruta: &str,
) -> Result<(), String> {
    match sello::verificar_lxz1(bytes, politica.clave_publica.as_ref())? {
        sello::EstadoSello::Valido(_) => Ok(()),
        sello::EstadoSello::SinSello => {
            if politica.requiere_firma() {
                Err(format!(
                    "Ejecución bloqueada: '{}' no tiene firma criptográfica Ed25519 (sello LXZ1 ausente)",
                    ruta
                ))
            } else {
                Ok(())
            }
        }
    }
}

pub(crate) fn escribir_archivo_atomico(
    destino: &std::path::Path,
    bytes: &[u8],
) -> Result<(), String> {
    let padre = destino
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let nombre = destino
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("modulo.wasm");
    let tmp = padre.join(format!(".{}.tmp.{}", nombre, std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| {
        format!(
            "No se pudo escribir archivo temporal '{}': {}",
            tmp.display(),
            e
        )
    })?;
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

pub(crate) fn ejecutar_cli_firmar(args: &[String]) -> Result<(), String> {
    let mut archivo: Option<String> = None;
    let mut clave: Option<String> = None;
    let mut autor: Option<String> = None;
    let mut salida: Option<String> = None;
    let mut i = 0usize;

    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux firmar <archivo.wasm|.lxz> [--clave <ruta>] [--autor <texto>] [--salida <ruta>]"
                );
                return Ok(());
            }
            "--clave" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de clave privada tras --clave")?;
                clave = Some(val);
                i += 2;
            }
            "--autor" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta el nombre de autor tras --autor")?;
                autor = Some(val);
                i += 2;
            }
            "--salida" | "-o" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la ruta de salida tras --salida")?;
                salida = Some(val);
                i += 2;
            }
            arg if arg.starts_with("--") => {
                return Err(format!("Opción desconocida para 'lux firmar': '{}'", arg));
            }
            arg => {
                if archivo.is_none() {
                    archivo = Some(arg.to_string());
                } else {
                    return Err(format!("Argumento inesperado en 'lux firmar': '{}'", arg));
                }
                i += 1;
            }
        }
    }

    let ruta_entrada = archivo.ok_or(
        "Uso: lux firmar <archivo.wasm|.lxz> [--clave <ruta>] [--autor <texto>] [--salida <ruta>]",
    )?;
    let bytes = fs::read(&ruta_entrada)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta_entrada, e))?;
    let identidad = cargar_o_crear_identidad_cli(clave)?;
    let autor_final = autor.as_deref().unwrap_or(sello::AUTOR_POR_DEFECTO);
    let destino = salida.unwrap_or_else(|| ruta_entrada.clone());

    if crate::compresion::es_lxz1(&bytes) {
        let (cab, _) = crate::compresion::descomprimir_lxz1(&bytes)?;
        let firmado = sello::firmar_lxz1(&bytes, &identidad, autor_final)?;
        escribir_archivo_atomico(std::path::Path::new(&destino), &firmado)?;
        if let sello::EstadoSello::Valido(info) = sello::verificar_lxz1(&firmado, None)? {
            println!(
                "Contenedor LXZ1 ({}) firmado: {} ({} bytes)",
                cab.tipo.como_str(),
                destino,
                firmado.len()
            );
            println!("  Autor       : {}", info.autor);
            println!("  ID firmante : {}", info.id_firmante);
            println!("  Timestamp   : {} (Unix)", info.timestamp_unix);
            println!("  SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
        }
        return Ok(());
    }
    if ruta_entrada.ends_with(".lxz") {
        return Err(format!(
            "El archivo '{}' no tiene cabecera válida de contenedor LXZ1",
            ruta_entrada
        ));
    }

    let firmado = sello::firmar_wasm(&bytes, &identidad, autor_final)?;
    escribir_archivo_atomico(std::path::Path::new(&destino), &firmado)?;

    if let sello::EstadoSello::Valido(info) = sello::verificar_wasm(&firmado, None)? {
        println!(
            "Binario WASM firmado: {} ({} bytes)",
            destino,
            firmado.len()
        );
        println!("  Autor       : {}", info.autor);
        println!("  ID firmante : {}", info.id_firmante);
        println!("  Timestamp   : {} (Unix)", info.timestamp_unix);
        println!("  SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
    }
    Ok(())
}

pub(crate) fn ejecutar_cli_verificar(args: &[String]) -> Result<(), String> {
    let mut archivo: Option<String> = None;
    let mut clave_pub_spec: Option<String> = None;
    let mut i = 0usize;

    while i < args.len() {
        match args[i].as_str() {
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux verificar <archivo.wasm|.lxz|.luxb> [--clave-publica <@hex|hex|ruta>]"
                );
                return Ok(());
            }
            "--clave-publica" => {
                let val = args
                    .get(i + 1)
                    .cloned()
                    .ok_or("Falta la clave pública o ruta tras --clave-publica")?;
                clave_pub_spec = Some(val);
                i += 2;
            }
            arg if arg.starts_with("--") => {
                return Err(format!(
                    "Opción desconocida para 'lux verificar': '{}'",
                    arg
                ));
            }
            arg => {
                if archivo.is_none() {
                    archivo = Some(arg.to_string());
                } else {
                    return Err(format!(
                        "Argumento inesperado en 'lux verificar': '{}'",
                        arg
                    ));
                }
                i += 1;
            }
        }
    }

    let ruta = archivo
        .ok_or("Uso: lux verificar <archivo.wasm|.lxz|.luxb> [--clave-publica <@hex|hex|ruta>]")?;
    let clave_esperada = clave_pub_spec
        .as_deref()
        .map(sello::parsear_clave_publica)
        .transpose()?;
    let bytes = fs::read(&ruta).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;

    if boveda::es_boveda_lux(&bytes) {
        let info = boveda::inspeccionar_boveda(&bytes, clave_esperada.as_ref())?;
        imprimir_reporte_boveda_texto(&ruta, &info, clave_esperada.as_ref());
        if clave_esperada.is_none() {
            println!(
                "Nota          : se verificó integridad Ed25519 con la clave incrustada; pasa --clave-publica <@hex|ruta> para validar una identidad confiable"
            );
        }
        return Ok(());
    }
    if ruta.ends_with(".luxb") {
        return Err(format!(
            "El archivo '{}' no tiene cabecera válida .luxb",
            ruta
        ));
    }

    if crate::compresion::es_lxz1(&bytes) {
        let estado_lxz = sello::verificar_lxz1(&bytes, clave_esperada.as_ref())?;
        let (cab, datos) = crate::compresion::descomprimir_lxz1(&bytes)?;
        let info = match cab.tipo {
            crate::compresion::TipoPayloadLxz::Wasm => {
                let estado_wasm = sello::verificar_wasm(&datos, clave_esperada.as_ref())?;
                match (estado_lxz, estado_wasm) {
                    (sello::EstadoSello::Valido(info), _) => info,
                    (sello::EstadoSello::SinSello, sello::EstadoSello::Valido(info)) => info,
                    (sello::EstadoSello::SinSello, sello::EstadoSello::SinSello) => {
                        return Err(format!(
                            "El archivo LXZ1 '{}' no tiene sello criptográfico Ed25519 (ni sello LXZ1 ni sección '{}')",
                            ruta,
                            sello::SECCION_SELLO
                        ));
                    }
                }
            }
            _ => match estado_lxz {
                sello::EstadoSello::Valido(info) => info,
                sello::EstadoSello::SinSello => {
                    return Err(format!(
                        "El archivo LXZ1 '{}' no tiene sello criptográfico Ed25519",
                        ruta
                    ));
                }
            },
        };
        println!(
            "Estado      : VÁLIDO (Ed25519 + SHA-256 | LXZ1 {})",
            cab.tipo.como_str()
        );
        println!("Archivo     : {}", ruta);
        println!("Autor       : {}", info.autor);
        println!("ID firmante : {}", info.id_firmante);
        println!("SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
        println!("Timestamp   : {} (Unix)", info.timestamp_unix);
        if clave_esperada.is_some() {
            println!("Confianza   : coincide exactamente con la clave pública esperada");
        } else {
            println!(
                "Nota        : se verificó integridad con la clave incrustada; pasa --clave-publica <@hex|ruta> para validar una identidad confiable"
            );
        }
        return Ok(());
    }
    if ruta.ends_with(".lxz") {
        return Err(format!(
            "El archivo '{}' no tiene cabecera válida de contenedor LXZ1",
            ruta
        ));
    }

    match sello::verificar_wasm(&bytes, clave_esperada.as_ref())? {
        sello::EstadoSello::SinSello => Err(format!(
            "El archivo '{}' no tiene sello criptográfico Ed25519 (sección '{}' ausente)",
            ruta,
            sello::SECCION_SELLO
        )),
        sello::EstadoSello::Valido(info) => {
            println!("Estado      : VÁLIDO (Ed25519 + SHA-256)");
            println!("Archivo     : {}", ruta);
            println!("Autor       : {}", info.autor);
            println!("ID firmante : {}", info.id_firmante);
            println!("SHA-256     : {}", luxnet::a_hex(&info.sha256_contenido));
            println!("Timestamp   : {} (Unix)", info.timestamp_unix);
            if clave_esperada.is_some() {
                println!("Confianza   : coincide exactamente con la clave pública esperada");
            } else {
                println!(
                    "Nota        : se verificó integridad con la clave incrustada; pasa --clave-publica <@hex|ruta> para validar una identidad confiable"
                );
            }
            Ok(())
        }
    }
}
