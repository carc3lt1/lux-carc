use crate::ast::{Capacidades, Expr, OpBinario, OpUnario, Programa, Sentencia, Tipo};
use std::collections::HashMap;

#[derive(Clone)]
struct FirmaFuncion {
    parametros: Vec<Tipo>,
    retorno: Tipo,
}

pub fn verificar(programa: &Programa) -> Result<Capacidades, String> {
    let mut v = Verificador {
        capacidades: Capacidades::default(),
        funciones: HashMap::new(),
        ambitos: vec![HashMap::new()],
        retorno_actual: None,
        profundidad_bucle: 0,
    };

    // Funciones nativas integradas
    v.funciones.insert(
        "longitud".to_string(),
        FirmaFuncion {
            parametros: vec![Tipo::Texto],
            retorno: Tipo::Entero,
        },
    );
    v.funciones.insert(
        "a_entero".to_string(),
        FirmaFuncion {
            parametros: vec![Tipo::Texto],
            retorno: Tipo::Entero,
        },
    );
    v.funciones.insert(
        "leer".to_string(),
        FirmaFuncion {
            parametros: vec![],
            retorno: Tipo::Texto,
        },
    );

    // Pasada 1: recolectar permisos (pide) y firmas de funciones
    for s in &programa.sentencias {
        match s {
            Sentencia::Pide {
                capacidad, linea, ..
            } => match capacidad.as_str() {
                "consola" => v.capacidades.consola = true,
                "teclado" => v.capacidades.teclado = true,
                otra => {
                    return Err(format!(
                        "Línea {}: capacidad '{}' desconocida (disponibles: consola, teclado)",
                        linea, otra
                    ));
                }
            },
            Sentencia::Funcion {
                nombre,
                parametros,
                tipo_retorno,
                linea,
                ..
            } => {
                if nombre == "_start" || nombre == "memory" {
                    return Err(format!(
                        "Línea {}: el nombre '{}' está reservado por WebAssembly",
                        linea, nombre
                    ));
                }
                if v.funciones.contains_key(nombre) {
                    return Err(format!(
                        "Línea {}: la función '{}' ya está definida",
                        linea, nombre
                    ));
                }
                v.funciones.insert(
                    nombre.clone(),
                    FirmaFuncion {
                        parametros: parametros.iter().map(|p| p.tipo.clone()).collect(),
                        retorno: tipo_retorno.clone().unwrap_or(Tipo::Vacio),
                    },
                );
            }
            _ => {}
        }
    }

    // Pasada 2: verificar sentencias del nivel principal (puebla variables globales)
    for s in &programa.sentencias {
        if !matches!(s, Sentencia::Funcion { .. } | Sentencia::Pide { .. }) {
            v.verificar_sentencia(s)?;
        }
    }

    // Pasada 3: verificar el cuerpo de cada función
    for s in &programa.sentencias {
        if let Sentencia::Funcion {
            parametros,
            tipo_retorno,
            cuerpo,
            ..
        } = s
        {
            let mut ambito_fn = HashMap::new();
            for p in parametros {
                ambito_fn.insert(p.nombre.clone(), p.tipo.clone());
            }
            v.ambitos.push(ambito_fn);
            v.retorno_actual = Some(tipo_retorno.clone().unwrap_or(Tipo::Vacio));

            for instr in cuerpo {
                v.verificar_sentencia(instr)?;
            }

            v.retorno_actual = None;
            v.ambitos.pop();
        }
    }

    Ok(v.capacidades)
}

struct Verificador {
    capacidades: Capacidades,
    funciones: HashMap<String, FirmaFuncion>,
    ambitos: Vec<HashMap<String, Tipo>>,
    retorno_actual: Option<Tipo>,
    profundidad_bucle: usize,
}

impl Verificador {
    fn buscar_var(&self, nombre: &str) -> Option<Tipo> {
        for ambito in self.ambitos.iter().rev() {
            if let Some(t) = ambito.get(nombre) {
                return Some(t.clone());
            }
        }
        None
    }

    fn verificar_bloque(&mut self, bloque: &[Sentencia]) -> Result<(), String> {
        self.ambitos.push(HashMap::new());
        for s in bloque {
            self.verificar_sentencia(s)?;
        }
        self.ambitos.pop();
        Ok(())
    }

    fn verificar_sentencia(&mut self, s: &Sentencia) -> Result<(), String> {
        match s {
            Sentencia::Pide { linea, .. } => Err(format!(
                "Línea {}: 'pide' solo puede declararse en el nivel principal del programa",
                linea
            )),
            Sentencia::Declaracion {
                nombre,
                tipo,
                valor,
                linea,
            } => {
                let tipo_val = self.verificar_expr(valor)?;
                if tipo_val == Tipo::Vacio {
                    return Err(format!(
                        "Línea {}: no se puede asignar 'vacio' a '{}'",
                        linea, nombre
                    ));
                }
                if let Some(esperado) = tipo {
                    if esperado != &tipo_val {
                        return Err(format!(
                            "Línea {}: '{}' espera tipo '{}' pero recibió '{}'",
                            linea, nombre, esperado, tipo_val
                        ));
                    }
                }
                self.ambitos
                    .last_mut()
                    .unwrap()
                    .insert(nombre.clone(), tipo_val);
                Ok(())
            }
            Sentencia::Asignacion {
                nombre,
                valor,
                linea,
            } => {
                let esperado = self.buscar_var(nombre).ok_or_else(|| {
                    format!(
                        "Línea {}: la variable '{}' no existe (declárala primero con 'sea')",
                        linea, nombre
                    )
                })?;
                let tipo_val = self.verificar_expr(valor)?;
                if esperado != tipo_val {
                    return Err(format!(
                        "Línea {}: '{}' es de tipo '{}', no puedes asignarle '{}'",
                        linea, nombre, esperado, tipo_val
                    ));
                }
                Ok(())
            }
            Sentencia::Muestra { valor, linea } => {
                if !self.capacidades.consola {
                    return Err(format!(
                        "Línea {}: 'muestra' requiere permiso de consola (agrega 'pide consola' al inicio)",
                        linea
                    ));
                }
                let t = self.verificar_expr(valor)?;
                if t == Tipo::Vacio {
                    return Err(format!(
                        "Línea {}: 'muestra' no puede imprimir un valor 'vacio'",
                        linea
                    ));
                }
                Ok(())
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                linea,
            } => {
                let tc = self.verificar_expr(condicion)?;
                if tc != Tipo::Booleano {
                    return Err(format!(
                        "Línea {}: la condición de 'si' debe ser booleano, no '{}'",
                        linea, tc
                    ));
                }
                self.verificar_bloque(bloque_si)?;
                for (cond, bloque) in ramas_sino_si {
                    let t = self.verificar_expr(cond)?;
                    if t != Tipo::Booleano {
                        return Err(format!(
                            "Línea {}: la condición de 'sino si' debe ser booleano, no '{}'",
                            cond.linea(),
                            t
                        ));
                    }
                    self.verificar_bloque(bloque)?;
                }
                if let Some(sino) = bloque_sino {
                    self.verificar_bloque(sino)?;
                }
                Ok(())
            }
            Sentencia::Mientras {
                condicion,
                cuerpo,
                linea,
            } => {
                let tc = self.verificar_expr(condicion)?;
                if tc != Tipo::Booleano {
                    return Err(format!(
                        "Línea {}: la condición de 'mientras' debe ser booleano, no '{}'",
                        linea, tc
                    ));
                }
                self.profundidad_bucle += 1;
                let res = self.verificar_bloque(cuerpo);
                self.profundidad_bucle -= 1;
                res
            }
            Sentencia::Funcion { linea, .. } => Err(format!(
                "Línea {}: las funciones solo pueden declararse en el nivel principal",
                linea
            )),
            Sentencia::Retorna { valor, linea } => {
                let esperado = self.retorno_actual.clone().ok_or_else(|| {
                    format!(
                        "Línea {}: 'retorna' solo puede usarse dentro de una función",
                        linea
                    )
                })?;
                match (esperado, valor) {
                    (Tipo::Vacio, None) => Ok(()),
                    (Tipo::Vacio, Some(_)) => Err(format!(
                        "Línea {}: esta función es 'vacio' y no puede retornar un valor",
                        linea
                    )),
                    (esp, None) => Err(format!(
                        "Línea {}: esta función debe retornar un valor de tipo '{}'",
                        linea, esp
                    )),
                    (esp, Some(expr)) => {
                        let actual = self.verificar_expr(expr)?;
                        if actual != esp {
                            return Err(format!(
                                "Línea {}: se esperaba retornar '{}', pero se retornó '{}'",
                                linea, esp, actual
                            ));
                        }
                        Ok(())
                    }
                }
            }
            Sentencia::Romper { linea } => {
                if self.profundidad_bucle == 0 {
                    return Err(format!(
                        "Línea {}: 'romper' solo puede usarse dentro de un bucle 'mientras'",
                        linea
                    ));
                }
                Ok(())
            }
            Sentencia::Continuar { linea } => {
                if self.profundidad_bucle == 0 {
                    return Err(format!(
                        "Línea {}: 'continuar' solo puede usarse dentro de un bucle 'mientras'",
                        linea
                    ));
                }
                Ok(())
            }
            Sentencia::Expresion { expr, .. } => {
                self.verificar_expr(expr)?;
                Ok(())
            }
        }
    }

    fn verificar_expr(&self, expr: &Expr) -> Result<Tipo, String> {
        match expr {
            Expr::Entero(_, _) => Ok(Tipo::Entero),
            Expr::Booleano(_, _) => Ok(Tipo::Booleano),
            Expr::Texto(_, _) => Ok(Tipo::Texto),
            Expr::Variable(nombre, linea) => self
                .buscar_var(nombre)
                .ok_or_else(|| format!("Línea {}: variable '{}' no declarada", linea, nombre)),
            Expr::Unaria { op, expr, linea } => {
                let t = self.verificar_expr(expr)?;
                match (op, &t) {
                    (OpUnario::Negar, Tipo::Entero) => Ok(Tipo::Entero),
                    (OpUnario::No, Tipo::Booleano) => Ok(Tipo::Booleano),
                    _ => Err(format!(
                        "Línea {}: operador unario inválido para tipo '{}'",
                        linea, t
                    )),
                }
            }
            Expr::Binaria { izq, op, der, linea } => {
                let ti = self.verificar_expr(izq)?;
                let td = self.verificar_expr(der)?;
                match op {
                    OpBinario::Suma => match (&ti, &td) {
                        (Tipo::Entero, Tipo::Entero) => Ok(Tipo::Entero),
                        (Tipo::Texto, Tipo::Texto)
                        | (Tipo::Texto, Tipo::Entero)
                        | (Tipo::Entero, Tipo::Texto)
                        | (Tipo::Texto, Tipo::Booleano)
                        | (Tipo::Booleano, Tipo::Texto) => Ok(Tipo::Texto),
                        _ => Err(format!(
                            "Línea {}: no se puede sumar '{}' con '{}'",
                            linea, ti, td
                        )),
                    },
                    OpBinario::Resta | OpBinario::Mult | OpBinario::Div | OpBinario::Mod => {
                        if ti == Tipo::Entero && td == Tipo::Entero {
                            Ok(Tipo::Entero)
                        } else {
                            Err(format!(
                                "Línea {}: operación aritmética requiere 'entero', recibió '{}' y '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                    OpBinario::Menor
                    | OpBinario::MenorIgual
                    | OpBinario::Mayor
                    | OpBinario::MayorIgual => {
                        if ti == Tipo::Entero && td == Tipo::Entero {
                            Ok(Tipo::Booleano)
                        } else {
                            Err(format!(
                                "Línea {}: comparación numérica requiere 'entero', recibió '{}' y '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                    OpBinario::Igual | OpBinario::Diferente => {
                        if ti == td && ti != Tipo::Vacio {
                            Ok(Tipo::Booleano)
                        } else {
                            Err(format!(
                                "Línea {}: no se puede comparar '{}' con '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                    OpBinario::Y | OpBinario::O => {
                        if ti == Tipo::Booleano && td == Tipo::Booleano {
                            Ok(Tipo::Booleano)
                        } else {
                            Err(format!(
                                "Línea {}: operador lógico requiere 'booleano', recibió '{}' y '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                }
            }
            Expr::Llamada {
                nombre,
                argumentos,
                linea,
            } => {
                if nombre == "leer" && !self.capacidades.teclado {
                    return Err(format!(
                        "Línea {}: 'leer()' requiere permiso de teclado (agrega 'pide teclado' al inicio)",
                        linea
                    ));
                }
                let firma = self
                    .funciones
                    .get(nombre)
                    .ok_or_else(|| format!("Línea {}: función '{}' no definida", linea, nombre))?;
                if argumentos.len() != firma.parametros.len() {
                    return Err(format!(
                        "Línea {}: '{}' espera {} argumento(s), recibió {}",
                        linea,
                        nombre,
                        firma.parametros.len(),
                        argumentos.len()
                    ));
                }
                for (i, (arg, esperado)) in argumentos.iter().zip(&firma.parametros).enumerate() {
                    let actual = self.verificar_expr(arg)?;
                    if &actual != esperado {
                        return Err(format!(
                            "Línea {}: argumento {} de '{}' debe ser '{}', no '{}'",
                            arg.linea(),
                            i + 1,
                            nombre,
                            esperado,
                            actual
                        ));
                    }
                }
                Ok(firma.retorno.clone())
            }
        }
    }
}