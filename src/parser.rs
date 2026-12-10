use crate::ast::{Acceso, Expr, OpBinario, OpUnario, Parametro, Programa, Sentencia, Tipo};
use pest::iterators::Pair;
use pest::Parser;
use pest_derive::Parser;
use std::cell::Cell;

const MAX_TAMANO_FUENTE: usize = 4 * 1024 * 1024;
const MAX_ANIDACION_SINTACTICA: usize = 64;
const MAX_PROFUNDIDAD_AST: usize = 256;

fn validar_limites_fuente(codigo: &str) -> Result<(), String> {
    if codigo.len() > MAX_TAMANO_FUENTE {
        return Err(format!(
            "El código fuente excede el tamaño máximo permitido ({} bytes)",
            MAX_TAMANO_FUENTE
        ));
    }

    let bytes = codigo.as_bytes();
    let mut i = 0;
    let mut linea = 1usize;
    let mut profundidad = 0usize;
    let mut en_texto = false;
    let mut escapado = false;
    let mut en_comentario_linea = false;
    let mut en_comentario_bloque = false;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            linea += 1;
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
        if en_texto {
            if escapado {
                escapado = false;
            } else if b == b'\\' {
                escapado = true;
            } else if b == b'"' {
                en_texto = false;
            }
            i += 1;
            continue;
        }

        match b {
            b'"' => en_texto = true,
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
            b'(' | b'[' | b'{' => {
                profundidad += 1;
                if profundidad > MAX_ANIDACION_SINTACTICA {
                    return Err(format!(
                        "Línea {}: profundidad máxima de anidación excedida (límite: {})",
                        linea, MAX_ANIDACION_SINTACTICA
                    ));
                }
            }
            b')' | b']' | b'}' => {
                profundidad = profundidad.saturating_sub(1);
            }
            _ => {}
        }
        i += 1;
    }

    Ok(())
}

thread_local! {
    static PROFUNDIDAD_AST: Cell<usize> = const { Cell::new(0) };
}

struct GuardiaProfundidad;

impl GuardiaProfundidad {
    fn entrar(linea: usize) -> Result<Self, String> {
        PROFUNDIDAD_AST.with(|p| {
            let actual = p.get();
            if actual >= MAX_PROFUNDIDAD_AST {
                Err(format!(
                    "Línea {}: profundidad máxima de anidación excedida (límite: {})",
                    linea, MAX_PROFUNDIDAD_AST
                ))
            } else {
                p.set(actual + 1);
                Ok(GuardiaProfundidad)
            }
        })
    }
}

impl Drop for GuardiaProfundidad {
    fn drop(&mut self) {
        PROFUNDIDAD_AST.with(|p| p.set(p.get().saturating_sub(1)));
    }
}

#[derive(Parser)]
#[grammar = "lux.pest"]
struct LuxParser;

fn nombre_regla_legible(regla: &Rule) -> String {
    match regla {
        Rule::EOI => "fin de archivo".to_string(),
        Rule::programa => "programa".to_string(),
        Rule::sentencia => "sentencia".to_string(),
        Rule::bloque => "bloque '{ ... }'".to_string(),
        Rule::expresion | Rule::primario => "expresión".to_string(),
        Rule::identificador => "identificador".to_string(),
        Rule::tipo | Rule::tipo_primitivo => "tipo".to_string(),
        Rule::texto => "cadena de texto".to_string(),
        Rule::numero | Rule::numero_hex => "número entero".to_string(),
        Rule::decimal => "número decimal".to_string(),
        Rule::booleano => "booleano ('verdadero' o 'falso')".to_string(),
        Rule::lista_argumentos => "argumentos".to_string(),
        Rule::lista_parametros => "parámetros".to_string(),
        Rule::asignacion | Rule::asignacion_acceso => "asignación".to_string(),
        Rule::llamada_funcion => "llamada a función".to_string(),
        otra => format!("{:?}", otra),
    }
}

fn formatear_error_pest(err: &pest::error::Error<Rule>, prefijo: &str) -> String {
    let (linea, columna) = match err.line_col {
        pest::error::LineColLocation::Pos((l, c)) => (l, c),
        pest::error::LineColLocation::Span((l1, c1), _) => (l1, c1),
    };
    let detalle = match &err.variant {
        pest::error::ErrorVariant::ParsingError {
            positives,
            negatives,
        } => {
            let mut partes = Vec::new();
            if !positives.is_empty() {
                let mut nombres: Vec<String> = Vec::new();
                for r in positives.iter().map(nombre_regla_legible) {
                    if !nombres.contains(&r) {
                        nombres.push(r);
                    }
                    if nombres.len() >= 5 {
                        break;
                    }
                }
                partes.push(format!("se esperaba {}", nombres.join(", ")));
            }
            if !negatives.is_empty() {
                let mut nombres: Vec<String> = Vec::new();
                for r in negatives.iter().map(nombre_regla_legible) {
                    if !nombres.contains(&r) {
                        nombres.push(r);
                    }
                    if nombres.len() >= 4 {
                        break;
                    }
                }
                partes.push(format!("no se esperaba {}", nombres.join(", ")));
            }
            if partes.is_empty() {
                "token inesperado".to_string()
            } else {
                partes.join("; ")
            }
        }
        pest::error::ErrorVariant::CustomError { message } => message.clone(),
    };
    format!("{} --> {}:{} | {}", prefijo, linea, columna, detalle)
}

pub fn parsear(codigo: &str) -> Result<Programa, String> {
    let segmentos = parsear_segmentos(codigo)?;
    Ok(Programa {
        sentencias: segmentos.into_iter().map(|(s, _)| s).collect(),
    })
}

/// Parsea un programa y conserva el fragmento fuente exacto de cada sentencia principal.
pub fn parsear_segmentos(codigo: &str) -> Result<Vec<(Sentencia, String)>, String> {
    validar_limites_fuente(codigo)?;
    PROFUNDIDAD_AST.with(|p| p.set(0));
    let mut pairs = LuxParser::parse(Rule::programa, codigo)
        .map_err(|e| formatear_error_pest(&e, "Error de sintaxis"))?;

    let programa_pair = pairs.next().ok_or("Programa vacío")?;
    let mut salida = Vec::new();

    for pair in programa_pair.into_inner() {
        if pair.as_rule() == Rule::sentencia {
            let fuente = pair.as_span().as_str().to_string();
            salida.push((parsear_sentencia(pair)?, fuente));
        }
    }

    Ok(salida)
}

/// Parsea una expresión completa aislada (útil para REPL e inspección de tipos).
pub fn parsear_expresion(codigo: &str) -> Result<Expr, String> {
    validar_limites_fuente(codigo)?;
    PROFUNDIDAD_AST.with(|p| p.set(0));
    let mut pairs = LuxParser::parse(Rule::expr_completa, codigo)
        .map_err(|e| formatear_error_pest(&e, "Error de sintaxis en expresión"))?;
    let expr_completa = pairs.next().ok_or("Expresión vacía")?;
    let expr_pair = expr_completa
        .into_inner()
        .next()
        .ok_or("Expresión vacía")?;
    parsear_expr(expr_pair)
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
        Rule::kw_mapa => {
            let interno = parsear_tipo(inner.next().unwrap());
            Tipo::Mapa(Box::new(interno))
        }
        Rule::tipo_primitivo => match primero.as_str() {
            "entero" => Tipo::Entero,
            "decimal" => Tipo::Decimal,
            "booleano" => Tipo::Booleano,
            "texto" => Tipo::Texto,
            "bytes" => Tipo::Bytes,
            "vacio" => Tipo::Vacio,
            _ => Tipo::Entero,
        },
        Rule::identificador => Tipo::Estructura(primero.as_str().to_string()),
        _ => Tipo::Entero,
    }
}

fn parsear_acceso(pair: Pair<Rule>) -> Result<Acceso, String> {
    let linea = linea_de(&pair);
    let interno = pair.into_inner().next().unwrap();
    match interno.as_rule() {
        Rule::expresion => Ok(Acceso::Indice(parsear_expr(interno)?, linea)),
        Rule::identificador => Ok(Acceso::Campo(interno.as_str().to_string(), linea)),
        otra => Err(format!("Línea {}: acceso inesperado {:?}", linea, otra)),
    }
}

fn parsear_bloque(pair: Pair<Rule>) -> Result<Vec<Sentencia>, String> {
    let _guardia = GuardiaProfundidad::entrar(linea_de(&pair))?;
    let mut sentencias = Vec::new();
    for p in pair.into_inner() {
        if p.as_rule() == Rule::sentencia {
            sentencias.push(parsear_sentencia(p)?);
        }
    }
    Ok(sentencias)
}

fn parsear_sentencia(pair: Pair<Rule>) -> Result<Sentencia, String> {
    let _guardia = GuardiaProfundidad::entrar(linea_de(&pair))?;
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
        Rule::sentencia_importar => {
            let mut ruta = String::new();
            for p in comando.into_inner() {
                if p.as_rule() == Rule::texto {
                    ruta = desescapar(p.as_str());
                }
            }
            Ok(Sentencia::Importar { ruta, linea })
        }
        Rule::declaracion_estructura => {
            let mut nombre = String::new();
            let mut campos = Vec::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::lista_campos_def => {
                        for campo_pair in p.into_inner() {
                            let mut c_nombre = String::new();
                            let mut c_tipo = Tipo::Entero;
                            for cp in campo_pair.into_inner() {
                                match cp.as_rule() {
                                    Rule::identificador => c_nombre = cp.as_str().to_string(),
                                    Rule::tipo => c_tipo = parsear_tipo(cp),
                                    _ => {}
                                }
                            }
                            campos.push(Parametro {
                                nombre: c_nombre,
                                tipo: c_tipo,
                            });
                        }
                    }
                    _ => {}
                }
            }
            Ok(Sentencia::Estructura {
                nombre,
                campos,
                linea,
            })
        }
        Rule::declaracion_sea => {
            let mut nombre = String::new();
            let mut tipo = None;
            let mut valor = None;
            let mut inmutable = false;

            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::kw_fijo => inmutable = true,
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
                inmutable,
                linea,
            })
        }
        Rule::asignacion_acceso => {
            let mut nombre = String::new();
            let mut accesos = Vec::new();
            let mut valor = None;
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::acceso => accesos.push(parsear_acceso(p)?),
                    Rule::expresion => valor = Some(parsear_expr(p)?),
                    _ => {}
                }
            }
            Ok(Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor: valor.unwrap(),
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
        Rule::coincidir => {
            let mut valor: Option<Expr> = None;
            let mut ramas: Vec<(Vec<Expr>, Vec<Sentencia>)> = Vec::new();
            let mut defecto: Option<Vec<Sentencia>> = None;
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::expresion => valor = Some(parsear_expr(p)?),
                    Rule::rama_coincidir => {
                        let rama_linea = linea_de(&p);
                        let mut r_inner = p.into_inner();
                        let pat_pair = r_inner.next().unwrap();
                        let cuerpo_pair = r_inner.next().unwrap();
                        let cuerpo = match cuerpo_pair.as_rule() {
                            Rule::bloque => parsear_bloque(cuerpo_pair)?,
                            Rule::sentencia => vec![parsear_sentencia(cuerpo_pair)?],
                            _ => unreachable!(),
                        };
                        match pat_pair.as_rule() {
                            Rule::comodin => {
                                if defecto.is_some() {
                                    return Err(format!(
                                        "Línea {}: solo se permite una rama por defecto '_' en 'coincidir'",
                                        rama_linea
                                    ));
                                }
                                defecto = Some(cuerpo);
                            }
                            Rule::lista_patrones => {
                                if defecto.is_some() {
                                    return Err(format!(
                                        "Línea {}: la rama por defecto '_' debe ir al final de 'coincidir'",
                                        rama_linea
                                    ));
                                }
                                let mut patrones = Vec::new();
                                for pat in pat_pair.into_inner() {
                                    patrones.push(parsear_expr(pat)?);
                                }
                                ramas.push((patrones, cuerpo));
                            }
                            _ => unreachable!(),
                        }
                    }
                    _ => {}
                }
            }
            Ok(Sentencia::Coincidir {
                valor: valor.ok_or_else(|| format!("Línea {}: falta expresión en 'coincidir'", linea))?,
                ramas,
                defecto,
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
        Rule::bloque_intentar => {
            let mut bloques = Vec::new();
            let mut variable_error = String::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::bloque => bloques.push(parsear_bloque(p)?),
                    Rule::identificador => variable_error = p.as_str().to_string(),
                    _ => {}
                }
            }
            let capturar = bloques.pop().unwrap();
            let cuerpo = bloques.pop().unwrap();
            Ok(Sentencia::Intentar {
                cuerpo,
                variable_error,
                capturar,
                linea,
            })
        }
        Rule::sentencia_lanzar => {
            let mut mensaje = None;
            for p in comando.into_inner() {
                if p.as_rule() == Rule::expresion {
                    mensaje = Some(parsear_expr(p)?);
                }
            }
            Ok(Sentencia::Lanzar {
                mensaje: mensaje.unwrap(),
                linea,
            })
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
    let _guardia = GuardiaProfundidad::entrar(linea_de(&pair))?;
    let linea = linea_de(&pair);
    match pair.as_rule() {
        Rule::expresion | Rule::primario => parsear_expr(pair.into_inner().next().unwrap()),
        Rule::expr_o
        | Rule::expr_y
        | Rule::expr_bit_o
        | Rule::expr_bit_xor
        | Rule::expr_bit_y
        | Rule::expr_igualdad
        | Rule::expr_comp
        | Rule::expr_shift
        | Rule::expr_suma
        | Rule::expr_mult => parsear_binaria(pair),
        Rule::expr_unaria => {
            let mut inner = pair.into_inner();
            let primero = inner.next().unwrap();
            if primero.as_rule() == Rule::op_unario {
                let linea_op = linea_de(&primero);
                let op = match primero.as_str() {
                    "-" => OpUnario::Negar,
                    "~" => OpUnario::BitNo,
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
            for acc_pair in inner {
                match parsear_acceso(acc_pair)? {
                    Acceso::Indice(indice, l) => {
                        expr = Expr::Indice {
                            objetivo: Box::new(expr),
                            indice: Box::new(indice),
                            linea: l,
                        };
                    }
                    Acceso::Campo(campo, l) => {
                        expr = Expr::Campo {
                            objetivo: Box::new(expr),
                            campo,
                            linea: l,
                        };
                    }
                }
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
        Rule::mapa_literal => {
            let mut pares = Vec::new();
            for p in pair.into_inner() {
                if p.as_rule() == Rule::lista_pares {
                    for par in p.into_inner() {
                        let mut pi = par.into_inner();
                        let clave = parsear_expr(pi.next().unwrap())?;
                        let val = parsear_expr(pi.next().unwrap())?;
                        pares.push((clave, val));
                    }
                }
            }
            Ok(Expr::Mapa(pares, linea))
        }
        Rule::estructura_literal => {
            let mut nombre = String::new();
            let mut campos = Vec::new();
            for p in pair.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::lista_campos_val => {
                        for campo_pair in p.into_inner() {
                            let mut ci = campo_pair.into_inner();
                            let c_nombre = ci.next().unwrap().as_str().to_string();
                            let c_val = parsear_expr(ci.next().unwrap())?;
                            campos.push((c_nombre, c_val));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Expr::CrearEstructura {
                nombre,
                campos,
                linea,
            })
        }
        Rule::numero_hex => {
            let sin_prefijo = &pair.as_str()[2..];
            let n = u64::from_str_radix(sin_prefijo, 16)
                .map_err(|_| format!("Línea {}: hexadecimal fuera de rango", linea))?;
            Ok(Expr::Entero(n as i64, linea))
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
        Rule::texto => parsear_texto_interpolado(pair.as_str(), linea),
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
    let _guardia = GuardiaProfundidad::entrar(linea_de(&pair))?;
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
            "&" => OpBinario::BitY,
            "|" => OpBinario::BitO,
            "^" => OpBinario::BitXor,
            "<<" => OpBinario::DespIzq,
            ">>" => OpBinario::DespDer,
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

fn parsear_texto_interpolado(raw: &str, linea: usize) -> Result<Expr, String> {
    let contenido = &raw[1..raw.len() - 1];
    let mut partes: Vec<Expr> = Vec::new();
    let mut buf = String::new();
    let mut hubo_interp = false;
    let bytes = contenido.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                let c = contenido[i..].chars().next().unwrap();
                match c {
                    'n' => buf.push('\n'),
                    'r' => buf.push('\r'),
                    't' => buf.push('\t'),
                    '"' => buf.push('"'),
                    '\\' => buf.push('\\'),
                    '$' => buf.push('$'),
                    otro => {
                        buf.push('\\');
                        buf.push(otro);
                    }
                }
                i += c.len_utf8();
            } else {
                buf.push('\\');
            }
            continue;
        }

        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if !buf.is_empty() {
                partes.push(Expr::Texto(std::mem::take(&mut buf), linea));
            }
            i += 2;
            let inicio = i;
            let mut profundidad: usize = 1;
            let mut en_cadena = false;
            let mut escapado = false;
            let mut fin: Option<usize> = None;

            while i < bytes.len() {
                let c = contenido[i..].chars().next().unwrap();
                if en_cadena {
                    if escapado {
                        escapado = false;
                    } else if c == '\\' {
                        escapado = true;
                    } else if c == '"' {
                        en_cadena = false;
                    }
                } else if c == '"' {
                    en_cadena = true;
                } else if c == '{' {
                    profundidad += 1;
                } else if c == '}' {
                    profundidad -= 1;
                    if profundidad == 0 {
                        fin = Some(i);
                        i += 1;
                        break;
                    }
                }
                i += c.len_utf8();
            }

            let fin_idx = fin.ok_or_else(|| {
                format!("Línea {}: interpolación '${{...}}' sin cerrar", linea)
            })?;
            let expr_src = contenido[inicio..fin_idx].trim();
            if expr_src.is_empty() {
                return Err(format!(
                    "Línea {}: expresión vacía dentro de '${{}}'",
                    linea
                ));
            }

            let mut pares = LuxParser::parse(Rule::expr_completa, expr_src).map_err(|e| {
                format!(
                    "Línea {}: error de sintaxis dentro de interpolación '${{{}}}': {}",
                    linea, expr_src, e
                )
            })?;
            let inner_expr = pares
                .next()
                .unwrap()
                .into_inner()
                .next()
                .unwrap();
            let expr = parsear_expr(inner_expr)?;
            partes.push(Expr::Llamada {
                nombre: "a_texto".to_string(),
                argumentos: vec![expr],
                linea,
            });
            hubo_interp = true;
            continue;
        }

        let c = contenido[i..].chars().next().unwrap();
        buf.push(c);
        i += c.len_utf8();
    }

    if !hubo_interp {
        return Ok(Expr::Texto(buf, linea));
    }
    if !buf.is_empty() {
        partes.push(Expr::Texto(buf, linea));
    }
    if partes.is_empty() {
        return Ok(Expr::Texto(String::new(), linea));
    }

    let mut it = partes.into_iter();
    let mut acc = it.next().unwrap();
    for sig in it {
        acc = Expr::Binaria {
            izq: Box::new(acc),
            op: OpBinario::Suma,
            der: Box::new(sig),
            linea,
        };
    }
    Ok(acc)
}

fn desescapar(raw: &str) -> String {
    let contenido = &raw[1..raw.len() - 1];
    let mut res = String::with_capacity(contenido.len());
    let mut chars = contenido.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => res.push('\n'),
                Some('r') => res.push('\r'),
                Some('t') => res.push('\t'),
                Some('"') => res.push('"'),
                Some('\\') => res.push('\\'),
                Some('$') => res.push('$'),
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
