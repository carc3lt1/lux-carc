use crate::ast::{Capacidades, Expr, Sentencia, Tipo};
use crate::ejecutor::{self, ConfigEjecucion, LimitesEjecucion};
use crate::{cargador, codegen, diagnostico, manifiesto, parser, verificador};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

const MARCADOR_TURNO: &str = "__LUX_REPL_TURNO__";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccionMeta {
    Salir,
    Mensaje(String),
}

#[derive(Debug, Clone)]
pub struct SesionRepl {
    pub permisos: Vec<String>,
    pub definiciones: Vec<String>,
    pub sentencias_estado: Vec<String>,
    pub config: ConfigEjecucion,
    permisos_base: Vec<String>,
    permisos_permitidos: Option<Vec<String>>,
}

impl Default for SesionRepl {
    fn default() -> Self {
        Self::nueva()
    }
}

impl SesionRepl {
    pub fn nueva() -> Self {
        Self::con_config(ConfigEjecucion {
            limites: LimitesEjecucion::desde_entorno(),
            entorno: BTreeMap::new(),
        })
    }

    pub fn con_config(config: ConfigEjecucion) -> Self {
        let permisos_base = vec!["pide consola".to_string()];
        Self {
            permisos: permisos_base.clone(),
            definiciones: Vec::new(),
            sentencias_estado: Vec::new(),
            config,
            permisos_base,
            permisos_permitidos: None,
        }
    }

    pub fn con_politica_permisos(mut self, permitidos: Option<Vec<String>>) -> Self {
        self.permisos_permitidos = permitidos;
        self
    }

    pub fn codigo_completo(&self) -> String {
        ensamblar_fuente(&self.permisos, &self.definiciones, &self.sentencias_estado)
    }

    /// Agrega una capacidad a la sesión (acepta `tiempo`, `red("127.0.0.1")`,
    /// `red "127.0.0.1"` o `pide ...`) validando antes de confirmar.
    pub fn agregar_permiso(&mut self, espec: &str) -> Result<bool, String> {
        let declaracion = normalizar_espec_pide(espec)?;
        let segs = parser::parsear_segmentos(&declaracion)?;
        if segs.len() != 1 {
            return Err("Se esperaba una única declaración de capacidad".to_string());
        }
        let (sent, _) = &segs[0];
        let canon = match sent {
            Sentencia::Pide {
                capacidad, recurso, ..
            } => formatear_pide(capacidad, recurso.as_deref()),
            _ => {
                return Err(format!(
                    "Declaración de capacidad inválida: '{}'",
                    espec.trim()
                ))
            }
        };

        if self.permisos.iter().any(|p| p == &canon) {
            // Validar de todas formas contra política si aplica
            let codigo = self.codigo_completo();
            let _ = self.compilar_y_validar(&codigo)?;
            return Ok(false);
        }

        let mut cand_permisos = self.permisos.clone();
        cand_permisos.push(canon);
        let codigo = ensamblar_fuente(&cand_permisos, &self.definiciones, &self.sentencias_estado);
        let _ = self.compilar_y_validar(&codigo)?;
        self.permisos = cand_permisos;
        Ok(true)
    }

    /// Infiere el tipo estático real de una expresión en el contexto de la sesión actual sin ejecutar WASM.
    pub fn inferir_tipo_expresion(&self, expr_src: &str) -> Result<String, String> {
        let expr_limpia = expr_src.trim();
        if expr_limpia.is_empty() {
            return Err("Uso: :tipo <expresión>".to_string());
        }
        let expr = parser::parsear_expresion(expr_limpia)?;
        let (tipo, _) = self.inferir_tipo_ast(&expr)?;
        Ok(tipo.to_string())
    }

    fn inferir_tipo_ast(&self, expr: &Expr) -> Result<(Tipo, crate::ast::Programa), String> {
        let base_src = self.codigo_completo();
        let programa = cargador::cargar_desde_codigo(&base_src, None)
            .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(&base_src), false))?;
        let caps = verificador::verificar(&programa)
            .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(&base_src), false))?;
        manifiesto::validar_permisos_contra_politica(&caps, self.permisos_permitidos.as_deref())?;
        let tipo = verificador::inferir_tipo_expresion(&programa, expr)?;
        Ok((tipo, programa))
    }

    /// Evalúa una entrada Lux (capacidad, definición, sentencia o expresión) con rollback ante cualquier error.
    pub fn evaluar_entrada(&mut self, entrada: &str) -> Result<String, String> {
        let trimmed = entrada.trim();
        if trimmed.is_empty() {
            return Ok(String::new());
        }

        if trimmed.starts_with(':') {
            return match self.ejecutar_meta_comando(trimmed)? {
                AccionMeta::Salir => Ok(String::new()),
                AccionMeta::Mensaje(m) => Ok(m),
            };
        }

        // Si es una expresión pura (incluye llamadas tipo `doble(x)` o `agregar(xs, 1)`)
        if let Ok(expr) = parser::parsear_expresion(trimmed) {
            return self.evaluar_como_expresion(trimmed, &expr);
        }

        // En caso contrario, parsear como una o más sentencias
        let segmentos = match parser::parsear_segmentos(trimmed) {
            Ok(s) => s,
            Err(err_prog) => {
                // Si parece expresión fallida y no empieza con palabra clave de sentencia, reportar error claro
                return Err(diagnostico::formatear_error_cli(
                    &err_prog,
                    None,
                    Some(trimmed),
                    false,
                ));
            }
        };

        if segmentos.is_empty() {
            return Ok(String::new());
        }

        if segmentos.len() == 1 {
            let (sent, fuente) = &segmentos[0];
            return self.evaluar_sentencia_unica(sent, fuente);
        }

        // Transacción atómica para múltiples sentencias en el mismo turno
        let mut candidato = self.clone();
        let mut salidas = Vec::new();
        for (sent, fuente) in &segmentos {
            let out = candidato.evaluar_sentencia_unica(sent, fuente)?;
            if !out.is_empty() {
                salidas.push(out);
            }
        }
        *self = candidato;
        Ok(salidas.join("\n"))
    }

    fn evaluar_como_expresion(&mut self, expr_src: &str, expr: &Expr) -> Result<String, String> {
        let (tipo, programa) = self.inferir_tipo_ast(expr)?;
        if tipo == Tipo::Vacio {
            let mut sents = self.sentencias_estado.clone();
            sents.push(format!("muestra \"{}\"", MARCADOR_TURNO));
            sents.push(expr_src.to_string());
            let codigo = ensamblar_fuente(&self.permisos, &self.definiciones, &sents);
            let salida = self.ejecutar_turno_codigo(&codigo)?;
            self.sentencias_estado.push(expr_src.to_string());
            return Ok(salida);
        }

        let bloque_muestra = construir_bloque_impresion_expr(expr_src, &tipo, &programa);
        let mut sents = self.sentencias_estado.clone();
        sents.push(format!("muestra \"{}\"", MARCADOR_TURNO));
        sents.extend(bloque_muestra);
        let codigo = ensamblar_fuente(&self.permisos, &self.definiciones, &sents);
        self.ejecutar_turno_codigo(&codigo)
    }

    fn evaluar_sentencia_unica(
        &mut self,
        sent: &Sentencia,
        fuente: &str,
    ) -> Result<String, String> {
        match sent {
            Sentencia::Pide {
                capacidad, recurso, ..
            } => {
                let canon = formatear_pide(capacidad, recurso.as_deref());
                let mut cand_permisos = self.permisos.clone();
                if !cand_permisos.iter().any(|p| p == &canon) {
                    cand_permisos.push(canon);
                }
                let codigo =
                    ensamblar_fuente(&cand_permisos, &self.definiciones, &self.sentencias_estado);
                let _ = self.compilar_y_validar(&codigo)?;
                self.permisos = cand_permisos;
                Ok(String::new())
            }
            Sentencia::Funcion { .. }
            | Sentencia::Estructura { .. }
            | Sentencia::Importar { .. } => {
                let mut cand_defs = self.definiciones.clone();
                cand_defs.push(fuente.to_string());
                let mut cand_sents = self.sentencias_estado.clone();
                cand_sents.push(format!("muestra \"{}\"", MARCADOR_TURNO));
                let codigo = ensamblar_fuente(&self.permisos, &cand_defs, &cand_sents);
                let _ = self.ejecutar_turno_codigo(&codigo)?;
                self.definiciones = cand_defs;
                Ok(String::new())
            }
            Sentencia::Muestra { .. } => {
                let mut sents = self.sentencias_estado.clone();
                sents.push(format!("muestra \"{}\"", MARCADOR_TURNO));
                sents.push(fuente.to_string());
                let codigo = ensamblar_fuente(&self.permisos, &self.definiciones, &sents);
                self.ejecutar_turno_codigo(&codigo)
            }
            _ => {
                let mut sents = self.sentencias_estado.clone();
                sents.push(format!("muestra \"{}\"", MARCADOR_TURNO));
                sents.push(fuente.to_string());
                let codigo = ensamblar_fuente(&self.permisos, &self.definiciones, &sents);
                let salida = self.ejecutar_turno_codigo(&codigo)?;
                self.sentencias_estado.push(fuente.to_string());
                Ok(salida)
            }
        }
    }

    pub fn ejecutar_meta_comando(&mut self, linea: &str) -> Result<AccionMeta, String> {
        let trimmed = linea.trim();
        let (cmd, arg) = match trimmed.find(char::is_whitespace) {
            Some(idx) => (&trimmed[..idx], trimmed[idx..].trim()),
            None => (trimmed, ""),
        };

        match cmd {
            ":ayuda" | ":h" | ":?" => Ok(AccionMeta::Mensaje(texto_ayuda_repl())),
            ":salir" | ":q" => Ok(AccionMeta::Salir),
            ":limpiar" | ":reiniciar" => {
                self.definiciones.clear();
                self.sentencias_estado.clear();
                self.permisos = self.permisos_base.clone();
                Ok(AccionMeta::Mensaje("Sesión reiniciada.".to_string()))
            }
            ":codigo" => Ok(AccionMeta::Mensaje(self.codigo_completo())),
            ":pide" => {
                if arg.is_empty() {
                    return Err(
                        "Uso: :pide <capacidad> (ej: :pide tiempo o :pide red(\"127.0.0.1\"))"
                            .to_string(),
                    );
                }
                let agregado = self.agregar_permiso(arg)?;
                if agregado {
                    Ok(AccionMeta::Mensaje(format!("Capacidad agregada: {}", arg)))
                } else {
                    Ok(AccionMeta::Mensaje(format!(
                        "La capacidad ya estaba activa: {}",
                        arg
                    )))
                }
            }
            ":tipo" => {
                let tipo = self.inferir_tipo_expresion(arg)?;
                Ok(AccionMeta::Mensaje(tipo))
            }
            ":cargar" => {
                let ruta = limpiar_ruta_arg(arg, ":cargar <ruta.lux>")?;
                let out = self.cargar_archivo(&ruta)?;
                if out.is_empty() {
                    Ok(AccionMeta::Mensaje(format!("Cargado: {}", ruta)))
                } else {
                    Ok(AccionMeta::Mensaje(out))
                }
            }
            ":guardar" => {
                let ruta = limpiar_ruta_arg(arg, ":guardar <ruta.lux>")?;
                self.guardar_archivo(&ruta)?;
                Ok(AccionMeta::Mensaje(format!("Guardado en '{}'", ruta)))
            }
            otro => Err(format!(
                "Comando REPL desconocido: '{}'. Usa :ayuda para ver los comandos disponibles.",
                otro
            )),
        }
    }

    pub fn cargar_archivo(&mut self, ruta: &str) -> Result<String, String> {
        let path = Path::new(ruta);
        let contenido =
            fs::read_to_string(path).map_err(|e| format!("No se pudo leer '{}': {}", ruta, e))?;
        let dir_archivo = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));

        let segmentos = parser::parsear_segmentos(&contenido).map_err(|e| {
            diagnostico::formatear_error_cli(&e, Some(ruta), Some(&contenido), false)
        })?;
        let mut candidato = self.clone();
        let mut salidas = Vec::new();

        for (sent, fuente) in segmentos {
            let fuente_resuelta = match &sent {
                Sentencia::Importar {
                    ruta: imp, alias, ..
                } => {
                    let imp_path = Path::new(imp);
                    if imp_path.is_relative() {
                        let res = dir_archivo.join(imp_path);
                        if let Ok(canon) = fs::canonicalize(&res) {
                            match alias {
                                Some(a) => format!(
                                    "importar \"{}\" como {}",
                                    escapar_texto_lux(&canon.to_string_lossy()),
                                    a
                                ),
                                None => format!(
                                    "importar \"{}\"",
                                    escapar_texto_lux(&canon.to_string_lossy())
                                ),
                            }
                        } else {
                            fuente
                        }
                    } else {
                        fuente
                    }
                }
                _ => fuente,
            };
            let out = candidato.evaluar_sentencia_unica(&sent, &fuente_resuelta)?;
            if !out.is_empty() {
                salidas.push(out);
            }
        }

        // Asegurar validación completa del archivo acumulado antes de commitear
        let codigo_final = candidato.codigo_completo();
        let _ = candidato.compilar_y_validar(&codigo_final)?;
        *self = candidato;
        Ok(salidas.join("\n"))
    }

    pub fn guardar_archivo(&self, ruta: &str) -> Result<(), String> {
        let mut contenido = self.codigo_completo();
        if !contenido.is_empty() && !contenido.ends_with('\n') {
            contenido.push('\n');
        }
        fs::write(ruta, contenido).map_err(|e| format!("No se pudo guardar '{}': {}", ruta, e))
    }

    fn compilar_y_validar(&self, codigo: &str) -> Result<(Vec<u8>, Capacidades), String> {
        let programa = cargador::cargar_desde_codigo(codigo, None)
            .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(codigo), false))?;
        let caps = verificador::verificar(&programa)
            .map_err(|e| diagnostico::formatear_error_cli(&e, None, Some(codigo), false))?;
        manifiesto::validar_permisos_contra_politica(&caps, self.permisos_permitidos.as_deref())?;
        let wasm = codegen::compilar(&programa, &caps)?;
        Ok((wasm, caps))
    }

    fn ejecutar_turno_codigo(&self, codigo: &str) -> Result<String, String> {
        let (wasm, caps) = self.compilar_y_validar(codigo)?;
        let salida = ejecutor::ejecutar_wasm_capturado_con_config(
            &wasm,
            &caps,
            vec![],
            "",
            self.config.clone(),
        )?;
        Ok(extraer_salida_posterior_marcador(&salida))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextoCadenaRepl {
    Cadena,
    Interpolacion { llaves_extra: usize },
}

/// Detecta si una entrada multilínea tiene `{}`/`()`/`[]`, comentario `/* ... */`,
/// cadena `"..."` o interpolación `${...}` abiertos, balanceando llaves y cadenas anidadas dentro de `${...}`.
pub fn entrada_incompleta(src: &str) -> bool {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    let mut llaves = 0usize;
    let mut parentesis = 0usize;
    let mut corchetes = 0usize;
    let mut pila_cadenas: Vec<ContextoCadenaRepl> = Vec::new();
    let mut escapado = false;
    let mut en_comentario_linea = false;
    let mut en_comentario_bloque = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            en_comentario_linea = false;
            escapado = false;
            i += 1;
            continue;
        }
        if en_comentario_linea {
            i += 1;
            continue;
        }
        if en_comentario_bloque {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                en_comentario_bloque = false;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if matches!(pila_cadenas.last(), Some(ContextoCadenaRepl::Cadena)) {
            if escapado {
                escapado = false;
            } else if b == b'\\' {
                escapado = true;
            } else if b == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                pila_cadenas.push(ContextoCadenaRepl::Interpolacion { llaves_extra: 0 });
                i += 2;
                continue;
            } else if b == b'"' {
                pila_cadenas.pop();
            }
            i += 1;
            continue;
        }

        match b {
            b'"' => pila_cadenas.push(ContextoCadenaRepl::Cadena),
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                en_comentario_linea = true;
                i += 2;
                continue;
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                en_comentario_bloque = true;
                i += 2;
                continue;
            }
            b'{' => {
                if let Some(ContextoCadenaRepl::Interpolacion { llaves_extra }) =
                    pila_cadenas.last_mut()
                {
                    *llaves_extra += 1;
                } else {
                    llaves += 1;
                }
            }
            b'}' => {
                if let Some(ContextoCadenaRepl::Interpolacion { llaves_extra }) =
                    pila_cadenas.last_mut()
                {
                    if *llaves_extra > 0 {
                        *llaves_extra -= 1;
                    } else {
                        pila_cadenas.pop();
                    }
                } else {
                    llaves = llaves.saturating_sub(1);
                }
            }
            b'(' => parentesis += 1,
            b')' => parentesis = parentesis.saturating_sub(1),
            b'[' => corchetes += 1,
            b']' => corchetes = corchetes.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }

    en_comentario_bloque
        || llaves > 0
        || parentesis > 0
        || corchetes > 0
        || !pila_cadenas.is_empty()
}

pub fn ejecutar_cli_repl(args: &[String]) -> Result<(), String> {
    let mut evaluar_expr: Option<String> = None;
    let mut manifiesto_ruta: Option<String> = None;
    let mut perfil: Option<String> = None;
    let mut max_memoria_cli: Option<usize> = None;
    let mut max_pasos_cli: Option<u64> = None;
    let mut capacidades_cli: Vec<String> = Vec::new();

    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-e" | "--evaluar" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el código fuente tras -e / --evaluar")?;
                evaluar_expr = Some(val.clone());
                i += 2;
            }
            "--manifiesto" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta la ruta del manifiesto tras --manifiesto")?;
                manifiesto_ruta = Some(val.clone());
                i += 2;
            }
            "--perfil" => {
                let val = args
                    .get(i + 1)
                    .ok_or("Falta el nombre de perfil tras --perfil")?;
                perfil = Some(val.clone());
                i += 2;
            }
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
            "--pide" => {
                let val = args.get(i + 1).ok_or("Falta la capacidad tras --pide")?;
                capacidades_cli.push(val.clone());
                i += 2;
            }
            "--ayuda" | "-h" => {
                println!(
                    "Uso: lux repl [-e \"<codigo>\"] [--manifiesto <ruta>] [--perfil <nombre>] [--max-memoria MB] [--max-pasos N] [--pide <cap>]\n\
                     \n\
                     Modos:\n\
                       lux repl                      Inicia el REPL interactivo (o lee entrada por pipe)\n\
                       lux repl -e \"<codigo>\"        Evalúa el fragmento/expresión, imprime el resultado y sale\n\
                     \n\
                     Meta-comandos dentro del REPL:\n\
                     {}",
                    texto_ayuda_repl()
                );
                return Ok(());
            }
            otro => {
                return Err(format!("Opción desconocida para 'lux repl': '{}'", otro));
            }
        }
    }

    let mut sesion = construir_sesion_desde_opciones(
        manifiesto_ruta.as_deref(),
        perfil.as_deref(),
        max_memoria_cli,
        max_pasos_cli,
        &capacidades_cli,
    )?;

    if let Some(codigo) = evaluar_expr {
        let salida = evaluar_fragmento_completo(&mut sesion, &codigo)?;
        if !salida.is_empty() {
            println!("{}", salida);
        }
        return Ok(());
    }

    let stdin = io::stdin();
    let interactivo = stdin.is_terminal();
    let mut lector = stdin.lock();
    ejecutar_bucle_lector(&mut sesion, &mut lector, interactivo)
}

fn construir_sesion_desde_opciones(
    manifiesto_ruta: Option<&str>,
    perfil: Option<&str>,
    max_memoria_cli: Option<usize>,
    max_pasos_cli: Option<u64>,
    capacidades_cli: &[String],
) -> Result<SesionRepl, String> {
    let dir_actual = Path::new(".");
    let ruta_man_opt = match manifiesto_ruta {
        Some(r) => {
            let p = PathBuf::from(r);
            let p_res = if p.is_relative() {
                dir_actual.join(p)
            } else {
                p
            };
            if !p_res.is_file() {
                return Err(format!(
                    "No se encontró el archivo de manifiesto '{}'",
                    p_res.display()
                ));
            }
            Some(p_res)
        }
        None => {
            let encontrado = manifiesto::buscar_manifiesto(dir_actual);
            if perfil.is_some() && encontrado.is_none() {
                return Err(
                    "Se especificó '--perfil', pero no se encontró 'lux.toml' en el directorio actual (usa --manifiesto <ruta>)"
                        .to_string(),
                );
            }
            encontrado
        }
    };

    let (mut limites, entorno, permisos_permitidos) = if let Some(ruta_man) = ruta_man_opt {
        let (man, ruta_abs) = manifiesto::cargar_manifiesto_desde_archivo(&ruta_man)?;
        let cfg = manifiesto::resolver_proyecto(&man, &ruta_abs, perfil)?;
        let lim = cfg.limites.aplicar_a(LimitesEjecucion::desde_entorno());
        (lim, cfg.entorno, cfg.permisos_permitidos)
    } else {
        (LimitesEjecucion::desde_entorno(), BTreeMap::new(), None)
    };

    if let Some(mb) = max_memoria_cli {
        limites.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
    }
    if let Some(pasos) = max_pasos_cli {
        limites.max_combustible = pasos;
    }

    let mut sesion = SesionRepl::con_config(ConfigEjecucion { limites, entorno })
        .con_politica_permisos(permisos_permitidos);

    for cap in capacidades_cli {
        sesion.agregar_permiso(cap)?;
    }
    sesion.permisos_base = sesion.permisos.clone();

    Ok(sesion)
}

fn evaluar_fragmento_completo(sesion: &mut SesionRepl, codigo: &str) -> Result<String, String> {
    let mut buffer = String::new();
    let mut salidas = Vec::new();

    for linea in codigo.split_inclusive('\n') {
        if buffer.is_empty() {
            let trimmed = linea.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with(':') {
                match sesion.ejecutar_meta_comando(trimmed)? {
                    AccionMeta::Salir => return Ok(salidas.join("\n")),
                    AccionMeta::Mensaje(m) => {
                        if !m.is_empty() {
                            salidas.push(m);
                        }
                    }
                }
                continue;
            }
        }

        buffer.push_str(linea);
        if !entrada_incompleta(&buffer) {
            let bloque = std::mem::take(&mut buffer);
            let out = sesion.evaluar_entrada(&bloque)?;
            if !out.is_empty() {
                salidas.push(out);
            }
        }
    }

    if !buffer.trim().is_empty() {
        let out = sesion.evaluar_entrada(&buffer)?;
        if !out.is_empty() {
            salidas.push(out);
        }
    }

    Ok(salidas.join("\n"))
}

fn ejecutar_bucle_lector(
    sesion: &mut SesionRepl,
    lector: &mut dyn BufRead,
    interactivo: bool,
) -> Result<(), String> {
    if interactivo {
        println!(
            "Lux REPL v{} (escribe :ayuda para ver comandos, :salir para salir)",
            env!("CARGO_PKG_VERSION")
        );
    }

    let mut buffer = String::new();
    let mut linea = String::new();

    loop {
        if interactivo {
            let prompt = if buffer.is_empty() { "lux> " } else { "... " };
            print!("{}", prompt);
            io::stdout()
                .flush()
                .map_err(|e| format!("Error al escribir en stdout: {}", e))?;
        }

        linea.clear();
        let leidos = lector
            .read_line(&mut linea)
            .map_err(|e| format!("Error leyendo entrada del REPL: {}", e))?;

        if leidos == 0 {
            if !buffer.trim().is_empty() {
                match sesion.evaluar_entrada(&buffer) {
                    Ok(out) => {
                        if !out.is_empty() {
                            println!("{}", out);
                        }
                    }
                    Err(e) => diagnostico::imprimir_error_stderr(&e),
                }
            }
            if interactivo {
                println!();
            }
            break;
        }

        if buffer.is_empty() {
            let trimmed = linea.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with(':') {
                match sesion.ejecutar_meta_comando(trimmed) {
                    Ok(AccionMeta::Salir) => break,
                    Ok(AccionMeta::Mensaje(msg)) => {
                        if !msg.is_empty() {
                            println!("{}", msg);
                        }
                    }
                    Err(e) => diagnostico::imprimir_error_stderr(&e),
                }
                continue;
            }
        }

        buffer.push_str(&linea);
        if entrada_incompleta(&buffer) {
            continue;
        }

        let bloque = std::mem::take(&mut buffer);
        match sesion.evaluar_entrada(&bloque) {
            Ok(out) => {
                if !out.is_empty() {
                    println!("{}", out);
                }
            }
            Err(e) => eprintln!("\x1b[31mError:\x1b[0m {}", e),
        }
    }

    Ok(())
}

fn texto_ayuda_repl() -> String {
    [
        "  :ayuda                 Muestra esta lista de comandos",
        "  :salir | :q            Sale del REPL",
        "  :limpiar | :reiniciar  Reinicia el estado, definiciones y permisos base",
        "  :codigo                Muestra el programa .lux acumulado en la sesión",
        "  :pide <cap>            Agrega una capacidad (ej: :pide tiempo, :pide red(\"127.0.0.1\"))",
        "  :tipo <expr>           Inspecciona el tipo estático real de una expresión",
        "  :cargar <ruta.lux>     Carga y valida un archivo .lux antes de aplicarlo",
        "  :guardar <ruta.lux>    Exporta el programa limpio listo para 'lux ejecutar'",
    ]
    .join("\n")
}

fn limpiar_ruta_arg(arg: &str, uso: &str) -> Result<String, String> {
    let t = arg.trim();
    if t.is_empty() {
        return Err(format!("Uso: {}", uso));
    }
    if let Some(sin_comillas) = t.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        if sin_comillas.trim().is_empty() {
            return Err(format!("Uso: {}", uso));
        }
        Ok(sin_comillas.to_string())
    } else {
        Ok(t.to_string())
    }
}

fn normalizar_espec_pide(espec: &str) -> Result<String, String> {
    let t = espec.trim();
    if t.is_empty() {
        return Err("La capacidad no puede estar vacía".to_string());
    }
    if t.starts_with("pide ") || t.starts_with("pide\t") {
        return Ok(t.to_string());
    }
    if let Some(idx_paren) = t.find('(') {
        if !t.ends_with(')') {
            return Err(format!("Formato de capacidad inválido: '{}'", t));
        }
        let cap = t[..idx_paren].trim();
        let interior = t[idx_paren + 1..t.len() - 1].trim();
        let recurso = if let Some(q) = interior.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        {
            q.to_string()
        } else {
            interior.to_string()
        };
        return Ok(format!("pide {} \"{}\"", cap, escapar_texto_lux(&recurso)));
    }
    Ok(format!("pide {}", t))
}

fn formatear_pide(capacidad: &str, recurso: Option<&str>) -> String {
    match recurso {
        Some(r) => format!("pide {} \"{}\"", capacidad, escapar_texto_lux(r)),
        None => format!("pide {}", capacidad),
    }
}

fn escapar_texto_lux(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '$' => out.push_str("\\$"),
            otro => out.push(otro),
        }
    }
    out
}

fn extraer_salida_posterior_marcador(salida: &str) -> String {
    if let Some(pos) = salida.find(MARCADOR_TURNO) {
        let mut resto = &salida[pos + MARCADOR_TURNO.len()..];
        if let Some(r) = resto.strip_prefix("\r\n") {
            resto = r;
        } else if let Some(r) = resto.strip_prefix('\n') {
            resto = r;
        }
        resto.trim_end_matches(&['\r', '\n'][..]).to_string()
    } else {
        salida.trim_end_matches(&['\r', '\n'][..]).to_string()
    }
}

fn ensamblar_fuente(permisos: &[String], definiciones: &[String], sentencias: &[String]) -> String {
    let mut partes = Vec::new();
    if !permisos.is_empty() {
        partes.push(permisos.join("\n"));
    }
    if !definiciones.is_empty() {
        partes.push(definiciones.join("\n\n"));
    }
    if !sentencias.is_empty() {
        partes.push(sentencias.join("\n"));
    }
    partes.join("\n\n")
}

fn construir_bloque_impresion_expr(
    expr_src: &str,
    tipo: &Tipo,
    programa: &crate::ast::Programa,
) -> Vec<String> {
    if matches!(
        tipo,
        Tipo::Entero | Tipo::Decimal | Tipo::Booleano | Tipo::Texto
    ) {
        return vec![format!("muestra ({})", expr_src)];
    }

    let mut contador = 0usize;
    let mut lineas = Vec::new();
    let var_raiz = format!("__lux_repl_v{}", contador);
    contador += 1;
    lineas.push(format!("sea {} = ({})", var_raiz, expr_src));
    let var_out = format!("__lux_repl_out{}", contador);
    contador += 1;
    lineas.push(format!("sea {}: texto = \"\"", var_out));
    emitir_formateo_valor(
        &var_raiz,
        tipo,
        &var_out,
        programa,
        &mut contador,
        &mut lineas,
    );
    lineas.push(format!("muestra {}", var_out));
    lineas
}

fn emitir_formateo_valor(
    val_expr: &str,
    tipo: &Tipo,
    out_var: &str,
    programa: &crate::ast::Programa,
    contador: &mut usize,
    lineas: &mut Vec<String>,
) {
    match tipo {
        Tipo::Entero | Tipo::Decimal | Tipo::Booleano => {
            lineas.push(format!("{} = {} + a_texto({})", out_var, out_var, val_expr));
        }
        Tipo::Texto => {
            lineas.push(format!(
                "{} = {} + \"\\\"\" + {} + \"\\\"\"",
                out_var, out_var, val_expr
            ));
        }
        Tipo::Bytes => {
            lineas.push(format!(
                "{} = {} + \"<bytes(\" + a_texto(longitud({})) + \")>\"",
                out_var, out_var, val_expr
            ));
        }
        Tipo::Vacio => {
            lineas.push(format!("{} = {} + \"vacio\"", out_var, out_var));
        }
        Tipo::Lista(interno) => {
            let id = *contador;
            *contador += 1;
            let idx_var = format!("__lux_repl_i{}", id);
            let elem_var = format!("__lux_repl_e{}", id);
            lineas.push(format!("{} = {} + \"[\"", out_var, out_var));
            lineas.push(format!("sea {} = 0", idx_var));
            lineas.push(format!("mientras {} < longitud({}) {{", idx_var, val_expr));
            lineas.push(format!("si {} > 0 {{", idx_var));
            lineas.push(format!("{} = {} + \", \"", out_var, out_var));
            lineas.push("}".to_string());
            lineas.push(format!("sea {} = {}[{}]", elem_var, val_expr, idx_var));
            emitir_formateo_valor(&elem_var, interno, out_var, programa, contador, lineas);
            lineas.push(format!("{} = {} + 1", idx_var, idx_var));
            lineas.push("}".to_string());
            lineas.push(format!("{} = {} + \"]\"", out_var, out_var));
        }
        Tipo::Mapa(interno) => {
            let id = *contador;
            *contador += 1;
            let claves_var = format!("__lux_repl_ks{}", id);
            let idx_var = format!("__lux_repl_i{}", id);
            let clave_var = format!("__lux_repl_k{}", id);
            let val_var = format!("__lux_repl_mv{}", id);
            lineas.push(format!("sea {} = claves({})", claves_var, val_expr));
            lineas.push(format!("{} = {} + \"{{\"", out_var, out_var));
            lineas.push(format!("sea {} = 0", idx_var));
            lineas.push(format!(
                "mientras {} < longitud({}) {{",
                idx_var, claves_var
            ));
            lineas.push(format!("si {} > 0 {{", idx_var));
            lineas.push(format!("{} = {} + \", \"", out_var, out_var));
            lineas.push("}".to_string());
            lineas.push(format!("sea {} = {}[{}]", clave_var, claves_var, idx_var));
            lineas.push(format!(
                "{} = {} + \"\\\"\" + {} + \"\\\": \"",
                out_var, out_var, clave_var
            ));
            lineas.push(format!("sea {} = {}[{}]", val_var, val_expr, clave_var));
            emitir_formateo_valor(&val_var, interno, out_var, programa, contador, lineas);
            lineas.push(format!("{} = {} + 1", idx_var, idx_var));
            lineas.push("}".to_string());
            lineas.push(format!("{} = {} + \"}}\"", out_var, out_var));
        }
        Tipo::Estructura(nombre) => {
            let campos = programa
                .sentencias
                .iter()
                .find_map(|s| match s {
                    Sentencia::Estructura {
                        nombre: n, campos, ..
                    } if n == nombre => Some(campos.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            lineas.push(format!("{} = {} + \"{} {{ \"", out_var, out_var, nombre));
            for (idx, campo) in campos.iter().enumerate() {
                if idx > 0 {
                    lineas.push(format!("{} = {} + \", \"", out_var, out_var));
                }
                let id = *contador;
                *contador += 1;
                let cv = format!("__lux_repl_c{}", id);
                lineas.push(format!(
                    "{} = {} + \"{}: \"",
                    out_var, out_var, campo.nombre
                ));
                lineas.push(format!("sea {} = {}.{}", cv, val_expr, campo.nombre));
                emitir_formateo_valor(&cv, &campo.tipo, out_var, programa, contador, lineas);
            }
            lineas.push(format!("{} = {} + \" }}\"", out_var, out_var));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn unit_entrada_incompleta_bloques_cadenas_y_comentarios() {
        assert!(!entrada_incompleta(""));
        assert!(!entrada_incompleta("sea x = 10"));
        assert!(!entrada_incompleta(
            "funcion f(n: entero) -> entero { retorna n * 2 }"
        ));
        assert!(entrada_incompleta("funcion f(n: entero) -> entero {"));
        assert!(entrada_incompleta("sea xs = [1, 2,"));
        assert!(entrada_incompleta("doble((1 + 2)"));
        assert!(entrada_incompleta("/* comentario abierto {"));
        assert!(!entrada_incompleta("/* comentario { [ ( */ sea x = 1"));
        assert!(!entrada_incompleta("sea s = \"{[(\\\"}\" // {\n"));
        assert!(!entrada_incompleta("sea x = \"\\\\\" // \\\n"));
        assert!(entrada_incompleta("sea s = \"hola\" + (\n1"));

        // Interpolaciones ${...} con cadenas y llaves anidadas
        assert!(!entrada_incompleta("muestra \"hola ${mapa[\"clave\"]}\""));
        assert!(!entrada_incompleta("muestra \"${{\"a\": 1, \"b\": 2}}\""));
        assert!(!entrada_incompleta("muestra \"a ${\"b ${c}\"}\""));
        assert!(!entrada_incompleta("muestra \"precio \\${x}\""));
        assert!(entrada_incompleta("muestra \"hola ${{\n\"a\": 1\n"));
        assert!(entrada_incompleta("muestra \"hola ${a +\n"));
        assert!(entrada_incompleta("muestra \"hola ${\"sin cerrar"));
    }

    #[test]
    fn repl_evalua_interpolaciones_texto() {
        let mut s = SesionRepl::nueva();
        s.evaluar_entrada("sea nombre = \"Lux\"").unwrap();
        s.evaluar_entrada("sea n = 7").unwrap();
        s.evaluar_entrada("sea m = {\"k\": \"ok\"}").unwrap();
        assert_eq!(
            s.evaluar_entrada("\"hola ${nombre} #${n * 2} ${m[\"k\"]} \\${x} $100\"")
                .unwrap(),
            "hola Lux #14 ok ${x} $100"
        );
        assert_eq!(s.inferir_tipo_expresion("\"valor=${n}\"").unwrap(), "texto");
    }

    #[test]
    fn sesion_persistente_variables_y_funciones() {
        let mut s = SesionRepl::nueva();
        assert_eq!(s.evaluar_entrada("sea x = 10").unwrap(), "");
        assert_eq!(s.evaluar_entrada("x + 32").unwrap(), "42");
        assert_eq!(
            s.evaluar_entrada("funcion doble(n: entero) -> entero { retorna n * 2 }")
                .unwrap(),
            ""
        );
        assert_eq!(s.evaluar_entrada("doble(x)").unwrap(), "20");
    }

    #[test]
    fn sin_salida_duplicada_tras_muestra() {
        let mut s = SesionRepl::nueva();
        assert_eq!(s.evaluar_entrada("muestra \"hola\"").unwrap(), "hola");
        assert_eq!(s.evaluar_entrada("1 + 1").unwrap(), "2");
        assert!(
            s.sentencias_estado.is_empty(),
            "muestra puro de primer nivel no debe guardarse en sentencias_estado"
        );
    }

    #[test]
    fn rollback_en_errores_sintaxis_tipos_y_division_cero() {
        let mut s = SesionRepl::nueva();
        assert_eq!(s.evaluar_entrada("sea x = 10").unwrap(), "");
        assert_eq!(
            s.evaluar_entrada("funcion suma1(n: entero) -> entero { retorna n + 1 }")
                .unwrap(),
            ""
        );

        // Error de sintaxis
        assert!(s.evaluar_entrada("sea = ???").is_err());
        // Error de tipos
        assert!(s.evaluar_entrada("x - \"texto_mal\"").is_err());
        assert!(s.evaluar_entrada("sea y: entero = verdadero").is_err());
        // Error de runtime (división por cero)
        assert!(s.evaluar_entrada("x / 0").is_err());
        assert!(s.evaluar_entrada("sea z = 1 / 0").is_err());

        // Estado previo intacto
        assert_eq!(s.evaluar_entrada("suma1(x)").unwrap(), "11");
    }

    #[test]
    fn metacomandos_tipo_pide_codigo_limpiar_guardar_y_cargar() {
        let mut s = SesionRepl::nueva();
        s.evaluar_entrada("sea nums = [1, 2, 3]").unwrap();
        assert_eq!(s.inferir_tipo_expresion("nums").unwrap(), "lista<entero>");
        assert_eq!(s.inferir_tipo_expresion("nums[0] + 1").unwrap(), "entero");
        assert_eq!(s.inferir_tipo_expresion("3.14").unwrap(), "decimal");
        assert_eq!(s.inferir_tipo_expresion("verdadero").unwrap(), "booleano");
        assert_eq!(s.inferir_tipo_expresion("\"lux\"").unwrap(), "texto");

        // :tipo como meta-comando
        assert_eq!(
            s.ejecutar_meta_comando(":tipo nums").unwrap(),
            AccionMeta::Mensaje("lista<entero>".to_string())
        );

        // :pide tiempo y :pide red("127.0.0.1")
        assert!(s.evaluar_entrada("ahora_ms()").is_err());
        assert!(s.ejecutar_meta_comando(":pide tiempo").is_ok());
        assert!(s.evaluar_entrada("ahora_ms() > 0").unwrap() == "verdadero");
        assert!(s.ejecutar_meta_comando(":pide red(\"127.0.0.1\")").is_ok());
        assert!(s.permisos.iter().any(|p| p == "pide red \"127.0.0.1\""));
        assert!(s
            .ejecutar_meta_comando(":pide capacidad_inexistente")
            .is_err());

        // :codigo
        let AccionMeta::Mensaje(codigo) = s.ejecutar_meta_comando(":codigo").unwrap() else {
            panic!("Se esperaba código");
        };
        assert!(codigo.contains("pide consola"));
        assert!(codigo.contains("pide tiempo"));
        assert!(codigo.contains("sea nums = [1, 2, 3]"));

        // :guardar y :cargar en archivo temporal
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let ruta =
            std::env::temp_dir().join(format!("lux_repl_test_{}_{}.lux", std::process::id(), ts));
        let ruta_str = ruta.to_string_lossy().to_string();

        s.ejecutar_meta_comando(&format!(":guardar {}", ruta_str))
            .unwrap();
        assert!(ruta.exists());

        // :limpiar
        s.ejecutar_meta_comando(":limpiar").unwrap();
        assert!(s.definiciones.is_empty());
        assert!(s.sentencias_estado.is_empty());
        assert_eq!(s.permisos, vec!["pide consola".to_string()]);
        assert!(s.evaluar_entrada("nums").is_err());

        // :cargar restaura todo
        s.ejecutar_meta_comando(&format!(":cargar {}", ruta_str))
            .unwrap();
        assert_eq!(s.evaluar_entrada("nums[1]").unwrap(), "2");
        assert_eq!(s.evaluar_entrada("ahora_ms() > 0").unwrap(), "verdadero");

        // Rollback en :cargar si el archivo tiene error
        let ruta_mal = std::env::temp_dir().join(format!(
            "lux_repl_test_mal_{}_{}.lux",
            std::process::id(),
            ts
        ));
        fs::write(&ruta_mal, "sea malo = 1\nsea roto: entero = \"no\"").unwrap();
        assert!(s
            .ejecutar_meta_comando(&format!(":cargar {}", ruta_mal.display()))
            .is_err());
        assert_eq!(s.evaluar_entrada("nums[2]").unwrap(), "3");
        assert!(s.evaluar_entrada("malo").is_err());

        let _ = fs::remove_file(&ruta);
        let _ = fs::remove_file(&ruta_mal);
    }

    #[test]
    fn evaluacion_compuestos_lista_mapa_estructura_y_vacio() {
        let mut s = SesionRepl::nueva();
        s.evaluar_entrada("estructura Punto { px: entero, py: entero }")
            .unwrap();
        s.evaluar_entrada("sea p = Punto { px: 3, py: 4 }").unwrap();
        assert_eq!(s.evaluar_entrada("p").unwrap(), "Punto { px: 3, py: 4 }");

        s.evaluar_entrada("sea xs = [1, 2]").unwrap();
        assert_eq!(s.evaluar_entrada("agregar(xs, 3)").unwrap(), "");
        assert_eq!(s.evaluar_entrada("xs").unwrap(), "[1, 2, 3]");

        s.evaluar_entrada("sea m = {\"a\": 1}").unwrap();
        assert_eq!(s.evaluar_entrada("m").unwrap(), "{\"a\": 1}");
        assert_eq!(s.inferir_tipo_expresion("p").unwrap(), "Punto");
        assert_eq!(s.inferir_tipo_expresion("agregar(xs, 4)").unwrap(), "vacio");
    }
}
