use crate::ast::{
    Acceso, Expr, MetodoEstructura, OpBinario, OpUnario, Parametro, Programa, SegmentoTexto,
    Sentencia, Tipo,
};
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
    let mut linea_comentario_bloque = 0usize;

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
                linea_comentario_bloque = linea;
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

    if en_comentario_bloque {
        return Err(format!(
            "Línea {}: comentario de bloque '/*' sin cerrar",
            linea_comentario_bloque
        ));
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
        Rule::op_asignacion => {
            "operador de asignación ('=', '+=', '-=', '*=', '/=', '%=')".to_string()
        }
        Rule::op_rango => "operador de rango ('..' o '..=')".to_string(),
        Rule::llamada_funcion => "llamada a función".to_string(),
        Rule::op_tuberia => "operador tubería ('|>')".to_string(),
        Rule::paso_tuberia => "función destino de '|>'".to_string(),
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
            for sent in parsear_sentencias(pair)? {
                salida.push((sent, fuente.clone()));
            }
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
    let expr_pair = expr_completa.into_inner().next().ok_or("Expresión vacía")?;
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
        Rule::nombre_tipo => {
            let partes: Vec<&str> = primero.into_inner().map(|p| p.as_str()).collect();
            Tipo::Estructura(partes.join("."))
        }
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
            sentencias.extend(parsear_sentencias(p)?);
        }
    }
    Ok(sentencias)
}

fn parsear_sentencias(pair: Pair<Rule>) -> Result<Vec<Sentencia>, String> {
    let _guardia = GuardiaProfundidad::entrar(linea_de(&pair))?;
    let comando = pair.into_inner().next().unwrap();
    if comando.as_rule() == Rule::pedir_capacidad {
        let mut salida = Vec::new();
        for item in comando.into_inner() {
            if item.as_rule() == Rule::item_capacidad {
                let item_linea = linea_de(&item);
                let mut capacidad = String::new();
                let mut recurso = None;
                for p in item.into_inner() {
                    match p.as_rule() {
                        Rule::identificador => capacidad = p.as_str().to_string(),
                        Rule::texto => recurso = Some(desescapar(p.as_str())),
                        _ => {}
                    }
                }
                salida.push(Sentencia::Pide {
                    capacidad,
                    recurso,
                    linea: item_linea,
                });
            }
        }
        return Ok(salida);
    }
    Ok(vec![parsear_comando(comando)?])
}

fn parsear_comando(comando: Pair<Rule>) -> Result<Sentencia, String> {
    let linea = linea_de(&comando);

    match comando.as_rule() {
        Rule::pedir_capacidad => unreachable!("pedir_capacidad se expande en parsear_sentencias"),
        Rule::sentencia_importar => {
            let mut ruta = String::new();
            let mut alias = None;
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::texto => ruta = desescapar(p.as_str()),
                    Rule::identificador => alias = Some(p.as_str().to_string()),
                    _ => {}
                }
            }
            Ok(Sentencia::Importar { ruta, alias, linea })
        }
        Rule::declaracion_estructura => {
            let mut nombre = String::new();
            let mut campos = Vec::new();
            let mut metodos = Vec::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::miembro_estructura => {
                        if let Some(miembro) = p.into_inner().next() {
                            match miembro.as_rule() {
                                Rule::campo_def => {
                                    let mut c_nombre = String::new();
                                    let mut c_tipo = Tipo::Entero;
                                    for cp in miembro.into_inner() {
                                        match cp.as_rule() {
                                            Rule::identificador => {
                                                c_nombre = cp.as_str().to_string()
                                            }
                                            Rule::tipo => c_tipo = parsear_tipo(cp),
                                            _ => {}
                                        }
                                    }
                                    campos.push(Parametro {
                                        nombre: c_nombre,
                                        tipo: c_tipo,
                                    });
                                }
                                Rule::declaracion_funcion => {
                                    let m_linea = linea_de(&miembro);
                                    let mut m_nombre = String::new();
                                    let mut m_params = Vec::new();
                                    let mut m_retorno = None;
                                    let mut m_cuerpo = Vec::new();
                                    for fp in miembro.into_inner() {
                                        match fp.as_rule() {
                                            Rule::identificador => {
                                                m_nombre = fp.as_str().to_string()
                                            }
                                            Rule::lista_parametros => {
                                                for param_pair in fp.into_inner() {
                                                    let mut p_nombre = String::new();
                                                    let mut p_tipo = Tipo::Entero;
                                                    let mut tiene_tipo = false;
                                                    for pp in param_pair.into_inner() {
                                                        match pp.as_rule() {
                                                            Rule::identificador => {
                                                                p_nombre = pp.as_str().to_string()
                                                            }
                                                            Rule::tipo => {
                                                                p_tipo = parsear_tipo(pp);
                                                                tiene_tipo = true;
                                                            }
                                                            _ => {}
                                                        }
                                                    }
                                                    if p_nombre == "yo" && !tiene_tipo {
                                                        p_tipo = Tipo::Estructura(nombre.clone());
                                                    }
                                                    m_params.push(Parametro {
                                                        nombre: p_nombre,
                                                        tipo: p_tipo,
                                                    });
                                                }
                                            }
                                            Rule::tipo => m_retorno = Some(parsear_tipo(fp)),
                                            Rule::bloque => m_cuerpo = parsear_bloque(fp)?,
                                            _ => {}
                                        }
                                    }
                                    if m_params.first().map(|p| p.nombre.as_str()) != Some("yo") {
                                        m_params.insert(
                                            0,
                                            Parametro {
                                                nombre: "yo".to_string(),
                                                tipo: Tipo::Estructura(nombre.clone()),
                                            },
                                        );
                                    }
                                    metodos.push(MetodoEstructura {
                                        nombre: m_nombre,
                                        parametros: m_params,
                                        tipo_retorno: m_retorno,
                                        cuerpo: m_cuerpo,
                                        linea: m_linea,
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Sentencia::Estructura {
                nombre,
                campos,
                metodos,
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
            let mut op_compuesto: Option<OpBinario> = None;
            let mut valor = None;
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::acceso => accesos.push(parsear_acceso(p)?),
                    Rule::op_asignacion => {
                        op_compuesto = match p.as_str() {
                            "+=" => Some(OpBinario::Suma),
                            "-=" => Some(OpBinario::Resta),
                            "*=" => Some(OpBinario::Mult),
                            "/=" => Some(OpBinario::Div),
                            "%=" => Some(OpBinario::Mod),
                            _ => None,
                        };
                    }
                    Rule::expresion => valor = Some(parsear_expr(p)?),
                    _ => {}
                }
            }
            let rhs = valor.unwrap();
            let valor_final = if let Some(op) = op_compuesto {
                let mut objetivo = Expr::Variable(nombre.clone(), linea);
                for acc in &accesos {
                    match acc {
                        Acceso::Indice(idx, l) => {
                            objetivo = Expr::Indice {
                                objetivo: Box::new(objetivo),
                                indice: Box::new(idx.clone()),
                                linea: *l,
                            };
                        }
                        Acceso::Campo(campo, l) => {
                            objetivo = Expr::Campo {
                                objetivo: Box::new(objetivo),
                                campo: campo.clone(),
                                linea: *l,
                            };
                        }
                    }
                }
                Expr::Binaria {
                    izq: Box::new(objetivo),
                    op,
                    der: Box::new(rhs),
                    linea,
                }
            } else {
                rhs
            };
            Ok(Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor: valor_final,
                linea,
            })
        }
        Rule::asignacion => {
            let mut nombre = String::new();
            let mut op_compuesto: Option<OpBinario> = None;
            let mut valor = None;

            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => nombre = p.as_str().to_string(),
                    Rule::op_asignacion => {
                        op_compuesto = match p.as_str() {
                            "+=" => Some(OpBinario::Suma),
                            "-=" => Some(OpBinario::Resta),
                            "*=" => Some(OpBinario::Mult),
                            "/=" => Some(OpBinario::Div),
                            "%=" => Some(OpBinario::Mod),
                            _ => None,
                        };
                    }
                    Rule::expresion => valor = Some(parsear_expr(p)?),
                    _ => {}
                }
            }

            let rhs = valor.unwrap();
            let valor_final = if let Some(op) = op_compuesto {
                Expr::Binaria {
                    izq: Box::new(Expr::Variable(nombre.clone(), linea)),
                    op,
                    der: Box::new(rhs),
                    linea,
                }
            } else {
                rhs
            };

            Ok(Sentencia::Asignacion {
                nombre,
                valor: valor_final,
                linea,
            })
        }
        Rule::llamada_muestra => {
            let mut valores = Vec::new();
            for p in comando.into_inner() {
                if p.as_rule() == Rule::expresion {
                    valores.push(parsear_expr(p)?);
                }
            }
            let valor = if valores.len() == 1 {
                valores.into_iter().next().unwrap()
            } else {
                let mut iter = valores.into_iter();
                let primero = iter.next().unwrap();
                let l0 = primero.linea();
                let mut acum = Expr::Llamada {
                    nombre: "a_texto".to_string(),
                    argumentos: vec![primero],
                    linea: l0,
                };
                for expr in iter {
                    let lx = expr.linea();
                    let con_espacio = Expr::Binaria {
                        izq: Box::new(acum),
                        op: OpBinario::Suma,
                        der: Box::new(Expr::Texto(" ".to_string(), lx)),
                        linea: lx,
                    };
                    acum = Expr::Binaria {
                        izq: Box::new(con_espacio),
                        op: OpBinario::Suma,
                        der: Box::new(Expr::Llamada {
                            nombre: "a_texto".to_string(),
                            argumentos: vec![expr],
                            linea: lx,
                        }),
                        linea: lx,
                    };
                }
                acum
            };
            Ok(Sentencia::Muestra { valor, linea })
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
                            Rule::sentencia => parsear_sentencias(cuerpo_pair)?,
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
                valor: valor
                    .ok_or_else(|| format!("Línea {}: falta expresión en 'coincidir'", linea))?,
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
            let mut inclusivo = false;
            let mut cuerpo = Vec::new();
            for p in comando.into_inner() {
                match p.as_rule() {
                    Rule::identificador => variable = p.as_str().to_string(),
                    Rule::op_rango => inclusivo = p.as_str() == "..=",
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
                    inclusivo,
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
            if !matches!(expr, Expr::Llamada { .. } | Expr::LlamadaMetodo { .. }) {
                return Err(format!(
                    "Línea {}: se esperaba una llamada a función o método",
                    linea
                ));
            }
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
        Rule::expr_tuberia | Rule::expr_tuberia_stmt => {
            let mut inner = pair.into_inner();
            let mut expr = parsear_expr(inner.next().unwrap())?;
            while let Some(op_pair) = inner.next() {
                debug_assert_eq!(op_pair.as_rule(), Rule::op_tuberia);
                let paso = inner.next().unwrap();
                let paso_linea = linea_de(&paso);
                let detalle = paso.into_inner().next().unwrap();
                match detalle.as_rule() {
                    Rule::identificador => {
                        expr = Expr::Llamada {
                            nombre: detalle.as_str().to_string(),
                            argumentos: vec![expr],
                            linea: paso_linea,
                        };
                    }
                    Rule::llamada_funcion => {
                        let mut fn_inner = detalle.into_inner();
                        let nombre = fn_inner.next().unwrap().as_str().to_string();
                        let mut argumentos = vec![expr];
                        if let Some(args_pair) = fn_inner.next() {
                            for arg in args_pair.into_inner() {
                                if arg.as_rule() == Rule::expresion {
                                    argumentos.push(parsear_expr(arg)?);
                                }
                            }
                        }
                        expr = Expr::Llamada {
                            nombre,
                            argumentos,
                            linea: paso_linea,
                        };
                    }
                    otra => {
                        return Err(format!(
                            "Línea {}: paso de tubería '|>' inesperado {:?}",
                            paso_linea, otra
                        ));
                    }
                }
            }
            Ok(expr)
        }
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
        Rule::postfijo | Rule::llamada_metodo_stmt => {
            let mut inner = pair.into_inner();
            let mut expr = parsear_expr(inner.next().unwrap())?;
            for op_pair in inner {
                let op_linea = linea_de(&op_pair);
                let detalle = op_pair.into_inner().next().unwrap();
                match detalle.as_rule() {
                    Rule::expresion => {
                        expr = Expr::Indice {
                            objetivo: Box::new(expr),
                            indice: Box::new(parsear_expr(detalle)?),
                            linea: op_linea,
                        };
                    }
                    Rule::llamada_metodo => {
                        let m_linea = linea_de(&detalle);
                        let mut metodo = String::new();
                        let mut argumentos = Vec::new();
                        for mp in detalle.into_inner() {
                            match mp.as_rule() {
                                Rule::identificador => metodo = mp.as_str().to_string(),
                                Rule::lista_argumentos => {
                                    for arg in mp.into_inner() {
                                        argumentos.push(parsear_expr(arg)?);
                                    }
                                }
                                _ => {}
                            }
                        }
                        expr = Expr::LlamadaMetodo {
                            objetivo: Box::new(expr),
                            metodo,
                            argumentos,
                            linea: m_linea,
                        };
                    }
                    Rule::identificador => {
                        expr = Expr::Campo {
                            objetivo: Box::new(expr),
                            campo: detalle.as_str().to_string(),
                            linea: op_linea,
                        };
                    }
                    otra => {
                        return Err(format!(
                            "Línea {}: operación postfija inesperada {:?}",
                            op_linea, otra
                        ));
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
                    Rule::nombre_tipo => {
                        let partes: Vec<&str> = p.into_inner().map(|x| x.as_str()).collect();
                        nombre = partes.join(".");
                    }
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
        Rule::texto => {
            let (l, c) = pair.as_span().start_pos().line_col();
            parsear_texto_interpolado(pair.as_str(), l, c)
        }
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

/// Avanza desde la comilla de apertura `"` hasta justo después de su comilla de cierre `"`,
/// respetando escapes `\...` e interpolaciones `${...}` (incluyendo cadenas y llaves anidadas).
fn avanzar_cadena_lux(src: &str, pos_comilla: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if bytes.get(pos_comilla) != Some(&b'"') {
        return None;
    }
    let mut i = pos_comilla + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() {
                let ch = src[i..].chars().next().unwrap();
                i += ch.len_utf8();
            }
            continue;
        }
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            i = avanzar_interpolacion_lux(src, i + 2)?;
            continue;
        }
        if bytes[i] == b'"' {
            return Some(i + 1);
        }
        let ch = src[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

/// Avanza desde el primer byte posterior a `${` hasta justo después de la `}` de cierre correspondiente.
fn avanzar_interpolacion_lux(src: &str, inicio_expr: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut i = inicio_expr;
    let mut profundidad = 1usize;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i = avanzar_cadena_lux(src, i)?;
            }
            b'{' => {
                profundidad += 1;
                i += 1;
            }
            b'}' => {
                profundidad -= 1;
                i += 1;
                if profundidad == 0 {
                    return Some(i);
                }
            }
            _ => {
                let ch = src[i..].chars().next().unwrap();
                i += ch.len_utf8();
            }
        }
    }
    None
}

fn calcular_linea_col(
    base_linea: usize,
    base_col: usize,
    texto: &str,
    byte_offset: usize,
) -> (usize, usize) {
    let prefijo = &texto[..byte_offset.min(texto.len())];
    let saltos = prefijo.bytes().filter(|&b| b == b'\n').count();
    let linea = base_linea + saltos;
    let col = if saltos == 0 {
        base_col + prefijo.chars().count()
    } else {
        let ultimo_nl = prefijo.rfind('\n').unwrap();
        1 + prefijo[ultimo_nl + 1..].chars().count()
    };
    (linea, col)
}

fn desplazar_lineas_expr(expr: &mut Expr, delta: usize) {
    if delta == 0 {
        return;
    }
    match expr {
        Expr::Entero(_, l)
        | Expr::Decimal(_, l)
        | Expr::Booleano(_, l)
        | Expr::Texto(_, l)
        | Expr::Variable(_, l) => *l += delta,
        Expr::TextoInterpolado(segs, l) => {
            *l += delta;
            for seg in segs {
                if let SegmentoTexto::Expresion(sub) = seg {
                    desplazar_lineas_expr(sub, delta);
                }
            }
        }
        Expr::Lista(elems, l) => {
            *l += delta;
            for e in elems {
                desplazar_lineas_expr(e, delta);
            }
        }
        Expr::Mapa(pares, l) => {
            *l += delta;
            for (k, v) in pares {
                desplazar_lineas_expr(k, delta);
                desplazar_lineas_expr(v, delta);
            }
        }
        Expr::CrearEstructura { campos, linea, .. } => {
            *linea += delta;
            for (_, v) in campos {
                desplazar_lineas_expr(v, delta);
            }
        }
        Expr::Indice {
            objetivo,
            indice,
            linea,
        } => {
            *linea += delta;
            desplazar_lineas_expr(objetivo, delta);
            desplazar_lineas_expr(indice, delta);
        }
        Expr::Campo {
            objetivo, linea, ..
        } => {
            *linea += delta;
            desplazar_lineas_expr(objetivo, delta);
        }
        Expr::Binaria {
            izq, der, linea, ..
        } => {
            *linea += delta;
            desplazar_lineas_expr(izq, delta);
            desplazar_lineas_expr(der, delta);
        }
        Expr::Unaria { expr, linea, .. } => {
            *linea += delta;
            desplazar_lineas_expr(expr, delta);
        }
        Expr::Llamada {
            argumentos, linea, ..
        } => {
            *linea += delta;
            for a in argumentos {
                desplazar_lineas_expr(a, delta);
            }
        }
        Expr::LlamadaMetodo {
            objetivo,
            argumentos,
            linea,
            ..
        } => {
            *linea += delta;
            desplazar_lineas_expr(objetivo, delta);
            for a in argumentos {
                desplazar_lineas_expr(a, delta);
            }
        }
    }
}

fn parsear_texto_interpolado(raw: &str, linea: usize, col: usize) -> Result<Expr, String> {
    let contenido = &raw[1..raw.len() - 1];
    let mut segmentos: Vec<SegmentoTexto> = Vec::new();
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
                segmentos.push(SegmentoTexto::Literal(std::mem::take(&mut buf)));
            }
            let (interp_linea, interp_col) = calcular_linea_col(linea, col, raw, 1 + i);
            let inicio_expr = i + 2;
            let Some(fin_despues) = avanzar_interpolacion_lux(contenido, inicio_expr) else {
                return Err(format!(
                    "Error de sintaxis --> {}:{}: interpolación '${{' sin cerrar (falta '}}')",
                    interp_linea, interp_col
                ));
            };
            let fin_expr = fin_despues - 1;
            let cruda = &contenido[inicio_expr..fin_expr];
            let recorte_ini = cruda.len() - cruda.trim_start().len();
            let expr_src = cruda.trim();
            if expr_src.is_empty() {
                return Err(format!(
                    "Error de sintaxis --> {}:{}: expresión vacía dentro de '${{}}'",
                    interp_linea, interp_col
                ));
            }

            let (expr_linea, expr_col) =
                calcular_linea_col(linea, col, raw, 1 + inicio_expr + recorte_ini);
            let mut pares = LuxParser::parse(Rule::expr_completa, expr_src).map_err(|e| {
                let (sub_l, sub_c) = match e.line_col {
                    pest::error::LineColLocation::Pos((l, c)) => (l, c),
                    pest::error::LineColLocation::Span((l, c), _) => (l, c),
                };
                let err_l = expr_linea + sub_l.saturating_sub(1);
                let err_c = if sub_l <= 1 {
                    expr_col + sub_c.saturating_sub(1)
                } else {
                    sub_c
                };
                format!(
                    "Error de sintaxis --> {}:{}: expresión inválida dentro de interpolación '${{{}}}'",
                    err_l, err_c, expr_src
                )
            })?;
            let inner_expr = pares.next().unwrap().into_inner().next().unwrap();
            let mut expr = parsear_expr(inner_expr)?;
            desplazar_lineas_expr(&mut expr, expr_linea.saturating_sub(1));
            segmentos.push(SegmentoTexto::Expresion(expr));
            hubo_interp = true;
            i = fin_despues;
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
        segmentos.push(SegmentoTexto::Literal(buf));
    }
    Ok(Expr::TextoInterpolado(segmentos, linea))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_texto_sin_interpolacion_produce_expr_texto_y_con_interpolacion_segmentos() {
        let p_simple = parsear("muestra \"hola $100 \\${x} {solo} $\"").unwrap();
        let Sentencia::Muestra {
            valor: Expr::Texto(txt, _),
            ..
        } = &p_simple.sentencias[0]
        else {
            panic!("texto sin interpolación debe producir Expr::Texto");
        };
        assert_eq!(txt, "hola $100 ${x} {solo} $");

        let p_interp = parsear("muestra \"hola ${nombre}! ${a + b}\"").unwrap();
        let Sentencia::Muestra {
            valor: Expr::TextoInterpolado(segs, _),
            ..
        } = &p_interp.sentencias[0]
        else {
            panic!("texto con ${{...}} debe producir Expr::TextoInterpolado");
        };
        assert_eq!(segs.len(), 4);
        assert!(matches!(&segs[0], SegmentoTexto::Literal(s) if s == "hola "));
        assert!(
            matches!(&segs[1], SegmentoTexto::Expresion(Expr::Variable(n, _)) if n == "nombre")
        );
        assert!(matches!(&segs[2], SegmentoTexto::Literal(s) if s == "! "));
        assert!(matches!(
            &segs[3],
            SegmentoTexto::Expresion(Expr::Binaria { .. })
        ));

        // Anidación con llaves literales dentro de cadenas internas
        let p_anidado = parsear("muestra \"a ${\"b ${\"}\"}\"}\"").unwrap();
        assert!(matches!(
            &p_anidado.sentencias[0],
            Sentencia::Muestra {
                valor: Expr::TextoInterpolado(_, _),
                ..
            }
        ));
    }

    #[test]
    fn parser_rechaza_interpolacion_vacia_o_sin_cerrar_incluso_en_bloque() {
        let err_vacia = parsear("muestra \"hola ${}\"").expect_err("debe fallar ${}");
        assert!(
            err_vacia.contains("vacía") && err_vacia.contains("${}"),
            "err: {}",
            err_vacia
        );

        let err_sin_cerrar = parsear("funcion f() {\n    muestra \"hola ${x\"\n}\n")
            .expect_err("debe fallar ${ sin cerrar");
        assert!(
            err_sin_cerrar.contains("2:") && err_sin_cerrar.contains("sin cerrar"),
            "err: {}",
            err_sin_cerrar
        );
    }

    #[test]
    fn parsea_comentarios_bloque_y_error_sin_cerrar() {
        let codigo = r#"
/* comentario
   de varias lineas */
pide consola
sea x = /* inline */ 10
sea txt = "/* literal */"
muestra x
"#;
        let prog = parsear(codigo).expect("debe parsear comentarios de bloque");
        assert_eq!(prog.sentencias.len(), 4);

        let err = parsear(
            "/* sin cerrar
sea x = 1",
        )
        .unwrap_err();
        assert!(err.contains("sin cerrar"), "error inesperado: {}", err);
    }

    #[test]
    fn parsea_asignacion_compuesta_rango_inclusivo_y_comas_finales() {
        let codigo = r#"
funcion sumar(a: entero, b: entero,) -> entero {
    retorna a + b
}
sea xs = [1, 2, 3,]
sea total = sumar(10, 20,)
para i en 1..=5 {
    total += i
    xs[0] *= 2
}
"#;
        let prog = parsear(codigo).expect("debe parsear ergonomía completa");
        let tiene_inclusivo = prog.sentencias.iter().any(|st| {
            matches!(
                st,
                Sentencia::ParaRango {
                    inclusivo: true,
                    ..
                }
            )
        });
        assert!(tiene_inclusivo, "debe marcar ParaRango como inclusivo");
    }

    #[test]
    fn parsea_metodos_en_estructura_y_llamadas_encadenadas() {
        let codigo = r#"
estructura Contador {
    valor: entero,

    funcion incrementar(paso: entero) {
        yo.valor += paso
    }

    funcion reiniciar(yo) -> entero {
        yo.valor = 0
        retorna yo.valor
    }
}
sea c = Contador { valor: 5 }
c.incrementar(3)
sea r = c.reiniciar()
"#;
        let prog = parsear(codigo).expect("debe parsear métodos en estructura");
        let est = prog.sentencias.iter().find_map(|st| match st {
            Sentencia::Estructura { metodos, .. } => Some(metodos),
            _ => None,
        });
        let metodos = est.expect("debe existir la estructura");
        assert_eq!(metodos.len(), 2);
        assert_eq!(metodos[0].parametros.len(), 2);
        assert_eq!(metodos[0].parametros[0].nombre, "yo");
        assert_eq!(metodos[1].parametros.len(), 1);
        assert_eq!(metodos[1].parametros[0].nombre, "yo");
    }

    #[test]
    fn parsea_identificadores_unicode_espanol_sin_partir_palabras_clave() {
        let codigo = r#"
estructura Configuración {
    tamaño: entero,
    señal: texto,

    funcion añadir(incremento: entero) -> entero {
        yo.tamaño += incremento
        retorna yo.tamaño
    }
}
sea año = 2026
sea oído = 7
sea siá = 3
sea último = oído + siá
sea cfg = Configuración { tamaño: año, señal: "ñandú" }
sea total = cfg.añadir(último)
"#;
        let prog = parsear(codigo).expect("debe parsear identificadores Unicode en español");
        assert!(prog.sentencias.len() >= 6);
    }

    #[test]
    fn parsea_importar_con_alias_y_tipos_calificados() {
        let codigo = r#"
importar "matematica.lux" como mat
sea como = 42
sea p: mat.Punto = mat.Punto { x: como }
sea r = mat.sumar(p.x, mat.BASE)
"#;
        let prog = parsear(codigo).expect("debe parsear importar con alias y variable 'como'");
        match &prog.sentencias[0] {
            Sentencia::Importar { ruta, alias, .. } => {
                assert_eq!(ruta, "matematica.lux");
                assert_eq!(alias.as_deref(), Some("mat"));
            }
            otro => panic!("esperaba Sentencia::Importar, obtuvo {:?}", otro),
        }
    }
}
