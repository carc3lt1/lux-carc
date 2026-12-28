//! Generador de bytecode eBPF desde el AST determinista de Lux.
//!
//! Cero dependencias del sistema operativo: compila tanto en CLI como en `--features playground`.

use std::collections::HashMap;

use crate::ast::{Expr, OpBinario, OpUnario, Programa, Sentencia};
use crate::ebpf::capacidades::{
    analizar_capacidades_ebpf, ContratoEbpf, DescriptorMapa, TipoMapaBpf, TipoProgramaBpf,
};
use crate::ebpf::isa::{helpers, BpfInsn, CondicionSalto, EnsambladorBpf, R0, R1, R10, R2, R3, R4};

const LIMITE_PILA_BPF: i16 = -512;
const MAX_ITERACIONES_RANGO: i64 = 1024;
const MAX_CAMPOS_RINGBUF: usize = 8;

/// Resultado compilado listo para serializar, inspeccionar o cargar vía `SYS_bpf`.
#[derive(Debug, Clone)]
pub struct ProgramaEbpf {
    pub contrato: ContratoEbpf,
    pub ensamblador: EnsambladorBpf,
    pub bytes_pila: usize,
}

impl ProgramaEbpf {
    pub fn instrucciones(&self) -> &[BpfInsn] {
        self.ensamblador.instrucciones()
    }

    pub fn parches_mapa(&self) -> &[(usize, String)] {
        self.ensamblador.parches_mapa()
    }

    pub fn a_bytes(&self) -> Vec<u8> {
        self.ensamblador.a_bytes()
    }
}

#[derive(Debug, Clone, Copy)]
struct SlotVar {
    offset: i16,
    inmutable: bool,
}

#[derive(Debug, Default)]
struct BucleCtx {
    saltos_romper: Vec<usize>,
    saltos_continuar: Vec<usize>,
}

struct CompiladorEbpf {
    contrato: ContratoEbpf,
    asm: EnsambladorBpf,
    ambitos: Vec<HashMap<String, SlotVar>>,
    pila_actual: i16,
    pila_max: usize,
    bucles: Vec<BucleCtx>,
}

/// Compila un `Programa` parseado de Lux a bytecode eBPF validado por `pide ebpf`.
pub fn compilar_ebpf(programa: &Programa) -> Result<ProgramaEbpf, String> {
    let contrato = analizar_capacidades_ebpf(&programa.sentencias)?;

    let mut funciones = Vec::new();
    let mut globales = Vec::new();
    for s in &programa.sentencias {
        match s {
            Sentencia::Pide { .. } => {}
            Sentencia::Funcion { .. } => funciones.push(s),
            otra => globales.push(otra),
        }
    }

    let mut comp = CompiladorEbpf {
        contrato,
        asm: EnsambladorBpf::nuevo(),
        ambitos: vec![HashMap::new()],
        pila_actual: 0,
        pila_max: 0,
        bucles: Vec::new(),
    };

    let termina_en_retorna = if !funciones.is_empty() {
        if !globales.is_empty() {
            return Err(
                "En modo eBPF v0.1 no mezcles sentencias globales con funciones; usa solo sentencias de nivel superior o una única función de entrada".to_string(),
            );
        }
        if funciones.len() > 1 {
            return Err(
                "En modo eBPF v0.1 solo se admite una función de entrada por archivo".to_string(),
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
                "Línea {}: la función de entrada eBPF acepta 0 o 1 parámetro (puntero de contexto), se recibieron {}",
                linea,
                parametros.len()
            ));
        }
        if let Some(param) = parametros.first() {
            let off = comp.reservar_slot(*linea)?;
            // R1 contiene el puntero de contexto (PTR_TO_CTX) al entrar al programa eBPF.
            comp.asm.emitir(BpfInsn::stx_dw(R10, R1, off));
            comp.registrar_var(&param.nombre, off, true, *linea)?;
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
        let ret_defecto = match comp.contrato.tipo_programa() {
            TipoProgramaBpf::Xdp => 2, // XDP_PASS
            TipoProgramaBpf::Tracepoint | TipoProgramaBpf::Kprobe => 0,
        };
        comp.asm.emitir(BpfInsn::mov64_imm(R0, ret_defecto));
        comp.asm.emitir(BpfInsn::exit());
    }

    Ok(ProgramaEbpf {
        contrato: comp.contrato,
        ensamblador: comp.asm,
        bytes_pila: comp.pila_max,
    })
}

impl CompiladorEbpf {
    fn reservar_slot(&mut self, linea: usize) -> Result<i16, String> {
        let nuevo = self
            .pila_actual
            .checked_sub(8)
            .ok_or_else(|| format!("Línea {}: desbordamiento de pila eBPF", linea))?;
        if nuevo < LIMITE_PILA_BPF {
            return Err(format!(
                "Línea {}: se superó el límite de pila eBPF de 512 bytes",
                linea
            ));
        }
        self.pila_actual = nuevo;
        self.pila_max = self.pila_max.max((-nuevo) as usize);
        Ok(nuevo)
    }

    fn registrar_var(
        &mut self,
        nombre: &str,
        offset: i16,
        inmutable: bool,
        linea: usize,
    ) -> Result<(), String> {
        let actual = self.ambitos.last_mut().expect("ámbito raíz ausente");
        if actual.contains_key(nombre) {
            return Err(format!(
                "Línea {}: la variable '{}' ya fue declarada en este ámbito",
                linea, nombre
            ));
        }
        actual.insert(nombre.to_string(), SlotVar { offset, inmutable });
        Ok(())
    }

    fn buscar_var(&self, nombre: &str) -> Option<SlotVar> {
        for ambito in self.ambitos.iter().rev() {
            if let Some(slot) = ambito.get(nombre) {
                return Some(*slot);
            }
        }
        None
    }

    fn emitir_constante(&mut self, reg: u8, valor: i64) {
        if let Ok(v32) = i32::try_from(valor) {
            self.asm.emitir(BpfInsn::mov64_imm(reg, v32));
        } else {
            self.asm.emitir_par(BpfInsn::ld_imm64(reg, valor as u64));
        }
    }

    fn exigir_helper(
        &self,
        helper_id: i32,
        nombre_builtin: &str,
        linea: usize,
    ) -> Result<(), String> {
        if !self.contrato.helper_permitido(helper_id) {
            return Err(format!(
                "Línea {}: '{}' no está autorizado por tus declaraciones 'pide ebpf'",
                linea, nombre_builtin
            ));
        }
        Ok(())
    }

    fn exigir_mapa(&self, expr: &Expr, linea: usize) -> Result<DescriptorMapa, String> {
        let Expr::Texto(nombre, _) = expr else {
            return Err(format!(
                "Línea {}: el nombre del mapa eBPF debe ser un texto literal (ej. \"execs\")",
                linea
            ));
        };
        self.contrato.mapa(nombre).cloned().ok_or_else(|| {
            format!(
                "Línea {}: el mapa '{}' no fue declarado con 'pide ebpf'",
                linea, nombre
            )
        })
    }

    fn compilar_bloque(&mut self, sentencias: &[Sentencia]) -> Result<(), String> {
        let marca_pila = self.pila_actual;
        self.ambitos.push(HashMap::new());
        for s in sentencias {
            self.compilar_sentencia(s)?;
        }
        self.ambitos.pop();
        self.pila_actual = marca_pila;
        Ok(())
    }

    fn compilar_sentencia(&mut self, s: &Sentencia) -> Result<(), String> {
        match s {
            Sentencia::Pide { .. } => Ok(()),
            Sentencia::Declaracion {
                nombre,
                valor,
                inmutable,
                linea,
                ..
            } => {
                self.compilar_expr(valor)?;
                let off = self.reservar_slot(*linea)?;
                self.asm.emitir(BpfInsn::stx_dw(R10, R0, off));
                self.registrar_var(nombre, off, *inmutable, *linea)
            }
            Sentencia::Asignacion {
                nombre,
                valor,
                linea,
            } => {
                let slot = self.buscar_var(nombre).ok_or_else(|| {
                    format!("Línea {}: variable '{}' no declarada", linea, nombre)
                })?;
                if slot.inmutable {
                    return Err(format!(
                        "Línea {}: no se puede reasignar la variable inmutable '{}'",
                        linea, nombre
                    ));
                }
                self.compilar_expr(valor)?;
                self.asm.emitir(BpfInsn::stx_dw(R10, R0, slot.offset));
                Ok(())
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                ..
            } => {
                let mut saltos_al_final = Vec::new();

                // Rama principal `si`
                self.compilar_expr(condicion)?;
                let mut salto_si_falso =
                    self.asm.emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
                self.compilar_bloque(bloque_si)?;
                if !ramas_sino_si.is_empty() || bloque_sino.is_some() {
                    saltos_al_final.push(self.asm.emitir(BpfInsn::ja(0)));
                }

                // Ramas `sino si`
                for (cond_rama, bloque_rama) in ramas_sino_si {
                    let inicio_rama = self.asm.posicion();
                    self.asm.parchear_salto(salto_si_falso, inicio_rama)?;
                    self.compilar_expr(cond_rama)?;
                    salto_si_falso =
                        self.asm.emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
                    self.compilar_bloque(bloque_rama)?;
                    saltos_al_final.push(self.asm.emitir(BpfInsn::ja(0)));
                }

                // Rama `sino` opcional
                let destino_falso = self.asm.posicion();
                self.asm.parchear_salto(salto_si_falso, destino_falso)?;
                if let Some(sino) = bloque_sino {
                    self.compilar_bloque(sino)?;
                }

                let fin = self.asm.posicion();
                for j in saltos_al_final {
                    self.asm.parchear_salto(j, fin)?;
                }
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
                        "Línea {}: en modo eBPF 'para' requiere límites enteros constantes para que el verificador pruebe la terminación",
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
                        "Línea {}: el rango eBPF excede el máximo de {} iteraciones estáticas",
                        linea, MAX_ITERACIONES_RANGO
                    ));
                }

                let marca_pila = self.pila_actual;
                self.ambitos.push(HashMap::new());
                let var_off = self.reservar_slot(*linea)?;
                self.emitir_constante(R0, *ini);
                self.asm.emitir(BpfInsn::stx_dw(R10, R0, var_off));
                self.registrar_var(variable, var_off, false, *linea)?;

                let inicio_bucle = self.asm.posicion();
                self.asm.emitir(BpfInsn::ldx_dw(R0, R10, var_off));
                self.emitir_constante(R1, *limite);
                let cond_salida = if *inclusivo {
                    CondicionSalto::Mayor
                } else {
                    CondicionSalto::MayorIgual
                };
                let salto_salida = self
                    .asm
                    .emitir(BpfInsn::jmp_reg(cond_salida, R0, R1, 0));

                self.bucles.push(BucleCtx::default());
                for stmt in cuerpo {
                    self.compilar_sentencia(stmt)?;
                }
                let ctx_bucle = self.bucles.pop().expect("contexto de bucle ausente");

                let pos_continuar = self.asm.posicion();
                for j in ctx_bucle.saltos_continuar {
                    self.asm.parchear_salto(j, pos_continuar)?;
                }

                self.asm.emitir(BpfInsn::ldx_dw(R0, R10, var_off));
                self.asm.emitir(BpfInsn::add64_imm(R0, 1));
                self.asm.emitir(BpfInsn::stx_dw(R10, R0, var_off));
                let salto_atras = self.asm.emitir(BpfInsn::ja(0));
                self.asm.parchear_salto(salto_atras, inicio_bucle)?;

                let fin_bucle = self.asm.posicion();
                self.asm.parchear_salto(salto_salida, fin_bucle)?;
                for j in ctx_bucle.saltos_romper {
                    self.asm.parchear_salto(j, fin_bucle)?;
                }

                self.ambitos.pop();
                self.pila_actual = marca_pila;
                Ok(())
            }
            Sentencia::Romper { linea } => {
                let ctx = self.bucles.last_mut().ok_or_else(|| {
                    format!("Línea {}: 'romper' solo puede usarse dentro de un bucle", linea)
                })?;
                let j = self.asm.emitir(BpfInsn::ja(0));
                ctx.saltos_romper.push(j);
                Ok(())
            }
            Sentencia::Continuar { linea } => {
                let ctx = self.bucles.last_mut().ok_or_else(|| {
                    format!("Línea {}: 'continuar' solo puede usarse dentro de un bucle", linea)
                })?;
                let j = self.asm.emitir(BpfInsn::ja(0));
                ctx.saltos_continuar.push(j);
                Ok(())
            }
            Sentencia::Retorna { valor, .. } => {
                if let Some(expr) = valor {
                    self.compilar_expr(expr)?;
                } else {
                    self.asm.emitir(BpfInsn::mov64_imm(R0, 0));
                }
                self.asm.emitir(BpfInsn::exit());
                Ok(())
            }
            Sentencia::Expresion { expr, .. } => self.compilar_expr(expr),
            Sentencia::Mientras { linea, .. } => Err(format!(
                "Línea {}: 'mientras' no está habilitado en modo eBPF v0.1; usa un bucle acotado 'para' con límites constantes",
                linea
            )),
            Sentencia::Muestra { linea, .. } => Err(format!(
                "Línea {}: 'muestra' no existe en Ring 0; envía datos a espacio de usuario con 'k_mapa_*' o 'k_ringbuf_enviar'",
                linea
            )),
            Sentencia::Funcion { linea, .. } => Err(format!(
                "Línea {}: no se permiten funciones anidadas en modo eBPF v0.1",
                linea
            )),
            Sentencia::Importar { linea, .. }
            | Sentencia::Estructura { linea, .. }
            | Sentencia::AsignacionAcceso { linea, .. }
            | Sentencia::Coincidir { linea, .. }
            | Sentencia::ParaLista { linea, .. }
            | Sentencia::Intentar { linea, .. }
            | Sentencia::Lanzar { linea, .. } => Err(format!(
                "Línea {}: construcción de alto nivel no soportada en el subconjunto determinista eBPF v0.1",
                linea
            )),
        }
    }

    /// Evalúa una expresión escalar dejando su valor de 64 bits en `R0`.
    fn compilar_expr(&mut self, expr: &Expr) -> Result<(), String> {
        match expr {
            Expr::Entero(v, _) => {
                self.emitir_constante(R0, *v);
                Ok(())
            }
            Expr::Booleano(b, _) => {
                self.asm.emitir(BpfInsn::mov64_imm(R0, i32::from(*b)));
                Ok(())
            }
            Expr::Variable(nombre, linea) => {
                let slot = self.buscar_var(nombre).ok_or_else(|| {
                    format!("Línea {}: variable '{}' no declarada", linea, nombre)
                })?;
                self.asm.emitir(BpfInsn::ldx_dw(R0, R10, slot.offset));
                Ok(())
            }
            Expr::Unaria { op, expr, .. } => {
                self.compilar_expr(expr)?;
                match op {
                    OpUnario::Negar => {
                        self.asm.emitir(BpfInsn::neg64(R0));
                    }
                    OpUnario::No => {
                        self.asm
                            .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 2));
                        self.asm.emitir(BpfInsn::mov64_imm(R0, 0));
                        self.asm.emitir(BpfInsn::ja(1));
                        self.asm.emitir(BpfInsn::mov64_imm(R0, 1));
                    }
                    OpUnario::BitNo => {
                        self.asm.emitir(BpfInsn::mov64_imm(R1, -1));
                        self.asm.emitir(BpfInsn::xor64_reg(R0, R1));
                    }
                }
                Ok(())
            }
            Expr::Binaria { izq, op, der, linea } => self.compilar_binaria(izq, *op, der, *linea),
            Expr::Llamada {
                nombre,
                argumentos,
                linea,
            } => self.compilar_llamada(nombre, argumentos, *linea),
            Expr::Decimal(_, linea) => Err(format!(
                "Línea {}: números decimales (punto flotante) están prohibidos en eBPF (Ring 0)",
                linea
            )),
            Expr::Texto(_, linea) | Expr::TextoInterpolado(_, linea) => Err(format!(
                "Línea {}: las cadenas dinámicas no existen en Ring 0; los literales de texto solo se aceptan como nombre de mapa en llamadas 'k_mapa_*' / 'k_ringbuf_*'",
                linea
            )),
            Expr::Lista(_, linea)
            | Expr::Mapa(_, linea)
            | Expr::CrearEstructura { linea, .. }
            | Expr::Indice { linea, .. }
            | Expr::Campo { linea, .. }
            | Expr::LlamadaMetodo { linea, .. } => Err(format!(
                "Línea {}: estructuras dinámicas/heap no permitidas en el subconjunto eBPF v0.1",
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
    ) -> Result<(), String> {
        // Cortocircuito lógico para `Y` y `O`
        if matches!(op, OpBinario::Y) {
            self.compilar_expr(izq)?;
            let salto_falso = self
                .asm
                .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
            self.compilar_expr(der)?;
            let salto_falso2 = self
                .asm
                .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
            self.asm.emitir(BpfInsn::mov64_imm(R0, 1));
            let fin = self.asm.posicion();
            self.asm.parchear_salto(salto_falso, fin)?;
            self.asm.parchear_salto(salto_falso2, fin)?;
            return Ok(());
        }

        if matches!(op, OpBinario::O) {
            self.compilar_expr(izq)?;
            let eval_der = self
                .asm
                .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
            self.asm.emitir(BpfInsn::mov64_imm(R0, 1));
            let salto_fin = self.asm.emitir(BpfInsn::ja(0));

            let pos_der = self.asm.posicion();
            self.asm.parchear_salto(eval_der, pos_der)?;
            self.compilar_expr(der)?;
            let salto_falso = self
                .asm
                .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
            self.asm.emitir(BpfInsn::mov64_imm(R0, 1));

            let fin = self.asm.posicion();
            self.asm.parchear_salto(salto_fin, fin)?;
            self.asm.parchear_salto(salto_falso, fin)?;
            return Ok(());
        }

        if matches!(op, OpBinario::Div | OpBinario::Mod) {
            if let Expr::Entero(0, _) = der {
                return Err(format!("Línea {}: división o módulo por cero", linea));
            }
        }

        // Evaluación segura: `izq` se guarda en slot temporal antes de evaluar `der`.
        let marca = self.pila_actual;
        let tmp_off = self.reservar_slot(linea)?;
        self.compilar_expr(izq)?;
        self.asm.emitir(BpfInsn::stx_dw(R10, R0, tmp_off));
        self.compilar_expr(der)?;
        self.asm.emitir(BpfInsn::mov64_reg(R1, R0));
        self.asm.emitir(BpfInsn::ldx_dw(R0, R10, tmp_off));
        self.pila_actual = marca;

        match op {
            OpBinario::Suma => {
                self.asm.emitir(BpfInsn::add64_reg(R0, R1));
            }
            OpBinario::Resta => {
                self.asm.emitir(BpfInsn::sub64_reg(R0, R1));
            }
            OpBinario::Mult => {
                self.asm.emitir(BpfInsn::mul64_reg(R0, R1));
            }
            OpBinario::Div => {
                self.asm.emitir(BpfInsn::div64_reg(R0, R1));
            }
            OpBinario::Mod => {
                self.asm.emitir(BpfInsn::mod64_reg(R0, R1));
            }
            OpBinario::BitY => {
                self.asm.emitir(BpfInsn::and64_reg(R0, R1));
            }
            OpBinario::BitO => {
                self.asm.emitir(BpfInsn::or64_reg(R0, R1));
            }
            OpBinario::BitXor => {
                self.asm.emitir(BpfInsn::xor64_reg(R0, R1));
            }
            OpBinario::DespIzq => {
                // BPF_ALU64 | BPF_LSH | BPF_X (0x6f)
                self.asm.emitir(BpfInsn::new(0x6f, R0, R1, 0, 0));
            }
            OpBinario::DespDer => {
                // BPF_ALU64 | BPF_RSH | BPF_X (0x7f)
                self.asm.emitir(BpfInsn::new(0x7f, R0, R1, 0, 0));
            }
            OpBinario::Igual
            | OpBinario::Diferente
            | OpBinario::Menor
            | OpBinario::MenorIgual
            | OpBinario::Mayor
            | OpBinario::MayorIgual => {
                let cond = match op {
                    OpBinario::Igual => CondicionSalto::Igual,
                    OpBinario::Diferente => CondicionSalto::Distinto,
                    OpBinario::Menor => CondicionSalto::Menor,
                    OpBinario::MenorIgual => CondicionSalto::MenorIgual,
                    OpBinario::Mayor => CondicionSalto::Mayor,
                    OpBinario::MayorIgual => CondicionSalto::MayorIgual,
                    _ => unreachable!(),
                };
                self.asm.emitir(BpfInsn::jmp_reg(cond, R0, R1, 2));
                self.asm.emitir(BpfInsn::mov64_imm(R0, 0));
                self.asm.emitir(BpfInsn::ja(1));
                self.asm.emitir(BpfInsn::mov64_imm(R0, 1));
            }
            OpBinario::Y | OpBinario::O => unreachable!(),
        }
        Ok(())
    }

    fn compilar_llamada(
        &mut self,
        nombre: &str,
        args: &[Expr],
        linea: usize,
    ) -> Result<(), String> {
        match nombre {
            "k_pid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                self.exigir_helper(helpers::GET_CURRENT_PID_TGID, nombre, linea)?;
                self.asm
                    .emitir(BpfInsn::call(helpers::GET_CURRENT_PID_TGID));
                self.asm.emitir(BpfInsn::rsh64_imm(R0, 32));
                Ok(())
            }
            "k_tid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                self.exigir_helper(helpers::GET_CURRENT_PID_TGID, nombre, linea)?;
                self.asm
                    .emitir(BpfInsn::call(helpers::GET_CURRENT_PID_TGID));
                // Limpiar los 32 bits superiores sin extensión de signo.
                self.asm.emitir(BpfInsn::lsh64_imm(R0, 32));
                self.asm.emitir(BpfInsn::rsh64_imm(R0, 32));
                Ok(())
            }
            "k_uid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                self.exigir_helper(helpers::GET_CURRENT_UID_GID, nombre, linea)?;
                self.asm.emitir(BpfInsn::call(helpers::GET_CURRENT_UID_GID));
                self.asm.emitir(BpfInsn::lsh64_imm(R0, 32));
                self.asm.emitir(BpfInsn::rsh64_imm(R0, 32));
                Ok(())
            }
            "k_gid" => {
                exigir_aridad(nombre, args, 0, linea)?;
                self.exigir_helper(helpers::GET_CURRENT_UID_GID, nombre, linea)?;
                self.asm.emitir(BpfInsn::call(helpers::GET_CURRENT_UID_GID));
                self.asm.emitir(BpfInsn::rsh64_imm(R0, 32));
                Ok(())
            }
            "k_tiempo_ns" => {
                exigir_aridad(nombre, args, 0, linea)?;
                self.exigir_helper(helpers::KTIME_GET_NS, nombre, linea)?;
                self.asm.emitir(BpfInsn::call(helpers::KTIME_GET_NS));
                Ok(())
            }
            "k_cpu" => {
                exigir_aridad(nombre, args, 0, linea)?;
                self.exigir_helper(helpers::GET_SMP_PROCESSOR_ID, nombre, linea)?;
                self.asm
                    .emitir(BpfInsn::call(helpers::GET_SMP_PROCESSOR_ID));
                Ok(())
            }
            "k_mapa_leer" => {
                exigir_aridad(nombre, args, 2, linea)?;
                self.exigir_helper(helpers::MAP_LOOKUP_ELEM, nombre, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                exigir_mapa_kv(&mapa, nombre, linea)?;

                let marca = self.pila_actual;
                let key_off = self.reservar_slot(linea)?;
                self.compilar_expr(&args[1])?;
                self.almacenar_clave_mapa(&mapa, key_off);

                self.asm.emitir_mapa_pendiente(R1, &mapa.nombre);
                self.asm.emitir(BpfInsn::mov64_reg(R2, R10));
                self.asm.emitir(BpfInsn::add64_imm(R2, i32::from(key_off)));
                self.asm.emitir(BpfInsn::call(helpers::MAP_LOOKUP_ELEM));

                // Comprobación obligatoria de puntero no nulo; si es NULL, R0 ya vale 0.
                self.asm
                    .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 1));
                self.asm.emitir(BpfInsn::ldx_dw(R0, R0, 0));

                self.pila_actual = marca;
                Ok(())
            }
            "k_mapa_escribir" => {
                exigir_aridad(nombre, args, 3, linea)?;
                self.exigir_helper(helpers::MAP_UPDATE_ELEM, nombre, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                exigir_mapa_kv(&mapa, nombre, linea)?;

                let marca = self.pila_actual;
                let key_off = self.reservar_slot(linea)?;
                let val_off = self.reservar_slot(linea)?;

                self.compilar_expr(&args[1])?;
                self.almacenar_clave_mapa(&mapa, key_off);

                self.compilar_expr(&args[2])?;
                self.asm.emitir(BpfInsn::stx_dw(R10, R0, val_off));

                self.asm.emitir_mapa_pendiente(R1, &mapa.nombre);
                self.asm.emitir(BpfInsn::mov64_reg(R2, R10));
                self.asm.emitir(BpfInsn::add64_imm(R2, i32::from(key_off)));
                self.asm.emitir(BpfInsn::mov64_reg(R3, R10));
                self.asm.emitir(BpfInsn::add64_imm(R3, i32::from(val_off)));
                self.asm.emitir(BpfInsn::mov64_imm(R4, 0)); // BPF_ANY
                self.asm.emitir(BpfInsn::call(helpers::MAP_UPDATE_ELEM));

                self.pila_actual = marca;
                Ok(())
            }
            "k_mapa_inc" => {
                if args.len() != 2 && args.len() != 3 {
                    return Err(format!(
                        "Línea {}: 'k_mapa_inc' espera 2 o 3 argumentos (mapa, clave[, delta])",
                        linea
                    ));
                }
                self.exigir_helper(helpers::MAP_LOOKUP_ELEM, nombre, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                exigir_mapa_kv(&mapa, nombre, linea)?;

                let marca = self.pila_actual;
                let key_off = self.reservar_slot(linea)?;
                let delta_off = if args.len() == 3 || mapa.tipo == TipoMapaBpf::Hash {
                    Some(self.reservar_slot(linea)?)
                } else {
                    None
                };

                self.compilar_expr(&args[1])?;
                self.almacenar_clave_mapa(&mapa, key_off);

                if args.len() == 3 {
                    self.compilar_expr(&args[2])?;
                    self.asm
                        .emitir(BpfInsn::stx_dw(R10, R0, delta_off.unwrap()));
                } else if let Some(d_off) = delta_off {
                    self.asm.emitir(BpfInsn::mov64_imm(R0, 1));
                    self.asm.emitir(BpfInsn::stx_dw(R10, R0, d_off));
                }

                self.asm.emitir_mapa_pendiente(R1, &mapa.nombre);
                self.asm.emitir(BpfInsn::mov64_reg(R2, R10));
                self.asm.emitir(BpfInsn::add64_imm(R2, i32::from(key_off)));
                self.asm.emitir(BpfInsn::call(helpers::MAP_LOOKUP_ELEM));

                let salto_nulo = self
                    .asm
                    .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
                if let Some(d_off) = delta_off {
                    self.asm.emitir(BpfInsn::ldx_dw(R1, R10, d_off));
                } else {
                    self.asm.emitir(BpfInsn::mov64_imm(R1, 1));
                }
                self.asm.emitir(BpfInsn::atomic_add_dw(R0, R1, 0));
                self.asm.emitir(BpfInsn::mov64_imm(R0, 1));

                if mapa.tipo == TipoMapaBpf::Hash {
                    let salto_fin = self.asm.emitir(BpfInsn::ja(0));
                    let pos_insertar = self.asm.posicion();
                    self.asm.parchear_salto(salto_nulo, pos_insertar)?;

                    let val_off = delta_off.unwrap();
                    self.asm.emitir_mapa_pendiente(R1, &mapa.nombre);
                    self.asm.emitir(BpfInsn::mov64_reg(R2, R10));
                    self.asm.emitir(BpfInsn::add64_imm(R2, i32::from(key_off)));
                    self.asm.emitir(BpfInsn::mov64_reg(R3, R10));
                    self.asm.emitir(BpfInsn::add64_imm(R3, i32::from(val_off)));
                    self.asm.emitir(BpfInsn::mov64_imm(R4, 0)); // BPF_ANY
                    self.asm.emitir(BpfInsn::call(helpers::MAP_UPDATE_ELEM));

                    let fin = self.asm.posicion();
                    self.asm.parchear_salto(salto_fin, fin)?;
                } else {
                    let fin = self.asm.posicion();
                    self.asm.parchear_salto(salto_nulo, fin)?;
                }

                self.pila_actual = marca;
                Ok(())
            }
            "k_mapa_borrar" => {
                exigir_aridad(nombre, args, 2, linea)?;
                self.exigir_helper(helpers::MAP_DELETE_ELEM, nombre, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                if mapa.tipo != TipoMapaBpf::Hash {
                    return Err(format!(
                        "Línea {}: 'k_mapa_borrar' solo se puede usar sobre mapas 'mapa_hash'",
                        linea
                    ));
                }

                let marca = self.pila_actual;
                let key_off = self.reservar_slot(linea)?;
                self.compilar_expr(&args[1])?;
                self.almacenar_clave_mapa(&mapa, key_off);

                self.asm.emitir_mapa_pendiente(R1, &mapa.nombre);
                self.asm.emitir(BpfInsn::mov64_reg(R2, R10));
                self.asm.emitir(BpfInsn::add64_imm(R2, i32::from(key_off)));
                self.asm.emitir(BpfInsn::call(helpers::MAP_DELETE_ELEM));

                self.pila_actual = marca;
                Ok(())
            }
            "k_ringbuf_enviar" => {
                if args.len() < 2 || args.len() > 1 + MAX_CAMPOS_RINGBUF {
                    return Err(format!(
                        "Línea {}: 'k_ringbuf_enviar' espera el nombre del ringbuf y entre 1 y {} valores enteros",
                        linea, MAX_CAMPOS_RINGBUF
                    ));
                }
                self.exigir_helper(helpers::RINGBUF_RESERVE, nombre, linea)?;
                self.exigir_helper(helpers::RINGBUF_SUBMIT, nombre, linea)?;
                let mapa = self.exigir_mapa(&args[0], linea)?;
                if mapa.tipo != TipoMapaBpf::RingBuf {
                    return Err(format!(
                        "Línea {}: '{}' no es un mapa de tipo 'ringbuf'",
                        linea, mapa.nombre
                    ));
                }

                let marca = self.pila_actual;
                let campos = &args[1..];
                let mut slots = Vec::with_capacity(campos.len());
                for arg in campos {
                    self.compilar_expr(arg)?;
                    let off = self.reservar_slot(linea)?;
                    self.asm.emitir(BpfInsn::stx_dw(R10, R0, off));
                    slots.push(off);
                }

                let tam_bytes = (campos.len() * 8) as i32;
                self.asm.emitir_mapa_pendiente(R1, &mapa.nombre);
                self.asm.emitir(BpfInsn::mov64_imm(R2, tam_bytes));
                self.asm.emitir(BpfInsn::mov64_imm(R3, 0));
                self.asm.emitir(BpfInsn::call(helpers::RINGBUF_RESERVE));

                // Comprobación obligatoria de reserva no nula antes de escribir y enviar.
                let salto_nulo = self
                    .asm
                    .emitir(BpfInsn::jmp_imm(CondicionSalto::Igual, R0, 0, 0));
                for (i, off) in slots.iter().enumerate() {
                    self.asm.emitir(BpfInsn::ldx_dw(R1, R10, *off));
                    self.asm.emitir(BpfInsn::stx_dw(R0, R1, (i * 8) as i16));
                }
                self.asm.emitir(BpfInsn::mov64_reg(R1, R0));
                self.asm.emitir(BpfInsn::mov64_imm(R2, 0));
                self.asm.emitir(BpfInsn::call(helpers::RINGBUF_SUBMIT));
                self.asm.emitir(BpfInsn::mov64_imm(R0, 1));

                let fin = self.asm.posicion();
                self.asm.parchear_salto(salto_nulo, fin)?;
                self.pila_actual = marca;
                Ok(())
            }
            otro => Err(format!(
                "Línea {}: función '{}' no existe en el subconjunto eBPF (Ring 0)",
                linea, otro
            )),
        }
    }

    fn almacenar_clave_mapa(&mut self, mapa: &DescriptorMapa, key_off: i16) {
        if mapa.key_size == 4 {
            self.asm.emitir(BpfInsn::stx_w(R10, R0, key_off));
        } else {
            self.asm.emitir(BpfInsn::stx_dw(R10, R0, key_off));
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

fn exigir_mapa_kv(mapa: &DescriptorMapa, builtin: &str, linea: usize) -> Result<(), String> {
    if !matches!(mapa.tipo, TipoMapaBpf::Array | TipoMapaBpf::Hash) {
        return Err(format!(
            "Línea {}: '{}' requiere un mapa 'mapa' o 'mapa_hash', pero '{}' es ringbuf",
            linea, builtin, mapa.nombre
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser;

    #[test]
    fn compila_codigo_lux_real_contador_execve_con_parser() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "mapa:execs:1"
sea uid = k_uid()
k_mapa_inc("execs", 0)
"#;
        let prog = parser::parsear(codigo).expect("debe parsear código Lux válido");
        let ebpf = compilar_ebpf(&prog).expect("debe compilar a bytecode eBPF");

        assert_eq!(ebpf.contrato.tipo_programa(), TipoProgramaBpf::Tracepoint);
        assert_eq!(ebpf.parches_mapa().len(), 1);
        assert_eq!(ebpf.parches_mapa()[0].1, "execs");
        assert!(ebpf.bytes_pila > 0 && ebpf.bytes_pila <= 512);
        // Debe contener llamadas a GET_CURRENT_UID_GID (15), MAP_LOOKUP_ELEM (1) y terminar en EXIT (0x95).
        assert!(ebpf
            .instrucciones()
            .iter()
            .any(|i| i.code == 0x85 && i.imm == helpers::GET_CURRENT_UID_GID));
        assert!(ebpf
            .instrucciones()
            .iter()
            .any(|i| i.code == 0x85 && i.imm == helpers::MAP_LOOKUP_ELEM));
        assert!(ebpf.instrucciones().iter().any(|i| i.code == 0xdb)); // atomic_add_dw
        assert_eq!(ebpf.instrucciones().last().unwrap().code, 0x95);
    }

    #[test]
    fn compila_mapa_hash_y_ringbuf_con_parches_correctos() {
        let codigo = r#"
pide ebpf "traza:sched/sched_process_exec"
pide ebpf "mapa_hash:por_uid:1024"
pide ebpf "ringbuf:eventos:64"
sea uid = k_uid()
sea pid = k_pid()
k_mapa_inc("por_uid", uid)
k_ringbuf_enviar("eventos", pid, uid, k_tiempo_ns())
"#;
        let prog = parser::parsear(codigo).expect("parseo válido");
        let ebpf = compilar_ebpf(&prog).expect("compilación válida");

        // En mapa_hash k_mapa_inc emite 2 cargas de mapa (lookup + update fallback) + 1 de ringbuf.
        let parches_hash = ebpf
            .parches_mapa()
            .iter()
            .filter(|(_, n)| n == "por_uid")
            .count();
        let parches_rb = ebpf
            .parches_mapa()
            .iter()
            .filter(|(_, n)| n == "eventos")
            .count();
        assert_eq!(parches_hash, 2);
        assert_eq!(parches_rb, 1);
        assert!(ebpf
            .instrucciones()
            .iter()
            .any(|i| i.code == 0x85 && i.imm == helpers::RINGBUF_RESERVE));
        assert!(ebpf
            .instrucciones()
            .iter()
            .any(|i| i.code == 0x85 && i.imm == helpers::RINGBUF_SUBMIT));
    }

    #[test]
    fn xdp_retorna_xdp_pass_por_defecto_y_bloquea_k_uid() {
        let ok_prog = parser::parsear("pide ebpf \"xdp:wlan0\"\nsea t = k_tiempo_ns()\n")
            .expect("parseo xdp");
        let ebpf = compilar_ebpf(&ok_prog).expect("compila xdp");
        let insns = ebpf.instrucciones();
        let penultima = insns[insns.len() - 2];
        assert_eq!(penultima, BpfInsn::mov64_imm(R0, 2)); // XDP_PASS
        assert_eq!(insns[insns.len() - 1], BpfInsn::exit());

        let bad_prog = parser::parsear("pide ebpf \"xdp:wlan0\"\nsea u = k_uid()\n")
            .expect("parseo xdp con k_uid");
        let err = compilar_ebpf(&bad_prog).unwrap_err();
        assert!(err.contains("no está autorizado"));
    }

    #[test]
    fn compila_condicional_y_bucle_acotado_con_saltos_validos() {
        let prog = Programa {
            sentencias: vec![
                Sentencia::Pide {
                    capacidad: "ebpf".into(),
                    recurso: Some("traza:sched/sched_process_exec".into()),
                    linea: 1,
                },
                Sentencia::Declaracion {
                    nombre: "acc".into(),
                    tipo: None,
                    valor: Expr::Entero(0, 2),
                    inmutable: false,
                    linea: 2,
                },
                Sentencia::ParaRango {
                    variable: "i".into(),
                    inicio: Expr::Entero(0, 3),
                    fin: Expr::Entero(5, 3),
                    inclusivo: false,
                    cuerpo: vec![Sentencia::Si {
                        condicion: Expr::Binaria {
                            izq: Box::new(Expr::Variable("i".into(), 4)),
                            op: OpBinario::Igual,
                            der: Box::new(Expr::Entero(3, 4)),
                            linea: 4,
                        },
                        bloque_si: vec![Sentencia::Romper { linea: 5 }],
                        ramas_sino_si: vec![],
                        bloque_sino: Some(vec![Sentencia::Asignacion {
                            nombre: "acc".into(),
                            valor: Expr::Binaria {
                                izq: Box::new(Expr::Variable("acc".into(), 6)),
                                op: OpBinario::Suma,
                                der: Box::new(Expr::Variable("i".into(), 6)),
                                linea: 6,
                            },
                            linea: 6,
                        }]),
                        linea: 4,
                    }],
                    linea: 3,
                },
                Sentencia::Retorna {
                    valor: Some(Expr::Variable("acc".into(), 8)),
                    linea: 8,
                },
            ],
        };

        let ebpf = compilar_ebpf(&prog).expect("debe compilar si + para acotado");
        let len = ebpf.instrucciones().len() as isize;
        // Verificar que todos los saltos caen dentro de los límites [0, len)
        for (idx, insn) in ebpf.instrucciones().iter().enumerate() {
            let clase = insn.code & 0x07;
            if clase == 0x05 && insn.code != 0x85 && insn.code != 0x95 {
                let destino = (idx as isize) + 1 + (insn.off as isize);
                assert!(
                    destino >= 0 && destino < len,
                    "salto fuera de rango en idx {}: destino={} len={}",
                    idx,
                    destino,
                    len
                );
            }
        }
    }

    #[test]
    fn rechaza_decimales_y_mapas_no_declarados() {
        let prog_float =
            parser::parsear("pide ebpf \"traza:sched/sched_process_exec\"\nsea x = 3.14\n")
                .expect("parseo decimal");
        let err = compilar_ebpf(&prog_float).unwrap_err();
        assert!(err.contains("punto flotante"));

        let prog_mapa = parser::parsear(
            "pide ebpf \"traza:sched/sched_process_exec\"\nk_mapa_inc(\"fantasma\", 0)\n",
        )
        .expect("parseo mapa");
        let err2 = compilar_ebpf(&prog_mapa).unwrap_err();
        assert!(err2.contains("no está autorizado") || err2.contains("no fue declarado"));
    }
}
