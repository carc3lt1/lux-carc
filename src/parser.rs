use crate::ast::{Expr, OpBinario, OpUnario, Parametro, Programa, Sentencia, Tipo};
use pest::iterators::Pair;
use pest::Parser;
use pest_derive::Parser;

#[derive(Parser)]
#[grammar = "lux.pest"]
struct LuxParser;

pub fn parsear(codigo: &str) -> Result<Programa, String> {
    let mut pairs = LuxParser::parse(Rule::programa, codigo)
        .map_err(|e| format!("Error de sintaxis:\n{}", e))?;

    let programa_pair = pairs.next().ok_or("Programa vacío")?;
    let mut sentencias = Vec::new();

    for pair in programa_pair.into_inner() {
        if pair.as_rule() == Rule::sentencia {
            sentencias.push(parsear_sentencia(pair)?);
        }
    }

    Ok(Programa { sentencias })
}

fn linea_de(pair: &Pair<Rule>) -> usize {
    pair.as_span().start_pos().line_col().0
}

fn parsear_tipo(pair: Pair<Rule>) -> Tipo {
    let mut inner = pair.into_inner();
    let primero = inner.next().unwrap();
    match primero.as_rule() {
        Rule::kw_lista => {
            let interno = parsear_tipo(inner.next().unwrap());
            Tipo::Lista(Box::new(interno))
        }
        Rule::tipo_primitivo => match primero.as_str() {
            "entero" => Tipo::Entero,
            "decimal" => Tipo::Decimal,
            "booleano" => Tipo::Booleano,
            "texto" => Tipo::Texto,
            "vacio" => Tipo::Vacio,
            _ => Tipo::Entero,
        },
        _ => Tipo::Entero,
    }
}

fn parsear_bloque(pair: Pair<Rule>) -> Result<Vec<Sentencia>, String> {
    let mut sentencias = Vec::new();
    for p in pair.into_inner() {
        if p.as_rule() == Rule::sentencia {
            sentencias.push(parsear_sentencia(p)?);
        }
    }
    Ok(sentencias)
}

fn parsear_sentencia(pair: Pair<Rule>) -> Result<Sentencia, String> {
    let comando = pair.into_inner().next().unwrap();
    let linea = linea_de(&comando);

    match comando.as_rule() {
        Rule::pedir_capacidad => {
            let mut capacidad = String::new();
            let mut recurso = None;
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => capacidad = p.as_str().to_string(),
                    Rule::texto => recurso = Some(desescapar(p.as_str())),
                    _ => {}
                }
            }
            Ok(Sentencia::Pide {
                capacidad,
                recurso,
                linea,
            })
        }
        Rule::declaracion_sea => {
            let mut nombre = String::new();
            let mut tipo = None;
            let mut valor = None;

            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::tipo => tipo = Some(parsear_tipo(p)),
                    Rule::expresion => valor = Some(parsear_expr(p)?),
                    _ => {}
                }
            }

            Ok(Sentencia::Declaracion {
                nombre,
                tipo,
                valor: valor.unwrap(),
                linea,
            })
        }
                Rule::asignacion_indice => {
            let mut nombre = String::new();
            let mut exprs = Vec::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::expresion => exprs.push(parsear_expr(p)?),
                    _ => {}
                }
            }
            let valor = exprs.pop().unwrap();
            Ok(Sentencia::AsignacionIndice {
                nombre,
                indices: exprs,
                valor,
                linea,
            })
        }
        Rule::asignacion => {
            let mut nombre = String::new();
            let mut valor = None;

            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::expresion => valor = Some(parsear_expr(p)?),
                    _ => {}
                }
            }

            Ok(Sentencia::Asignacion {
                nombre,
                valor: valor.unwrap(),
                linea,
            })
        }
        Rule::llamada_muestra => {
            let mut valor = None;
            for p in comando.into_inner() {
                if p.as_rule() == Rule::expresion {
                    valor = Some(parsear_expr(p)?);
                }
            }
            Ok(Sentencia::Muestra {
                valor: valor.unwrap(),
                linea,
            })
        }
        Rule::condicional => {
            let mut condicion = None;
            let mut bloque_si = Vec::new();
            let mut ramas_sino_si = Vec::new();
            let mut bloque_sino = None;

            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::expresion => condicion = Some(parsear_expr(p)?),
                    Rule::bloque => bloque_si = parsear_bloque(p)?,
                    Rule::rama_sino_si => {
                        let mut c = None;
                        let mut b = Vec::new();
                        for rp in p.into_inner() {
                            match rp.as_rule() {
                                Rule::expresion => c = Some(parsear_expr(rp)?),
                                Rule::bloque => b = parsear_bloque(rp)?,
                                _ => {}
                            }
                        }
                        ramas_sino_si.push((c.unwrap(), b));
                    }
                    Rule::rama_sino => {
                        for rp in p.into_inner() {
                            if rp.as_rule() == Rule::bloque {
                                bloque_sino = Some(parsear_bloque(rp)?);
                            }
                        }
                    }
                    _ => {}
                }
            }

            Ok(Sentencia::Si {
                condicion: condicion.unwrap(),
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                linea,
            })
        }
        Rule::bucle_mientras => {
            let mut condicion = None;
            let mut cuerpo = Vec::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::expresion => condicion = Some(parsear_expr(p)?),
                    Rule::bloque => cuerpo = parsear_bloque(p)?,
                    _ => {}
                }
            }
            Ok(Sentencia::Mientras {
                condicion: condicion.unwrap(),
                cuerpo,
                linea,
            })
        }
                Rule::bucle_para => {
            let mut variable = String::new();
            let mut exprs = Vec::new();
            let mut cuerpo = Vec::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => variable = p.as_str().to_string(),
                    Rule::expresion => exprs.push(parsear_expr(p)?),
                    Rule::bloque => cuerpo = parsear_bloque(p)?,
                    _ => {}
                }
            }
            if exprs.len() == 2 {
                let fin = exprs.pop().unwrap();
                let inicio = exprs.pop().unwrap();
                Ok(Sentencia::ParaRango {
                    variable,
                    inicio,
                    fin,
                    cuerpo,
                    linea,
                })
            } else {
                Ok(Sentencia::ParaLista {
                    variable,
                    iterable: exprs.pop().unwrap(),
                    cuerpo,
                    linea,
                })
            }
        }
        Rule::declaracion_funcion => {
            let mut nombre = String::new();
            let mut parametros = Vec::new();
            let mut tipo_retorno = None;
            let mut cuerpo = Vec::new();

            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::lista_parametros => {
                        for param_pair in p.into_inner() {
                            let mut p_nombre = String::new();
                            let mut p_tipo = Tipo::Entero;
                            for pp in param_pair.into_inner() {
                                match pp.as_rule() {
                                    Rule::identificador => p_nombre = pp.as_str().to_string(),
                                    Rule::tipo => p_tipo = parsear_tipo(pp),
                                    _ => {}
                                }
                            }
                            parametros.push(Parametro {
                                nombre: p_nombre,
                                tipo: p_tipo,
                            });
                        }
                    }
                    Rule::tipo => tipo_retorno = Some(parsear_tipo(p)),
                    Rule::bloque => cuerpo = parsear_bloque(p)?,
                    _ => {}
                }
            }

            Ok(Sentencia::Funcion {
                nombre,
                parametros,
                tipo_retorno,
                cuerpo,
                linea,
            })
        }
        Rule::sentencia_retorna => {
            let mut valor = None;
            for p in comando.into_inner() {
                if p.as_rule() == Rule::expresion {
                    valor = Some(parsear_expr(p)?);
                }
            }
            Ok(Sentencia::Retorna { valor, linea })
        }
        Rule::sentencia_romper => Ok(Sentencia::Romper { linea }),
        Rule::sentencia_continuar => Ok(Sentencia::Continuar { linea }),
        Rule::sentencia_expr => {
            let llamada = comando.into_inner().next().unwrap();
            let expr = parsear_expr(llamada)?;
            Ok(Sentencia::Expresion { expr, linea })
        }
        otra => Err(format!("Línea {}: sentencia inesperada {:?}", linea, otra)),
    }
}

fn parsear_expr(pair: Pair<Rule>) -> Result<Expr, String> {
    let linea = linea_de(&pair);
    match pair.as_rule() {
        Rule::expresion | Rule::primario => parsear_expr(pair.into_inner().next().unwrap()),
        Rule::expr_o
        | Rule::expr_y
        | Rule::expr_igualdad
        | Rule::expr_comp
        | Rule::expr_suma
        | Rule::expr_mult => parsear_binaria(pair),
        Rule::expr_unaria => {
            let mut inner = pair.into_inner();
            let primero = inner.next().unwrap();
            if primero.as_rule() == Rule::op_unario {
                let linea_op = linea_de(&primero);
                let op = match primero.as_str() {
                    "-" => OpUnario::Negar,
                    "!" | "no" => OpUnario::No,
                    otro => return Err(format!("Línea {}: operador unario '{}'", linea_op, otro)),
                };
                let expr = parsear_expr(inner.next().unwrap())?;
                Ok(Expr::Unaria {
                    op,
                    expr: Box::new(expr),
                    linea: linea_op,
                })
            } else {
                parsear_expr(primero)
            }
        }
                Rule::postfijo => {
            let mut inner = pair.into_inner();
            let mut expr = parsear_expr(inner.next().unwrap())?;
            for idx_pair in inner {
                let linea_idx = linea_de(&idx_pair);
                let indice = parsear_expr(idx_pair)?;
                expr = Expr::Indice {
                    objetivo: Box::new(expr),
                    indice: Box::new(indice),
                    linea: linea_idx,
                };
            }
            Ok(expr)
        }
        Rule::lista_literal => {
            let mut elementos = Vec::new();
            for p in pair.into_inner() {
                if p.as_rule() == Rule::lista_argumentos {
                    for arg in p.into_inner() {
                        elementos.push(parsear_expr(arg)?);
                    }
                }
            }
            Ok(Expr::Lista(elementos, linea))
        }
        Rule::decimal => {
            let n = pair
                .as_str()
                .parse::<f64>()
                .map_err(|_| format!("Línea {}: decimal inválido", linea))?;
            Ok(Expr::Decimal(n, linea))
        }
        Rule::numero => {
            let n = pair
                .as_str()
                .parse::<i64>()
                .map_err(|_| format!("Línea {}: número fuera de rango", linea))?;
            Ok(Expr::Entero(n, linea))
        }
        Rule::booleano => Ok(Expr::Booleano(pair.as_str() == "verdadero", linea)),
        Rule::texto => Ok(Expr::Texto(desescapar(pair.as_str()), linea)),
        Rule::identificador => Ok(Expr::Variable(pair.as_str().to_string(), linea)),
        Rule::llamada_funcion => {
            let mut nombre = String::new();
            let mut argumentos = Vec::new();
            for p in pair.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::lista_argumentos => {
                        for arg in p.into_inner() {
                            argumentos.push(parsear_expr(arg)?);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Expr::Llamada {
                nombre,
                argumentos,
                linea,
            })
        }
        otra => Err(format!("Línea {}: expresión inesperada {:?}", linea, otra)),
    }
}

fn parsear_binaria(pair: Pair<Rule>) -> Result<Expr, String> {
    let mut inner = pair.into_inner();
    let mut izq = parsear_expr(inner.next().unwrap())?;

    while let Some(op_pair) = inner.next() {
        let linea = linea_de(&op_pair);
        let op = match op_pair.as_str() {
            "+" => OpBinario::Suma,
            "-" => OpBinario::Resta,
            "*" => OpBinario::Mult,
            "/" => OpBinario::Div,
            "%" => OpBinario::Mod,
            "==" => OpBinario::Igual,
            "!=" => OpBinario::Diferente,
            "<" => OpBinario::Menor,
            "<=" => OpBinario::MenorIgual,
            ">" => OpBinario::Mayor,
            ">=" => OpBinario::MayorIgual,
            "y" | "&&" => OpBinario::Y,
            "o" | "||" => OpBinario::O,
            otro => return Err(format!("Línea {}: operador desconocido '{}'", linea, otro)),
        };
        let der = parsear_expr(inner.next().unwrap())?;
        izq = Expr::Binaria {
            izq: Box::new(izq),
            op,
            der: Box::new(der),
            linea,
        };
    }

    Ok(izq)
}

fn desescapar(raw: &str) -> String {
    let contenido = &raw[1..raw.len() - 1];
    let mut res = String::with_capacity(contenido.len());
    let mut chars = contenido.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => res.push('\n'),
                Some('t') => res.push('\t'),
                Some('"') => res.push('"'),
                Some('\\') => res.push('\\'),
                Some(otro) => {
                    res.push('\\');
                    res.push(otro);
                }
                None => res.push('\\'),
            }
        } else {
            res.push(c);
        }
    }
    res
}