use crate::ast::{Acceso, Expr, OpBinario, OpUnario, Programa, SegmentoTexto, Sentencia};

const MAX_PASADAS_OPT: usize = 3;

/// Optimiza un AST Lux en punto fijo (máximo 3 pasadas) preservando al 100%
/// la semántica de ejecución y los traps en tiempo de ejecución (división/módulo por cero, overflows).
pub fn optimizar(programa: &Programa) -> Programa {
    let mut sentencias = programa.sentencias.clone();
    for _ in 0..MAX_PASADAS_OPT {
        let mut cambio = false;
        sentencias = optimizar_bloque(sentencias, true, &mut cambio);
        if !cambio {
            break;
        }
    }
    Programa { sentencias }
}

fn es_declaracion_raiz_preservable(s: &Sentencia) -> bool {
    matches!(
        s,
        Sentencia::Pide { .. }
            | Sentencia::Importar { .. }
            | Sentencia::Estructura { .. }
            | Sentencia::Funcion { .. }
    )
}

fn es_terminador(s: &Sentencia) -> bool {
    matches!(
        s,
        Sentencia::Retorna { .. }
            | Sentencia::Romper { .. }
            | Sentencia::Continuar { .. }
            | Sentencia::Lanzar { .. }
    )
}

fn contiene_declaracion_directa(bloque: &[Sentencia]) -> bool {
    bloque
        .iter()
        .any(|s| matches!(s, Sentencia::Declaracion { .. }))
}

fn es_expr_pura(e: &Expr) -> bool {
    match e {
        Expr::Entero(_, _)
        | Expr::Decimal(_, _)
        | Expr::Booleano(_, _)
        | Expr::Texto(_, _)
        | Expr::Variable(_, _) => true,
        Expr::TextoInterpolado(segs, _) => segs.iter().all(|seg| match seg {
            SegmentoTexto::Literal(_) => true,
            SegmentoTexto::Expresion(inner) => es_expr_pura(inner),
        }),
        Expr::Lista(elems, _) => elems.iter().all(es_expr_pura),
        Expr::Mapa(pares, _) => pares
            .iter()
            .all(|(k, v)| es_expr_pura(k) && es_expr_pura(v)),
        Expr::CrearEstructura { campos, .. } => campos.iter().all(|(_, v)| es_expr_pura(v)),
        Expr::Unaria {
            op: OpUnario::Negar,
            expr,
            ..
        } => {
            matches!(expr.as_ref(), Expr::Entero(v, _) if *v != i64::MIN)
                || matches!(expr.as_ref(), Expr::Decimal(_, _))
                || es_expr_pura_sin_trampas_enteras(expr)
        }
        Expr::Unaria { expr, .. } => es_expr_pura(expr),
        Expr::Binaria { izq, op, der, .. } => {
            if matches!(op, OpBinario::Div | OpBinario::Mod) {
                let div_seguro = match der.as_ref() {
                    Expr::Entero(b, _) => *b != 0 && *b != -1,
                    Expr::Decimal(b, _) => b.is_finite() && *b != 0.0,
                    _ => false,
                };
                div_seguro && es_expr_pura(izq)
            } else {
                es_expr_pura(izq) && es_expr_pura(der)
            }
        }
        Expr::Indice { .. } | Expr::Campo { .. } | Expr::Llamada { .. } => false,
    }
}

fn es_expr_pura_sin_trampas_enteras(e: &Expr) -> bool {
    !matches!(
        e,
        Expr::Llamada { .. } | Expr::Indice { .. } | Expr::Campo { .. }
    ) && es_expr_pura(e)
}

fn optimizar_bloque(bloque: Vec<Sentencia>, es_raiz: bool, cambio: &mut bool) -> Vec<Sentencia> {
    let mut salida = Vec::with_capacity(bloque.len());
    let mut inalcanzable = false;

    for s in bloque {
        if inalcanzable {
            if es_raiz && es_declaracion_raiz_preservable(&s) {
                salida.push(optimizar_sentencia_unica(s, cambio));
            } else {
                *cambio = true;
            }
            continue;
        }

        optimizar_y_emitir_sentencia(s, &mut salida, &mut inalcanzable, cambio);
    }

    salida
}

fn optimizar_sentencia_unica(s: Sentencia, cambio: &mut bool) -> Sentencia {
    match s {
        Sentencia::Funcion {
            nombre,
            parametros,
            tipo_retorno,
            cuerpo,
            linea,
        } => Sentencia::Funcion {
            nombre,
            parametros,
            tipo_retorno,
            cuerpo: optimizar_bloque(cuerpo, false, cambio),
            linea,
        },
        otro => otro,
    }
}

fn emitir_bloque_vivo_si(
    bloque: Vec<Sentencia>,
    linea: usize,
    salida: &mut Vec<Sentencia>,
    inalcanzable: &mut bool,
    cambio: &mut bool,
) {
    if !contiene_declaracion_directa(&bloque) {
        *cambio = true;
        for st in bloque {
            if st_es_solo_expresion_pura(&st) {
                continue;
            }
            if es_terminador(&st) {
                *inalcanzable = true;
                salida.push(st);
                break;
            }
            salida.push(st);
        }
    } else {
        salida.push(Sentencia::Si {
            condicion: Expr::Booleano(true, linea),
            bloque_si: bloque,
            ramas_sino_si: Vec::new(),
            bloque_sino: None,
            linea,
        });
    }
}

fn st_es_solo_expresion_pura(s: &Sentencia) -> bool {
    matches!(s, Sentencia::Expresion { expr, .. } if es_expr_pura(expr))
}

fn optimizar_y_emitir_sentencia(
    s: Sentencia,
    salida: &mut Vec<Sentencia>,
    inalcanzable: &mut bool,
    cambio: &mut bool,
) {
    match s {
        Sentencia::Pide { .. } | Sentencia::Importar { .. } | Sentencia::Estructura { .. } => {
            salida.push(s)
        }
        Sentencia::Funcion {
            nombre,
            parametros,
            tipo_retorno,
            cuerpo,
            linea,
        } => {
            salida.push(Sentencia::Funcion {
                nombre,
                parametros,
                tipo_retorno,
                cuerpo: optimizar_bloque(cuerpo, false, cambio),
                linea,
            });
        }
        Sentencia::Declaracion {
            nombre,
            tipo,
            valor,
            inmutable,
            linea,
        } => {
            salida.push(Sentencia::Declaracion {
                nombre,
                tipo,
                valor: optimizar_expr(valor, cambio),
                inmutable,
                linea,
            });
        }
        Sentencia::Asignacion {
            nombre,
            valor,
            linea,
        } => {
            salida.push(Sentencia::Asignacion {
                nombre,
                valor: optimizar_expr(valor, cambio),
                linea,
            });
        }
        Sentencia::AsignacionAcceso {
            nombre,
            accesos,
            valor,
            linea,
        } => {
            let accesos_opt = accesos
                .into_iter()
                .map(|a| match a {
                    Acceso::Indice(idx, l) => Acceso::Indice(optimizar_expr(idx, cambio), l),
                    c @ Acceso::Campo(_, _) => c,
                })
                .collect();
            salida.push(Sentencia::AsignacionAcceso {
                nombre,
                accesos: accesos_opt,
                valor: optimizar_expr(valor, cambio),
                linea,
            });
        }
        Sentencia::Muestra { valor, linea } => {
            salida.push(Sentencia::Muestra {
                valor: optimizar_expr(valor, cambio),
                linea,
            });
        }
        Sentencia::Si {
            mut condicion,
            mut bloque_si,
            ramas_sino_si,
            mut bloque_sino,
            linea,
        } => {
            condicion = optimizar_expr(condicion, cambio);
            bloque_si = optimizar_bloque(bloque_si, false, cambio);
            let mut ramas_opt: Vec<(Expr, Vec<Sentencia>)> = ramas_sino_si
                .into_iter()
                .map(|(c, b)| {
                    (
                        optimizar_expr(c, cambio),
                        optimizar_bloque(b, false, cambio),
                    )
                })
                .collect();
            bloque_sino = bloque_sino.map(|b| optimizar_bloque(b, false, cambio));

            // Descartar ramas 'si falso' iniciales promoviendo las siguientes
            let mut cola_ramas = std::collections::VecDeque::from(ramas_opt);
            while matches!(condicion, Expr::Booleano(false, _)) {
                *cambio = true;
                if let Some((c_sig, b_sig)) = cola_ramas.pop_front() {
                    condicion = c_sig;
                    bloque_si = b_sig;
                } else if let Some(sino) = bloque_sino.take() {
                    emitir_bloque_vivo_si(sino, linea, salida, inalcanzable, cambio);
                    return;
                } else {
                    return;
                }
            }
            ramas_opt = Vec::from(cola_ramas);

            // Si la condición principal es 'verdadero', descartar 'sino si' y 'sino'
            if matches!(condicion, Expr::Booleano(true, _)) {
                if !ramas_opt.is_empty() || bloque_sino.is_some() {
                    *cambio = true;
                }
                emitir_bloque_vivo_si(bloque_si, linea, salida, inalcanzable, cambio);
                return;
            }

            // Podar ramas 'sino si' falsas o código muerto detrás de 'sino si verdadero'
            let mut ramas_limpias = Vec::with_capacity(ramas_opt.len());
            for (c, b) in ramas_opt {
                if matches!(c, Expr::Booleano(false, _)) {
                    *cambio = true;
                    continue;
                }
                if matches!(c, Expr::Booleano(true, _)) {
                    *cambio = true;
                    bloque_sino = Some(b);
                    break;
                }
                ramas_limpias.push((c, b));
            }

            salida.push(Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si: ramas_limpias,
                bloque_sino,
                linea,
            });
        }
        Sentencia::Coincidir {
            valor,
            ramas,
            defecto,
            linea,
        } => {
            let valor_opt = optimizar_expr(valor, cambio);
            let ramas_opt = ramas
                .into_iter()
                .map(|(patrones, cuerpo)| {
                    let pats = patrones
                        .into_iter()
                        .map(|p| optimizar_expr(p, cambio))
                        .collect();
                    (pats, optimizar_bloque(cuerpo, false, cambio))
                })
                .collect();
            let defecto_opt = defecto.map(|b| optimizar_bloque(b, false, cambio));
            salida.push(Sentencia::Coincidir {
                valor: valor_opt,
                ramas: ramas_opt,
                defecto: defecto_opt,
                linea,
            });
        }
        Sentencia::Mientras {
            condicion,
            cuerpo,
            linea,
        } => {
            let cond_opt = optimizar_expr(condicion, cambio);
            if matches!(cond_opt, Expr::Booleano(false, _)) {
                *cambio = true;
                return;
            }
            salida.push(Sentencia::Mientras {
                condicion: cond_opt,
                cuerpo: optimizar_bloque(cuerpo, false, cambio),
                linea,
            });
        }
        Sentencia::ParaRango {
            variable,
            inicio,
            fin,
            cuerpo,
            linea,
        } => {
            salida.push(Sentencia::ParaRango {
                variable,
                inicio: optimizar_expr(inicio, cambio),
                fin: optimizar_expr(fin, cambio),
                cuerpo: optimizar_bloque(cuerpo, false, cambio),
                linea,
            });
        }
        Sentencia::ParaLista {
            variable,
            iterable,
            cuerpo,
            linea,
        } => {
            salida.push(Sentencia::ParaLista {
                variable,
                iterable: optimizar_expr(iterable, cambio),
                cuerpo: optimizar_bloque(cuerpo, false, cambio),
                linea,
            });
        }
        Sentencia::Retorna { valor, linea } => {
            *inalcanzable = true;
            salida.push(Sentencia::Retorna {
                valor: valor.map(|v| optimizar_expr(v, cambio)),
                linea,
            });
        }
        Sentencia::Intentar {
            cuerpo,
            variable_error,
            capturar,
            linea,
        } => {
            salida.push(Sentencia::Intentar {
                cuerpo: optimizar_bloque(cuerpo, false, cambio),
                variable_error,
                capturar: optimizar_bloque(capturar, false, cambio),
                linea,
            });
        }
        Sentencia::Lanzar { mensaje, linea } => {
            *inalcanzable = true;
            salida.push(Sentencia::Lanzar {
                mensaje: optimizar_expr(mensaje, cambio),
                linea,
            });
        }
        Sentencia::Romper { .. } | Sentencia::Continuar { .. } => {
            *inalcanzable = true;
            salida.push(s);
        }
        Sentencia::Expresion { expr, linea } => {
            salida.push(Sentencia::Expresion {
                expr: optimizar_expr(expr, cambio),
                linea,
            });
        }
    }
}

fn plegar_unaria(op: OpUnario, inner: &Expr, linea: usize) -> Option<Expr> {
    match (op, inner) {
        (OpUnario::Negar, Expr::Entero(v, _)) => v.checked_neg().map(|n| Expr::Entero(n, linea)),
        (OpUnario::Negar, Expr::Decimal(v, _)) if v.is_finite() => Some(Expr::Decimal(-v, linea)),
        (OpUnario::No, Expr::Booleano(b, _)) => Some(Expr::Booleano(!b, linea)),
        (OpUnario::BitNo, Expr::Entero(v, _)) => Some(Expr::Entero(!v, linea)),
        _ => None,
    }
}

fn plegar_binaria(op: OpBinario, izq: &Expr, der: &Expr, linea: usize) -> Option<Expr> {
    match (op, izq, der) {
        // Cortocircuito booleano entre literales o cuando el lado derecho es puro
        (OpBinario::Y, Expr::Booleano(false, _), rhs) if es_expr_pura(rhs) => {
            Some(Expr::Booleano(false, linea))
        }
        (OpBinario::O, Expr::Booleano(true, _), rhs) if es_expr_pura(rhs) => {
            Some(Expr::Booleano(true, linea))
        }
        (OpBinario::Y, Expr::Booleano(a, _), Expr::Booleano(b, _)) => {
            Some(Expr::Booleano(*a && *b, linea))
        }
        (OpBinario::O, Expr::Booleano(a, _), Expr::Booleano(b, _)) => {
            Some(Expr::Booleano(*a || *b, linea))
        }

        // Enteros con verificación de división/módulo por 0 y desbordamientos
        (op_ent, Expr::Entero(a, _), Expr::Entero(b, _)) => match op_ent {
            OpBinario::Suma => a.checked_add(*b).map(|r| Expr::Entero(r, linea)),
            OpBinario::Resta => a.checked_sub(*b).map(|r| Expr::Entero(r, linea)),
            OpBinario::Mult => a.checked_mul(*b).map(|r| Expr::Entero(r, linea)),
            OpBinario::Div if *b != 0 => a.checked_div(*b).map(|r| Expr::Entero(r, linea)),
            OpBinario::Mod if *b != 0 => a.checked_rem(*b).map(|r| Expr::Entero(r, linea)),
            OpBinario::BitY => Some(Expr::Entero(a & b, linea)),
            OpBinario::BitO => Some(Expr::Entero(a | b, linea)),
            OpBinario::BitXor => Some(Expr::Entero(a ^ b, linea)),
            OpBinario::DespIzq => {
                Some(Expr::Entero(a.wrapping_shl((*b as u64 & 63) as u32), linea))
            }
            OpBinario::DespDer => {
                Some(Expr::Entero(a.wrapping_shr((*b as u64 & 63) as u32), linea))
            }
            OpBinario::Igual => Some(Expr::Booleano(a == b, linea)),
            OpBinario::Diferente => Some(Expr::Booleano(a != b, linea)),
            OpBinario::Menor => Some(Expr::Booleano(a < b, linea)),
            OpBinario::MenorIgual => Some(Expr::Booleano(a <= b, linea)),
            OpBinario::Mayor => Some(Expr::Booleano(a > b, linea)),
            OpBinario::MayorIgual => Some(Expr::Booleano(a >= b, linea)),
            _ => None,
        },

        // Decimales finitos con divisor != 0.0
        (op_dec, Expr::Decimal(a, _), Expr::Decimal(b, _)) if a.is_finite() && b.is_finite() => {
            match op_dec {
                OpBinario::Suma => {
                    let r = a + b;
                    r.is_finite().then_some(Expr::Decimal(r, linea))
                }
                OpBinario::Resta => {
                    let r = a - b;
                    r.is_finite().then_some(Expr::Decimal(r, linea))
                }
                OpBinario::Mult => {
                    let r = a * b;
                    r.is_finite().then_some(Expr::Decimal(r, linea))
                }
                OpBinario::Div if *b != 0.0 => {
                    let r = a / b;
                    r.is_finite().then_some(Expr::Decimal(r, linea))
                }
                OpBinario::Igual => Some(Expr::Booleano(a == b, linea)),
                OpBinario::Diferente => Some(Expr::Booleano(a != b, linea)),
                OpBinario::Menor => Some(Expr::Booleano(a < b, linea)),
                OpBinario::MenorIgual => Some(Expr::Booleano(a <= b, linea)),
                OpBinario::Mayor => Some(Expr::Booleano(a > b, linea)),
                OpBinario::MayorIgual => Some(Expr::Booleano(a >= b, linea)),
                _ => None,
            }
        }

        // Texto + Texto y comparaciones de igualdad de cadenas literales
        (OpBinario::Suma, Expr::Texto(a, _), Expr::Texto(b, _)) => {
            let mut s = String::with_capacity(a.len() + b.len());
            s.push_str(a);
            s.push_str(b);
            Some(Expr::Texto(s, linea))
        }
        (OpBinario::Igual, Expr::Texto(a, _), Expr::Texto(b, _)) => {
            Some(Expr::Booleano(a == b, linea))
        }
        (OpBinario::Diferente, Expr::Texto(a, _), Expr::Texto(b, _)) => {
            Some(Expr::Booleano(a != b, linea))
        }

        // Igualdad entre booleanos literales
        (OpBinario::Igual, Expr::Booleano(a, _), Expr::Booleano(b, _)) => {
            Some(Expr::Booleano(a == b, linea))
        }
        (OpBinario::Diferente, Expr::Booleano(a, _), Expr::Booleano(b, _)) => {
            Some(Expr::Booleano(a != b, linea))
        }

        _ => None,
    }
}

fn optimizar_expr(expr: Expr, cambio: &mut bool) -> Expr {
    match expr {
        Expr::Entero(_, _)
        | Expr::Decimal(_, _)
        | Expr::Booleano(_, _)
        | Expr::Texto(_, _)
        | Expr::Variable(_, _) => expr,
        Expr::TextoInterpolado(segs, linea) => {
            let mut compactos: Vec<SegmentoTexto> = Vec::with_capacity(segs.len());
            for seg in segs {
                let s_opt = match seg {
                    SegmentoTexto::Literal(txt) => SegmentoTexto::Literal(txt),
                    SegmentoTexto::Expresion(e) => {
                        let e_opt = optimizar_expr(e, cambio);
                        match e_opt {
                            Expr::Texto(txt, _) => {
                                *cambio = true;
                                SegmentoTexto::Literal(txt)
                            }
                            Expr::Entero(n, _) => {
                                *cambio = true;
                                SegmentoTexto::Literal(n.to_string())
                            }
                            Expr::Booleano(b, _) => {
                                *cambio = true;
                                SegmentoTexto::Literal(
                                    if b { "verdadero" } else { "falso" }.to_string(),
                                )
                            }
                            otro => SegmentoTexto::Expresion(otro),
                        }
                    }
                };
                match (compactos.last_mut(), s_opt) {
                    (Some(SegmentoTexto::Literal(prev)), SegmentoTexto::Literal(nuevo)) => {
                        prev.push_str(&nuevo);
                        *cambio = true;
                    }
                    (_, seg_final) => compactos.push(seg_final),
                }
            }
            if compactos.is_empty() {
                *cambio = true;
                return Expr::Texto(String::new(), linea);
            }
            if compactos.len() == 1 {
                if let SegmentoTexto::Literal(txt) = &compactos[0] {
                    *cambio = true;
                    return Expr::Texto(txt.clone(), linea);
                }
            }
            Expr::TextoInterpolado(compactos, linea)
        }
        Expr::Lista(elems, linea) => Expr::Lista(
            elems
                .into_iter()
                .map(|e| optimizar_expr(e, cambio))
                .collect(),
            linea,
        ),
        Expr::Mapa(pares, linea) => Expr::Mapa(
            pares
                .into_iter()
                .map(|(k, v)| (optimizar_expr(k, cambio), optimizar_expr(v, cambio)))
                .collect(),
            linea,
        ),
        Expr::CrearEstructura {
            nombre,
            campos,
            linea,
        } => Expr::CrearEstructura {
            nombre,
            campos: campos
                .into_iter()
                .map(|(n, v)| (n, optimizar_expr(v, cambio)))
                .collect(),
            linea,
        },
        Expr::Indice {
            objetivo,
            indice,
            linea,
        } => Expr::Indice {
            objetivo: Box::new(optimizar_expr(*objetivo, cambio)),
            indice: Box::new(optimizar_expr(*indice, cambio)),
            linea,
        },
        Expr::Campo {
            objetivo,
            campo,
            linea,
        } => Expr::Campo {
            objetivo: Box::new(optimizar_expr(*objetivo, cambio)),
            campo,
            linea,
        },
        Expr::Unaria { op, expr, linea } => {
            let inner = optimizar_expr(*expr, cambio);
            if let Some(plegada) = plegar_unaria(op, &inner, linea) {
                *cambio = true;
                return plegada;
            }
            Expr::Unaria {
                op,
                expr: Box::new(inner),
                linea,
            }
        }
        Expr::Binaria {
            izq,
            op,
            der,
            linea,
        } => {
            let izq_opt = optimizar_expr(*izq, cambio);
            let der_opt = optimizar_expr(*der, cambio);
            if let Some(plegada) = plegar_binaria(op, &izq_opt, &der_opt, linea) {
                *cambio = true;
                return plegada;
            }
            Expr::Binaria {
                izq: Box::new(izq_opt),
                op,
                der: Box::new(der_opt),
                linea,
            }
        }
        Expr::Llamada {
            nombre,
            argumentos,
            linea,
        } => Expr::Llamada {
            nombre,
            argumentos: argumentos
                .into_iter()
                .map(|a| optimizar_expr(a, cambio))
                .collect(),
            linea,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cargador;

    #[test]
    fn test_v500_opt_plegado_constantes_texto_y_logica() {
        let codigo = r#"
sea a = 2 + 3 * 4
sea b = -42
sea c = (1.5 + 2.5) / 2.0
sea d = -3.5
sea s = "hola " + "lux " + "v5"
sea l1 = no verdadero
sea l2 = (10 > 2) y (3 <= 3)
sea l3 = falso y (a + 1 == 5)
sea l4 = falso y longitud("no_puro") > 0
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).unwrap();
        let opt = optimizar(&prog);

        let valor_de = |var: &str| -> Expr {
            opt.sentencias
                .iter()
                .find_map(|s| match s {
                    Sentencia::Declaracion { nombre, valor, .. } if nombre == var => {
                        Some(valor.clone())
                    }
                    _ => None,
                })
                .unwrap()
        };

        assert!(matches!(valor_de("a"), Expr::Entero(14, _)));
        assert!(matches!(valor_de("b"), Expr::Entero(-42, _)));
        assert!(matches!(valor_de("c"), Expr::Decimal(v, _) if (v - 2.0).abs() < 1e-12));
        assert!(matches!(valor_de("d"), Expr::Decimal(v, _) if (v + 3.5).abs() < 1e-12));
        assert!(matches!(valor_de("s"), Expr::Texto(ref t, _) if t == "hola lux v5"));
        assert!(matches!(valor_de("l1"), Expr::Booleano(false, _)));
        assert!(matches!(valor_de("l2"), Expr::Booleano(true, _)));
        assert!(matches!(valor_de("l3"), Expr::Booleano(false, _)));
        // Lado derecho impuro (llamada) no se pliega por cortocircuito en AST
        assert!(matches!(
            valor_de("l4"),
            Expr::Binaria {
                op: OpBinario::Y,
                ..
            }
        ));
    }

    #[test]
    fn test_v500_opt_preserva_division_por_cero_y_overflow() {
        let codigo = r#"
sea div0 = 10 / 0
sea mod0 = 10 % 0
sea div0d = 5.0 / 0.0
sea ovf = 9223372036854775807 + 1
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).unwrap();
        let opt = optimizar(&prog);

        for s in &opt.sentencias {
            match s {
                Sentencia::Declaracion { valor, .. } => {
                    assert!(
                        matches!(valor, Expr::Binaria { .. }),
                        "división por cero/overflow debe conservarse para runtime: {:?}",
                        valor
                    );
                }
                _ => panic!("se esperaba declaración"),
            }
        }
    }

    #[test]
    fn test_v500_opt_poda_ramas_muertas_y_codigo_tras_retorna() {
        let codigo = r#"
pide consola

funcion demo() -> entero {
    si 2 + 2 == 5 {
        muestra "nunca"
    }
    retorna 99
    muestra "inalcanzable"
    sea x = 123
}

si falso {
    muestra "rama_muerta"
} sino {
    muestra "rama_viva"
}

mientras falso {
    muestra "bucle_muerto"
}
"#;
        let prog = cargador::cargar_desde_codigo(codigo, None).unwrap();
        let opt = optimizar(&prog);

        // Raíz: solo quedan Pide, Funcion demo, Muestra("rama_viva") (bucle y rama muerta eliminados)
        assert_eq!(opt.sentencias.len(), 3);
        assert!(matches!(opt.sentencias[0], Sentencia::Pide { .. }));
        assert!(matches!(
            opt.sentencias[2],
            Sentencia::Muestra {
                valor: Expr::Texto(ref t, _),
                ..
            } if t == "rama_viva"
        ));

        match &opt.sentencias[1] {
            Sentencia::Funcion { cuerpo, .. } => {
                assert_eq!(cuerpo.len(), 1);
                assert!(matches!(
                    cuerpo[0],
                    Sentencia::Retorna {
                        valor: Some(Expr::Entero(99, _)),
                        ..
                    }
                ));
            }
            otro => panic!("se esperaba función demo, obtenido {:?}", otro),
        }
    }
}
