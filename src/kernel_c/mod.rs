//! Transpilador determinista de Lux a C de kernel Linux 6.6+ (`obj-y`, ABI-safe y silencioso).
//!
//! Cero dependencias del sistema operativo: compila tanto en CLI como en `--features playground`.

use std::collections::HashMap;
use std::fmt::Write;

use crate::ast::{Expr, OpBinario, OpUnario, Programa, Sentencia};
use crate::ebpf::capacidades::{
    analizar_capacidades_ebpf, ContratoEbpf, DescriptorMapa, EngancheBpf, TipoMapaBpf,
};

const MAX_ITERACIONES_RANGO: i64 = 1024;
const MAX_ENTRADAS_ESTATICAS: u32 = 4096;

/// Opciones de generación para `lux_core.c`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpcionesKernelC {
    pub incluir_debugfs: bool,
    pub nombre_debugfs: String,
    pub archivo_origen: Option<String>,
}

impl Default for OpcionesKernelC {
    fn default() -> Self {
        Self {
            incluir_debugfs: true,
            nombre_debugfs: "lux_core".to_string(),
            archivo_origen: None,
        }
    }
}

/// Resultado compilado listo para inyectar en `drivers/misc/lux_core.c`.
#[derive(Debug, Clone)]
pub struct ProgramaKernelC {
    pub contrato: ContratoEbpf,
    pub codigo_c: String,
}

#[derive(Debug, Clone)]
struct VarLocal {
    c_ident: String,
    inmutable: bool,
}

struct CompiladorKernelC<'a> {
    contrato: &'a ContratoEbpf,
    declaraciones: Vec<String>,
    cuerpo: String,
    ambitos: Vec<HashMap<String, VarLocal>>,
    siguiente_id: usize,
    profundidad_bucle: usize,
    indent: usize,
}

impl<'a> CompiladorKernelC<'a> {
    fn nuevo(contrato: &'a ContratoEbpf) -> Self {
        Self {
            contrato,
            declaraciones: Vec::new(),
            cuerpo: String::new(),
            ambitos: vec![HashMap::new()],
            siguiente_id: 0,
            profundidad_bucle: 0,
            indent: 1,
        }
    }

    fn prefijo_indent(&self) -> String {
        "\t".repeat(self.indent)
    }

    fn registrar_var(
        &mut self,
        nombre: &str,
        inmutable: bool,
        linea: usize,
    ) -> Result<String, String> {
        let actual = self
            .ambitos
            .last_mut()
            .expect("ámbito base siempre presente");
        if actual.contains_key(nombre) {
            return Err(format!(
                "Línea {}: la variable '{}' ya está declarada en este ámbito",
                linea, nombre
            ));
        }
        let id = self.siguiente_id;
        self.siguiente_id += 1;
        let c_ident = format!("lux_v_{}_{}", id, sanitizar_ident(nombre));
        self.declaraciones.push(c_ident.clone());
        actual.insert(
            nombre.to_string(),
            VarLocal {
                c_ident: c_ident.clone(),
                inmutable,
            },
        );
        Ok(c_ident)
    }

    fn buscar_var(&self, nombre: &str) -> Option<&VarLocal> {
        for ambito in self.ambitos.iter().rev() {
            if let Some(v) = ambito.get(nombre) {
                return Some(v);
            }
        }
        None
    }

    fn exigir_mapa(&self, expr: &Expr, linea: usize) -> Result<DescriptorMapa, String> {
        let Expr::Texto(nombre, _) = expr else {
            return Err(format!(
                "Línea {}: el primer argumento de una operación de mapa debe ser un literal de texto con el nombre del mapa",
                linea
            ));
        };
        let mapa = self.contrato.mapa(nombre).cloned().ok_or_else(|| {
            format!(
                "Línea {}: el mapa '{}' no está declarado con 'pide ebpf'",
                linea, nombre
            )
        })?;
        if !matches!(mapa.tipo, TipoMapaBpf::Array | TipoMapaBpf::Hash) {
            return Err(format!(
                "Línea {}: en kernel-c v0.1 solo se admiten mapas 'mapa' (array) y 'mapa_hash' (hash)",
                linea
            ));
        }
        Ok(mapa)
    }

    fn compilar_bloque(&mut self, sentencias: &[Sentencia]) -> Result<(), String> {
        self.ambitos.push(HashMap::new());
        for s in sentencias {
            self.compilar_sentencia(s)?;
        }
        self.ambitos.pop();
        Ok(())
    }

    fn compilar_sentencia(&mut self, s: &Sentencia) -> Result<(), String> {
        let pad = self.prefijo_indent();
        match s {
            Sentencia::Pide { .. } => Ok(()),
            Sentencia::Declaracion {
                nombre,
                valor,
                inmutable,
                linea,
                ..
            } => {
                let expr_c = self.compilar_expr(valor)?;
                let c_ident = self.registrar_var(nombre, *inmutable, *linea)?;
                let _ = writeln!(self.cuerpo, "{}{} = {};", pad, c_ident, expr_c);
                Ok(())
            }
            Sentencia::Asignacion {
                nombre,
                valor,
                linea,
            } => {
                let var = self
                    .buscar_var(nombre)
                    .cloned()
                    .ok_or_else(|| format!("Línea {}: variable '{}' no declarada", linea, nombre))?;
                if var.inmutable {
                    return Err(format!(
                        "Línea {}: no se puede reasignar la variable inmutable '{}'",
                        linea, nombre
                    ));
                }
                let expr_c = self.compilar_expr(valor)?;
                let _ = writeln!(self.cuerpo, "{}{} = {};", pad, var.c_ident, expr_c);
                Ok(())
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                ..
            } => {
                let cond_c = self.compilar_expr(condicion)?;
                let _ = writeln!(self.cuerpo, "{}if ({}) {{", pad, cond_c);
                self.indent += 1;
                self.compilar_bloque(bloque_si)?;
                self.indent -= 1;

                for (cond_rama, bloque_rama) in ramas_sino_si {
                    let rc = self.compilar_expr(cond_rama)?;
                    let _ = writeln!(self.cuerpo, "{}}} else if ({}) {{", pad, rc);
                    self.indent += 1;
                    self.compilar_bloque(bloque_rama)?;
                    self.indent -= 1;
                }

                if let Some(sino) = bloque_sino {
                    let _ = writeln!(self.cuerpo, "{}}} else {{", pad);
                    self.indent += 1;
                    self.compilar_bloque(sino)?;
                    self.indent -= 1;
                }

                let _ = writeln!(self.cuerpo, "{}}}", pad);
                Ok(())
            }
            Sentencia::ParaRango {
                variable,
                inicio,
                fin,
                inclusivo,
                cuerpo,
                linea,
            } => {
                let (Expr::Entero(ini, _), Expr::Entero(limite, _)) = (inicio, fin) else {
                    return Err(format!(
                        "Línea {}: en modo kernel-c 'para' requiere límites enteros constantes para garantizar terminación en Ring 0",
                        linea
                    ));
                };
                let iters = if *inclusivo {
                    if *limite >= *ini {
                        limite.saturating_sub(*ini).saturating_add(1)
                    } else {
                        0
                    }
                } else {
                    limite.saturating_sub(*ini)
                };
                if iters > MAX_ITERACIONES_RANGO {
                    return Err(format!(
                        "Línea {}: el rango excede el máximo de {} iteraciones estáticas en Ring 0",
                        linea, MAX_ITERACIONES_RANGO
                    ));
                }

                self.ambitos.push(HashMap::new());
                let var_c = self.registrar_var(variable, false, *linea)?;
                let ini_c = literal_s64(*ini);
                let lim_c = literal_s64(*limite);
                let op_cmp = if *inclusivo { "<=" } else { "<" };
                let _ = writeln!(
                    self.cuerpo,
                    "{}for ({v} = {i}; {v} {op} {l}; {v}++) {{",
                    pad,
                    v = var_c,
                    i = ini_c,
                    op = op_cmp,
                    l = lim_c
                );
                self.indent += 1;
                self.profundidad_bucle += 1;
                for stmt in cuerpo {
                    self.compilar_sentencia(stmt)?;
                }
                self.profundidad_bucle -= 1;
                self.indent -= 1;
                self.ambitos.pop();
                let _ = writeln!(self.cuerpo, "{}}}", pad);
                Ok(())
            }
            Sentencia::Romper { linea } => {
                if self.profundidad_bucle == 0 {
                    return Err(format!("Línea {}: 'romper' fuera de un bucle 'para'", linea));
                }
                let _ = writeln!(self.cuerpo, "{}break;", pad);
                Ok(())
            }
            Sentencia::Continuar { linea } => {
                if self.profundidad_bucle == 0 {
                    return Err(format!(
                        "Línea {}: 'continuar' fuera de un bucle 'para'",
                        linea
                    ));
                }
                let _ = writeln!(self.cuerpo, "{}continue;", pad);
                Ok(())
            }
            Sentencia::Retorna { valor, .. } => {
                if let Some(expr) = valor {
                    let val_c = self.compilar_expr(expr)?;
                    let _ = writeln!(self.cuerpo, "{}return {};", pad, val_c);
                } else {
                    let _ = writeln!(self.cuerpo, "{}return 0;", pad);
                }
                Ok(())
            }
            Sentencia::Expresion { expr, .. } => {
                let expr_c = self.compilar_expr(expr)?;
                let _ = writeln!(self.cuerpo, "{}(void)({});", pad, expr_c);
                Ok(())
            }
            Sentencia::Mientras { linea, .. } => Err(format!(
                "Línea {}: 'mientras' no está habilitado en kernel-c v0.1; usa un bucle acotado 'para'",
                linea
            )),
            Sentencia::Muestra { linea, .. } => Err(format!(
                "Línea {}: 'muestra' está prohibido en kernel-c (cero printk/dmesg); usa 'k_mapa_*'",
                linea
            )),
            Sentencia::Funcion { linea, .. } => Err(format!(
                "Línea {}: no se permiten funciones anidadas en kernel-c v0.1",
                linea
            )),
            Sentencia::Importar { linea, .. }
            | Sentencia::Estructura { linea, .. }
            | Sentencia::AsignacionAcceso { linea, .. }
            | Sentencia::Coincidir { linea, .. }
            | Sentencia::ParaLista { linea, .. }
            | Sentencia::Intentar { linea, .. }
            | Sentencia::Lanzar { linea, .. } => Err(format!(
                "Línea {}: construcción de alto nivel no soportada en kernel-c (Ring 0 sin heap)",
                linea
            )),
        }
    }

    fn compilar_expr(&mut self, expr: &Expr) -> Result<String, String> {
        match expr {
            Expr::Entero(v, _) => Ok(literal_s64(*v)),
            Expr::Booleano(b, _) => Ok(if *b { "(s64)1LL" } else { "(s64)0LL" }.to_string()),
            Expr::Variable(nombre, linea) => {
                let var = self
                    .buscar_var(nombre)
                    .ok_or_else(|| format!("Línea {}: variable '{}' no declarada", linea, nombre))?;
                Ok(var.c_ident.clone())
            }
            Expr::Unaria { op, expr, .. } => {
                let sub = self.compilar_expr(expr)?;
                Ok(match op {
                    OpUnario::Negar => format!("(s64)(-(u64)({}))", sub),
                    OpUnario::No => format!("(s64)(!({}))", sub),
                    OpUnario::BitNo => format!("(s64)(~(u64)({}))", sub),
                })
            }
            Expr::Binaria { izq, op, der, linea } => self.compilar_binaria(izq, *op, der, *linea),
            Expr::Llamada {
                nombre,
                argumentos,
                linea,
            } => self.compilar_llamada(nombre, argumentos, *linea),
            Expr::Decimal(_, linea) => Err(format!(
                "Línea {}: números decimales (punto flotante) están prohibidos en Ring 0",
                linea
            )),
            Expr::Texto(_, linea) | Expr::TextoInterpolado(_, linea) => Err(format!(
                "Línea {}: las cadenas dinámicas no existen en Ring 0; solo se aceptan literales de texto como nombre de mapa en 'k_mapa_*'",
                linea
            )),
            Expr::Lista(_, linea)
            | Expr::Mapa(_, linea)
            | Expr::CrearEstructura { linea, .. }
            | Expr::Indice { linea, .. }
            | Expr::Campo { linea, .. }
            | Expr::LlamadaMetodo { linea, .. } => Err(format!(
                "Línea {}: estructuras dinámicas no soportadas en kernel-c (Ring 0 sin heap)",
                linea
            )),
        }
    }

    fn compilar_binaria(
        &mut self,
        izq: &Expr,
        op: OpBinario,
        der: &Expr,
        linea: usize,
    ) -> Result<String, String> {
        if matches!(op, OpBinario::Div | OpBinario::Mod) {
            if let Expr::Entero(0, _) = der {
                return Err(format!("Línea {}: división o módulo por cero", linea));
            }
        }
        let a = self.compilar_expr(izq)?;
        let b = self.compilar_expr(der)?;
        Ok(match op {
            OpBinario::Suma => format!("(s64)((u64)({}) + (u64)({}))", a, b),
            OpBinario::Resta => format!("(s64)((u64)({}) - (u64)({}))", a, b),
            OpBinario::Mult => format!("(s64)((u64)({}) * (u64)({}))", a, b),
            OpBinario::Div => format!("lux_div_s64({}, {})", a, b),
            OpBinario::Mod => format!("lux_mod_s64({}, {})", a, b),
            OpBinario::BitY => format!("(s64)((u64)({}) & (u64)({}))", a, b),
            OpBinario::BitO => format!("(s64)((u64)({}) | (u64)({}))", a, b),
            OpBinario::BitXor => format!("(s64)((u64)({}) ^ (u64)({}))", a, b),
            OpBinario::DespIzq => format!("(s64)((u64)({}) << ((u64)({}) & 63U))", a, b),
            OpBinario::DespDer => format!("(s64)((u64)({}) >> ((u64)({}) & 63U))", a, b),
            OpBinario::Igual => format!("(s64)(({}) == ({}))", a, b),
            OpBinario::Diferente => format!("(s64)(({}) != ({}))", a, b),
            OpBinario::Menor => format!("(s64)(({}) < ({}))", a, b),
            OpBinario::MenorIgual => format!("(s64)(({}) <= ({}))", a, b),
            OpBinario::Mayor => format!("(s64)(({}) > ({}))", a, b),
            OpBinario::MayorIgual => format!("(s64)(({}) >= ({}))", a, b),
            OpBinario::Y => format!("(s64)(({}) && ({}))", a, b),
            OpBinario::O => format!("(s64)(({}) || ({}))", a, b),
        })
    }

    fn compilar_llamada(
        &mut self,
        nombre: &str,
        args: &[Expr],
        linea: usize,
    ) -> Result<String, String> {
        match nombre {
            "k_pid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                Ok("(s64)task_tgid_nr(current)".to_string())
            }
            "k_tid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                Ok("(s64)task_pid_nr(current)".to_string())
            }
            "k_uid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                Ok("(s64)from_kuid_munged(&init_user_ns, current_uid())".to_string())
            }
            "k_gid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                Ok("(s64)from_kgid_munged(&init_user_ns, current_gid())".to_string())
            }
            "k_tiempo_ns" => {
                exigir_aridad(nombre, args, 0, linea)?;
                Ok("(s64)ktime_get_ns()".to_string())
            }
            "k_cpu" => {
                exigir_aridad(nombre, args, 0, linea)?;
                Ok("(s64)raw_smp_processor_id()".to_string())
            }
            "k_mapa_leer" => {
                exigir_aridad(nombre, args, 2, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                let clave = self.compilar_expr(&args[1])?;
                let pref = prefijo_mapa(&mapa);
                Ok(format!("{}_leer({})", pref, clave))
            }
            "k_mapa_escribir" => {
                exigir_aridad(nombre, args, 3, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                let clave = self.compilar_expr(&args[1])?;
                let valor = self.compilar_expr(&args[2])?;
                let pref = prefijo_mapa(&mapa);
                Ok(format!("{}_escribir({}, {})", pref, clave, valor))
            }
            "k_mapa_inc" => {
                if args.len() != 2 && args.len() != 3 {
                    return Err(format!(
                        "Línea {}: 'k_mapa_inc' espera 2 o 3 argumentos (mapa, clave[, delta])",
                        linea
                    ));
                }
                let mapa = self.exigir_mapa(&args[0], linea)?;
                let clave = self.compilar_expr(&args[1])?;
                let delta = if args.len() == 3 {
                    self.compilar_expr(&args[2])?
                } else {
                    "(s64)1LL".to_string()
                };
                let pref = prefijo_mapa(&mapa);
                Ok(format!("{}_inc({}, {})", pref, clave, delta))
            }
            "k_mapa_borrar" => {
                exigir_aridad(nombre, args, 2, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                if mapa.tipo != TipoMapaBpf::Hash {
                    return Err(format!(
                        "Línea {}: 'k_mapa_borrar' solo se puede usar sobre mapas 'mapa_hash'",
                        linea
                    ));
                }
                let clave = self.compilar_expr(&args[1])?;
                let pref = prefijo_mapa(&mapa);
                Ok(format!("{}_borrar({})", pref, clave))
            }
            "k_ringbuf_enviar" => Err(format!(
                "Línea {}: 'k_ringbuf_enviar' no está soportado en kernel-c v0.1; usa mapas 'mapa' o 'mapa_hash'",
                linea
            )),
            _ => Err(format!(
                "Línea {}: función '{}' no disponible en kernel-c (Ring 0)",
                linea, nombre
            )),
        }
    }
}

fn exigir_aridad(nombre: &str, args: &[Expr], esperada: usize, linea: usize) -> Result<(), String> {
    if args.len() != esperada {
        return Err(format!(
            "Línea {}: '{}' espera {} argumento(s), se recibieron {}",
            linea,
            nombre,
            esperada,
            args.len()
        ));
    }
    Ok(())
}

fn literal_s64(v: i64) -> String {
    if v == i64::MIN {
        "(s64)(-9223372036854775807LL - 1LL)".to_string()
    } else {
        format!("(s64)({}LL)", v)
    }
}

fn sanitizar_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if !c.is_ascii() {
            let _ = write!(out, "_u{:x}_", c as u32);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push('x');
    }
    out
}

fn prefijo_mapa(mapa: &DescriptorMapa) -> String {
    let id = sanitizar_ident(&mapa.nombre);
    match mapa.tipo {
        TipoMapaBpf::Array => format!("lux_arr_{}", id),
        TipoMapaBpf::Hash => format!("lux_hash_{}", id),
        TipoMapaBpf::RingBuf => format!("lux_rb_{}", id),
    }
}

fn validar_nombre_debugfs(nombre: &str) -> Result<(), String> {
    if nombre.is_empty() || nombre.len() > 32 {
        return Err("El nombre de debugfs debe tener entre 1 y 32 caracteres".to_string());
    }
    if nombre.contains("..") {
        return Err("El nombre de debugfs no puede contener '..'".to_string());
    }
    if !nombre
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err("El nombre de debugfs solo admite caracteres ASCII [A-Za-z0-9_.-]".to_string());
    }
    Ok(())
}

fn validar_contrato_kernel_c(contrato: &ContratoEbpf) -> Result<(), String> {
    match &contrato.enganche {
        EngancheBpf::Tracepoint { categoria, evento } => {
            if !(categoria == "sched" && evento == "sched_process_exec") {
                return Err(format!(
                    "kernel-c v0.1 solo soporta el tracepoint nativo 'sched/sched_process_exec' o cualquier 'kprobe:<simbolo>' (recibido: {}/{})",
                    categoria, evento
                ));
            }
        }
        EngancheBpf::Kprobe { simbolo } => {
            if simbolo.is_empty()
                || simbolo.len() > 128
                || !simbolo
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            {
                return Err(format!(
                    "Símbolo kprobe inválido para kernel-c: '{}'",
                    simbolo
                ));
            }
        }
        EngancheBpf::Xdp { .. } => {
            return Err(
                "kernel-c v0.1 no soporta enganches XDP; usa 'traza:sched/sched_process_exec' o 'kprobe:<simbolo>'"
                    .to_string(),
            );
        }
    }

    for mapa in &contrato.mapas {
        if mapa.tipo == TipoMapaBpf::RingBuf {
            return Err(format!(
                "El mapa ringbuf '{}' no está soportado en kernel-c v0.1; usa 'mapa' o 'mapa_hash'",
                mapa.nombre
            ));
        }
        if mapa.max_entries == 0 || mapa.max_entries > MAX_ENTRADAS_ESTATICAS {
            return Err(format!(
                "El mapa '{}' declara {} entradas; el límite estático de kernel-c v0.1 es 1..={}",
                mapa.nombre, mapa.max_entries, MAX_ENTRADAS_ESTATICAS
            ));
        }
    }

    Ok(())
}

/// Compila un AST ya parseado de Lux en un archivo fuente C autocontenido para Linux 6.6+ (`obj-y`).
pub fn compilar_programa_kernel_c(
    programa: &Programa,
    opciones: &OpcionesKernelC,
) -> Result<ProgramaKernelC, String> {
    if opciones.incluir_debugfs {
        validar_nombre_debugfs(&opciones.nombre_debugfs)?;
    }

    let contrato = analizar_capacidades_ebpf(&programa.sentencias)?;
    validar_contrato_kernel_c(&contrato)?;

    let mut globales = Vec::new();
    let mut funciones = Vec::new();
    for s in &programa.sentencias {
        match s {
            Sentencia::Pide { .. } => {}
            Sentencia::Funcion { .. } => funciones.push(s),
            _ => globales.push(s),
        }
    }

    let mut comp = CompiladorKernelC::nuevo(&contrato);
    let mut tiene_ctx = false;

    let termina_en_retorna = if !funciones.is_empty() {
        if !globales.is_empty() {
            return Err(
                "En modo kernel-c v0.1 no mezcles sentencias globales con funciones; usa solo sentencias de nivel superior o una única función de entrada"
                    .to_string(),
            );
        }
        if funciones.len() > 1 {
            return Err(
                "En modo kernel-c v0.1 solo se admite una función de entrada por archivo"
                    .to_string(),
            );
        }
        let Sentencia::Funcion {
            parametros,
            cuerpo,
            linea,
            ..
        } = funciones[0]
        else {
            unreachable!();
        };
        if parametros.len() > 1 {
            return Err(format!(
                "Línea {}: la función de entrada acepta 0 o 1 parámetro (contexto), se recibieron {}",
                linea,
                parametros.len()
            ));
        }
        if let Some(param) = parametros.first() {
            let c_ident = comp.registrar_var(&param.nombre, true, *linea)?;
            let _ = writeln!(comp.cuerpo, "\t{} = lux_ctx;", c_ident);
            tiene_ctx = true;
        }
        for s in cuerpo {
            comp.compilar_sentencia(s)?;
        }
        matches!(cuerpo.last(), Some(Sentencia::Retorna { .. }))
    } else {
        for s in &globales {
            comp.compilar_sentencia(s)?;
        }
        matches!(globales.last(), Some(Sentencia::Retorna { .. }))
    };

    if !termina_en_retorna {
        comp.cuerpo.push_str("\treturn 0;\n");
    }

    let codigo_c = emitir_archivo_c(&contrato, &comp, tiene_ctx, opciones);

    Ok(ProgramaKernelC { contrato, codigo_c })
}

/// Parsea código fuente `.lux` y genera `lux_core.c`.
pub fn compilar_fuente_kernel_c(
    codigo: &str,
    opciones: &OpcionesKernelC,
) -> Result<ProgramaKernelC, String> {
    let programa = crate::parser::parsear(codigo).map_err(|e| e.to_string())?;
    compilar_programa_kernel_c(&programa, opciones)
}

fn emitir_archivo_c(
    contrato: &ContratoEbpf,
    comp: &CompiladorKernelC<'_>,
    tiene_ctx: bool,
    opciones: &OpcionesKernelC,
) -> String {
    let mut out = String::with_capacity(4096);

    let origen = opciones.archivo_origen.as_deref().unwrap_or("<fuente.lux>");

    let _ = writeln!(
        out,
        "// SPDX-License-Identifier: GPL-2.0\n\
         /*\n\
          * Generado automáticamente por lux-compiler v{} (backend kernel-c)\n\
          * Origen: {}\n\
          * Modo: built-in (obj-y), cero printk/dmesg, cero símbolos exportados (ABI-safe)\n\
          */\n",
        env!("CARGO_PKG_VERSION"),
        origen
    );

    // Cabeceras base del kernel Linux 6.6
    out.push_str(
        "#include <linux/atomic.h>\n\
         #include <linux/compiler.h>\n\
         #include <linux/cred.h>\n\
         #include <linux/init.h>\n\
         #include <linux/kernel.h>\n\
         #include <linux/ktime.h>\n\
         #include <linux/sched.h>\n\
         #include <linux/smp.h>\n\
         #include <linux/spinlock.h>\n\
         #include <linux/types.h>\n\
         #include <linux/user_namespace.h>\n",
    );

    match &contrato.enganche {
        EngancheBpf::Tracepoint { .. } => {
            out.push_str("#include <linux/binfmts.h>\n#include <trace/events/sched.h>\n");
        }
        EngancheBpf::Kprobe { .. } => {
            out.push_str("#include <linux/kprobes.h>\n");
        }
        EngancheBpf::Xdp { .. } => unreachable!(),
    }

    if opciones.incluir_debugfs {
        out.push_str(
            "#ifdef CONFIG_DEBUG_FS\n\
             #include <linux/debugfs.h>\n\
             #include <linux/seq_file.h>\n\
             #endif\n",
        );
    }

    // Helpers aritméticos seguros contra división por cero y overflow de INT64_MIN / -1
    out.push_str(
        "\n\
         static __maybe_unused s64 lux_div_s64(s64 a, s64 b)\n\
         {\n\
         \tif (b == 0 || (a == S64_MIN && b == -1))\n\
         \t\treturn 0;\n\
         \treturn a / b;\n\
         }\n\
         \n\
         static __maybe_unused s64 lux_mod_s64(s64 a, s64 b)\n\
         {\n\
         \tif (b == 0 || (a == S64_MIN && b == -1))\n\
         \t\treturn 0;\n\
         \treturn a % b;\n\
         }\n",
    );

    // Emisión de mapas estáticos en .bss
    for mapa in &contrato.mapas {
        let pref = prefijo_mapa(mapa);
        let max_const = format!("{}_MAX", pref.to_ascii_uppercase());
        match mapa.tipo {
            TipoMapaBpf::Array => {
                let _ = write!(
                    out,
                    "\n\
                     #define {MAX} {N}U\n\
                     static atomic64_t {P}[{MAX}];\n\
                     \n\
                     static __maybe_unused s64 {P}_leer(s64 clave)\n\
                     {{\n\
                     \tif (clave < 0 || (u64)clave >= {MAX})\n\
                     \t\treturn 0;\n\
                     \treturn atomic64_read(&{P}[(u64)clave]);\n\
                     }}\n\
                     \n\
                     static __maybe_unused s64 {P}_escribir(s64 clave, s64 valor)\n\
                     {{\n\
                     \tif (clave < 0 || (u64)clave >= {MAX})\n\
                     \t\treturn -1;\n\
                     \tatomic64_set(&{P}[(u64)clave], valor);\n\
                     \treturn 0;\n\
                     }}\n\
                     \n\
                     static __maybe_unused s64 {P}_inc(s64 clave, s64 delta)\n\
                     {{\n\
                     \tif (clave < 0 || (u64)clave >= {MAX})\n\
                     \t\treturn 0;\n\
                     \treturn atomic64_add_return(delta, &{P}[(u64)clave]);\n\
                     }}\n",
                    MAX = max_const,
                    N = mapa.max_entries,
                    P = pref
                );
            }
            TipoMapaBpf::Hash => {
                let _ = write!(
                    out,
                    "\n\
                     #define {MAX} {N}U\n\
                     struct {P}_entrada {{\n\
                     \tu8 estado; /* 0=vacio, 1=ocupado, 2=borrado */\n\
                     \ts64 clave;\n\
                     \ts64 valor;\n\
                     }};\n\
                     static struct {P}_entrada {P}[{MAX}];\n\
                     static DEFINE_RAW_SPINLOCK({P}_lock);\n\
                     \n\
                     static __maybe_unused u32 {P}_idx(s64 clave)\n\
                     {{\n\
                     \tu64 h = (u64)clave * 11400714819323198485ULL;\n\
                     \th ^= h >> 33;\n\
                     \treturn (u32)(h % {MAX});\n\
                     }}\n\
                     \n\
                     static __maybe_unused s64 {P}_leer(s64 clave)\n\
                     {{\n\
                     \tunsigned long flags;\n\
                     \tu32 base = {P}_idx(clave);\n\
                     \tu32 i;\n\
                     \ts64 res = 0;\n\
                     \n\
                     \traw_spin_lock_irqsave(&{P}_lock, flags);\n\
                     \tfor (i = 0; i < {MAX}; i++) {{\n\
                     \t\tu32 pos = (base + i) % {MAX};\n\
                     \t\tu8 st = {P}[pos].estado;\n\
                     \t\tif (st == 0)\n\
                     \t\t\tbreak;\n\
                     \t\tif (st == 1 && {P}[pos].clave == clave) {{\n\
                     \t\t\tres = {P}[pos].valor;\n\
                     \t\t\tbreak;\n\
                     \t\t}}\n\
                     \t}}\n\
                     \traw_spin_unlock_irqrestore(&{P}_lock, flags);\n\
                     \treturn res;\n\
                     }}\n\
                     \n\
                     static __maybe_unused s64 {P}_escribir(s64 clave, s64 valor)\n\
                     {{\n\
                     \tunsigned long flags;\n\
                     \tu32 base = {P}_idx(clave);\n\
                     \tu32 i;\n\
                     \ts64 hueco = -1;\n\
                     \ts64 res = -1;\n\
                     \n\
                     \traw_spin_lock_irqsave(&{P}_lock, flags);\n\
                     \tfor (i = 0; i < {MAX}; i++) {{\n\
                     \t\tu32 pos = (base + i) % {MAX};\n\
                     \t\tu8 st = {P}[pos].estado;\n\
                     \t\tif (st == 1 && {P}[pos].clave == clave) {{\n\
                     \t\t\t{P}[pos].valor = valor;\n\
                     \t\t\tres = 0;\n\
                     \t\t\tgoto salir;\n\
                     \t\t}}\n\
                     \t\tif (st == 2 && hueco < 0)\n\
                     \t\t\thueco = (s64)pos;\n\
                     \t\tif (st == 0) {{\n\
                     \t\t\tu32 dst = (hueco >= 0) ? (u32)hueco : pos;\n\
                     \t\t\t{P}[dst].estado = 1;\n\
                     \t\t\t{P}[dst].clave = clave;\n\
                     \t\t\t{P}[dst].valor = valor;\n\
                     \t\t\tres = 0;\n\
                     \t\t\tgoto salir;\n\
                     \t\t}}\n\
                     \t}}\n\
                     \tif (hueco >= 0) {{\n\
                     \t\t{P}[(u32)hueco].estado = 1;\n\
                     \t\t{P}[(u32)hueco].clave = clave;\n\
                     \t\t{P}[(u32)hueco].valor = valor;\n\
                     \t\tres = 0;\n\
                     \t}}\n\
                     salir:\n\
                     \traw_spin_unlock_irqrestore(&{P}_lock, flags);\n\
                     \treturn res;\n\
                     }}\n\
                     \n\
                     static __maybe_unused s64 {P}_inc(s64 clave, s64 delta)\n\
                     {{\n\
                     \tunsigned long flags;\n\
                     \tu32 base = {P}_idx(clave);\n\
                     \tu32 i;\n\
                     \ts64 hueco = -1;\n\
                     \ts64 res = 0;\n\
                     \n\
                     \traw_spin_lock_irqsave(&{P}_lock, flags);\n\
                     \tfor (i = 0; i < {MAX}; i++) {{\n\
                     \t\tu32 pos = (base + i) % {MAX};\n\
                     \t\tu8 st = {P}[pos].estado;\n\
                     \t\tif (st == 1 && {P}[pos].clave == clave) {{\n\
                     \t\t\t{P}[pos].valor = (s64)((u64){P}[pos].valor + (u64)delta);\n\
                     \t\t\tres = {P}[pos].valor;\n\
                     \t\t\tgoto salir;\n\
                     \t\t}}\n\
                     \t\tif (st == 2 && hueco < 0)\n\
                     \t\t\thueco = (s64)pos;\n\
                     \t\tif (st == 0) {{\n\
                     \t\t\tu32 dst = (hueco >= 0) ? (u32)hueco : pos;\n\
                     \t\t\t{P}[dst].estado = 1;\n\
                     \t\t\t{P}[dst].clave = clave;\n\
                     \t\t\t{P}[dst].valor = delta;\n\
                     \t\t\tres = delta;\n\
                     \t\t\tgoto salir;\n\
                     \t\t}}\n\
                     \t}}\n\
                     \tif (hueco >= 0) {{\n\
                     \t\t{P}[(u32)hueco].estado = 1;\n\
                     \t\t{P}[(u32)hueco].clave = clave;\n\
                     \t\t{P}[(u32)hueco].valor = delta;\n\
                     \t\tres = delta;\n\
                     \t}}\n\
                     salir:\n\
                     \traw_spin_unlock_irqrestore(&{P}_lock, flags);\n\
                     \treturn res;\n\
                     }}\n\
                     \n\
                     static __maybe_unused s64 {P}_borrar(s64 clave)\n\
                     {{\n\
                     \tunsigned long flags;\n\
                     \tu32 base = {P}_idx(clave);\n\
                     \tu32 i;\n\
                     \ts64 res = -1;\n\
                     \n\
                     \traw_spin_lock_irqsave(&{P}_lock, flags);\n\
                     \tfor (i = 0; i < {MAX}; i++) {{\n\
                     \t\tu32 pos = (base + i) % {MAX};\n\
                     \t\tu8 st = {P}[pos].estado;\n\
                     \t\tif (st == 0)\n\
                     \t\t\tbreak;\n\
                     \t\tif (st == 1 && {P}[pos].clave == clave) {{\n\
                     \t\t\t{P}[pos].estado = 2;\n\
                     \t\t\tres = 0;\n\
                     \t\t\tbreak;\n\
                     \t\t}}\n\
                     \t}}\n\
                     \traw_spin_unlock_irqrestore(&{P}_lock, flags);\n\
                     \treturn res;\n\
                     }}\n",
                    MAX = max_const,
                    N = mapa.max_entries,
                    P = pref
                );
            }
            TipoMapaBpf::RingBuf => unreachable!(),
        }
    }

    // Contador interno de activaciones del programa Lux
    out.push_str("\nstatic atomic64_t lux_core_eventos;\n");

    // Función principal transpilada desde Lux (variables locales elevadas al inicio)
    out.push_str("\nstatic s64 lux_prog_exec(s64 lux_ctx)\n{\n");
    for decl in &comp.declaraciones {
        let _ = writeln!(out, "\ts64 {} __maybe_unused = 0;", decl);
    }
    if !tiene_ctx {
        out.push_str("\t(void)lux_ctx;\n");
    }
    out.push_str("\tatomic64_inc(&lux_core_eventos);\n");
    out.push_str(&comp.cuerpo);
    out.push_str("}\n");

    // Gancho de kernel nativo
    match &contrato.enganche {
        EngancheBpf::Tracepoint { .. } => {
            out.push_str(
                "\n\
                 static void lux_tp_sched_process_exec(void *data,\n\
                 \t\t\t\t      struct task_struct *p,\n\
                 \t\t\t\t      pid_t old_pid,\n\
                 \t\t\t\t      struct linux_binprm *bprm)\n\
                 {\n\
                 \t(void)data;\n\
                 \t(void)p;\n\
                 \t(void)old_pid;\n\
                 \t(void)bprm;\n\
                 \t(void)lux_prog_exec(0);\n\
                 }\n",
            );
        }
        EngancheBpf::Kprobe { simbolo } => {
            let _ = write!(
                out,
                "\n\
                 static int lux_kp_pre(struct kprobe *p, struct pt_regs *regs)\n\
                 {{\n\
                 \t(void)p;\n\
                 \t(void)lux_prog_exec((s64)(unsigned long)regs);\n\
                 \treturn 0;\n\
                 }}\n\
                 \n\
                 static struct kprobe lux_kp = {{\n\
                 \t.symbol_name = \"{}\",\n\
                 \t.pre_handler = lux_kp_pre,\n\
                 }};\n",
                simbolo
            );
        }
        EngancheBpf::Xdp { .. } => unreachable!(),
    }

    // Nodo debugfs opcional (0400 root-only, sin dormir bajo spinlock)
    if opciones.incluir_debugfs {
        let enganche_desc = match &contrato.enganche {
            EngancheBpf::Tracepoint { categoria, evento } => {
                format!("tracepoint:{}/{}", categoria, evento)
            }
            EngancheBpf::Kprobe { simbolo } => format!("kprobe:{}", simbolo),
            EngancheBpf::Xdp { .. } => unreachable!(),
        };

        out.push_str("\n#ifdef CONFIG_DEBUG_FS\n");
        let _ = write!(
            out,
            "static int lux_core_show(struct seq_file *m, void *v)\n\
             {{\n\
             \t(void)v;\n\
             \tseq_printf(m, \"lux_core=activo enganche={} eventos=%lld\\n\",\n\
             \t\t   (long long)atomic64_read(&lux_core_eventos));\n",
            enganche_desc
        );

        for mapa in &contrato.mapas {
            let pref = prefijo_mapa(mapa);
            let max_const = format!("{}_MAX", pref.to_ascii_uppercase());
            match mapa.tipo {
                TipoMapaBpf::Array => {
                    let _ = write!(
                        out,
                        "\t{{\n\
                         \t\tu32 i;\n\
                         \t\tseq_puts(m, \"[{NOMBRE}]\\n\");\n\
                         \t\tfor (i = 0; i < {MAX}; i++) {{\n\
                         \t\t\ts64 val = atomic64_read(&{P}[i]);\n\
                         \t\t\tif (val != 0)\n\
                         \t\t\t\tseq_printf(m, \"%u=%lld\\n\", i, (long long)val);\n\
                         \t\t}}\n\
                         \t}}\n",
                        NOMBRE = mapa.nombre,
                        MAX = max_const,
                        P = pref
                    );
                }
                TipoMapaBpf::Hash => {
                    let _ = write!(
                        out,
                        "\t{{\n\
                         \t\tu32 i;\n\
                         \t\tseq_puts(m, \"[{NOMBRE}]\\n\");\n\
                         \t\tfor (i = 0; i < {MAX}; i++) {{\n\
                         \t\t\tunsigned long flags;\n\
                         \t\t\tbool ok = false;\n\
                         \t\t\ts64 k = 0, val = 0;\n\
                         \t\t\traw_spin_lock_irqsave(&{P}_lock, flags);\n\
                         \t\t\tif ({P}[i].estado == 1) {{\n\
                         \t\t\t\tok = true;\n\
                         \t\t\t\tk = {P}[i].clave;\n\
                         \t\t\t\tval = {P}[i].valor;\n\
                         \t\t\t}}\n\
                         \t\t\traw_spin_unlock_irqrestore(&{P}_lock, flags);\n\
                         \t\t\tif (ok)\n\
                         \t\t\t\tseq_printf(m, \"%lld=%lld\\n\", (long long)k, (long long)val);\n\
                         \t\t}}\n\
                         \t}}\n",
                        NOMBRE = mapa.nombre,
                        MAX = max_const,
                        P = pref
                    );
                }
                TipoMapaBpf::RingBuf => unreachable!(),
            }
        }

        out.push_str(
            "\treturn 0;\n\
             }\n\
             DEFINE_SHOW_ATTRIBUTE(lux_core);\n\
             #endif\n",
        );
    }

    // Inicialización en el arranque temprano (late_initcall)
    out.push_str("\nstatic int __init lux_core_init(void)\n{\n\tint ret;\n\n");
    match &contrato.enganche {
        EngancheBpf::Tracepoint { .. } => {
            out.push_str(
                "\tret = register_trace_sched_process_exec(lux_tp_sched_process_exec, NULL);\n\
                 \tif (ret)\n\
                 \t\treturn ret;\n",
            );
        }
        EngancheBpf::Kprobe { .. } => {
            out.push_str(
                "\tret = register_kprobe(&lux_kp);\n\
                 \tif (ret)\n\
                 \t\treturn ret;\n",
            );
        }
        EngancheBpf::Xdp { .. } => unreachable!(),
    }

    if opciones.incluir_debugfs {
        let _ = write!(
            out,
            "\n#ifdef CONFIG_DEBUG_FS\n\
             \tdebugfs_create_file(\"{}\", 0400, NULL, NULL, &lux_core_fops);\n\
             #endif\n",
            opciones.nombre_debugfs
        );
    }

    out.push_str("\treturn 0;\n}\nlate_initcall(lux_core_init);\n");

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compila_tracepoint_con_mapas_y_debugfs_sin_printk() {
        let codigo = r#"
            pide ebpf "traza:sched/sched_process_exec"
            pide ebpf "mapa:totales:4"
            pide ebpf "mapa_hash:por_uid:256"

            sea uid = k_uid()
            k_mapa_inc("totales", 0)
            si uid == 0 {
                k_mapa_inc("totales", 1)
            }
            k_mapa_inc("por_uid", uid)
        "#;

        let res = compilar_fuente_kernel_c(codigo, &OpcionesKernelC::default())
            .expect("debe generar C válido");
        assert!(res.codigo_c.contains("register_trace_sched_process_exec"));
        assert!(res.codigo_c.contains("late_initcall(lux_core_init);"));
        assert!(res
            .codigo_c
            .contains("atomic64_t lux_arr_totales[LUX_ARR_TOTALES_MAX];"));
        assert!(res
            .codigo_c
            .contains("DEFINE_RAW_SPINLOCK(lux_hash_por_uid_lock);"));
        assert!(res
            .codigo_c
            .contains("debugfs_create_file(\"lux_core\", 0400"));
        assert!(!res.codigo_c.contains("printk("));
        assert!(!res.codigo_c.contains("pr_info("));
        assert!(!res.codigo_c.contains("EXPORT_SYMBOL"));
    }

    #[test]
    fn compila_kprobe_sin_debugfs() {
        let codigo = r#"
            pide ebpf "kprobe:do_sys_openat2"
            pide ebpf "mapa:opens:8"
            sea pid = k_pid()
            si pid > 0 {
                k_mapa_inc("opens", 0)
            }
        "#;
        let opts = OpcionesKernelC {
            incluir_debugfs: false,
            ..OpcionesKernelC::default()
        };
        let res = compilar_fuente_kernel_c(codigo, &opts).expect("kprobe debe compilar");
        assert!(res.codigo_c.contains(".symbol_name = \"do_sys_openat2\""));
        assert!(res.codigo_c.contains("register_kprobe(&lux_kp);"));
        assert!(!res.codigo_c.contains("CONFIG_DEBUG_FS"));
        assert!(!res.codigo_c.contains("debugfs_create_file"));
    }

    #[test]
    fn rechaza_ringbuf_y_muestra_en_kernel_c() {
        let rb = r#"
            pide ebpf "traza:sched/sched_process_exec"
            pide ebpf "ringbuf:ev:64"
            k_ringbuf_enviar("ev", k_pid())
        "#;
        assert!(compilar_fuente_kernel_c(rb, &OpcionesKernelC::default()).is_err());

        let m = r#"
            pide ebpf "kprobe:do_sys_openat2"
            muestra 1
        "#;
        assert!(compilar_fuente_kernel_c(m, &OpcionesKernelC::default()).is_err());
    }

    #[test]
    fn sanitiza_identificadores_unicode_espanol_sin_colisiones() {
        let a = sanitizar_ident("año");
        let b = sanitizar_ident("aío");
        let c = sanitizar_ident("configuración");
        assert_ne!(a, b);
        assert!(a.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_'));
        assert!(c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_'));
    }
}
