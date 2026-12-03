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

    // Funciones nativas por capacidad
    let nativas: Vec<(&str, Vec<Tipo>, Tipo)> = vec![
        ("leer", vec![], Tipo::Texto),
        // archivos
        ("leer_archivo", vec![Tipo::Texto], Tipo::Texto),
        ("escribir_archivo", vec![Tipo::Texto, Tipo::Texto], Tipo::Booleano),
        ("agregar_archivo", vec![Tipo::Texto, Tipo::Texto], Tipo::Booleano),
        ("existe_archivo", vec![Tipo::Texto], Tipo::Booleano),
        ("borrar_archivo", vec![Tipo::Texto], Tipo::Booleano),
        ("crear_carpeta", vec![Tipo::Texto], Tipo::Booleano),
        ("listar_carpeta", vec![Tipo::Texto], Tipo::Lista(Box::new(Tipo::Texto))),
        // sistema
        ("ejecutar_comando", vec![Tipo::Texto, Tipo::Lista(Box::new(Tipo::Texto))], Tipo::Texto),
        ("ejecutar_shell", vec![Tipo::Texto], Tipo::Texto),
        ("var_entorno", vec![Tipo::Texto], Tipo::Texto),
        ("argumentos", vec![], Tipo::Lista(Box::new(Tipo::Texto))),
        // tiempo
        ("ahora_ms", vec![], Tipo::Entero),
        ("dormir", vec![Tipo::Entero], Tipo::Vacio),
    ];
    for (nombre, parametros, retorno) in nativas {
        v.funciones.insert(
            nombre.to_string(),
            FirmaFuncion {
                parametros,
                retorno,
            },
        );
    }

    // Pasada 1: recolectar permisos (pide) y firmas de funciones
    for s in &programa.sentencias {
        match s {
            Sentencia::Pide {
                capacidad, linea, ..
            } => match capacidad.as_str() {
                "consola" => v.capacidades.consola = true,
                "teclado" => v.capacidades.teclado = true,
                "archivos" => v.capacidades.archivos = true,
                "sistema" => v.capacidades.sistema = true,
                "tiempo" => v.capacidades.tiempo = true,
                otra => {
                    return Err(format!(
                        "Línea {}: capacidad '{}' desconocida (disponibles: consola, teclado, archivos, sistema, tiempo)",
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
                if matches!(
                    nombre.as_str(),
                    "longitud" | "agregar" | "sacar" | "a_entero" | "a_decimal" | "a_texto"
                ) || v.funciones.contains_key(nombre)
                {
                    return Err(format!(
                        "Línea {}: la función '{}' ya está definida o es nativa",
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
                let tipo_val = self.verificar_expr_con_esperado(valor, tipo.as_ref())?;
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
                let tipo_val = self.verificar_expr_con_esperado(valor, Some(&esperado))?;
                if esperado != tipo_val {
                    return Err(format!(
                        "Línea {}: '{}' es de tipo '{}', no puedes asignarle '{}'",
                        linea, nombre, esperado, tipo_val
                    ));
                }
                Ok(())
            }
            Sentencia::AsignacionIndice {
                nombre,
                indices,
                valor,
                linea,
            } => {
                let mut tipo_actual = self.buscar_var(nombre).ok_or_else(|| {
                    format!("Línea {}: la variable '{}' no existe", linea, nombre)
                })?;
                for idx in indices {
                    let ti = self.verificar_expr(idx)?;
                    if ti != Tipo::Entero {
                        return Err(format!(
                            "Línea {}: el índice de lista debe ser 'entero', no '{}'",
                            idx.linea(),
                            ti
                        ));
                    }
                    match tipo_actual {
                        Tipo::Lista(interno) => tipo_actual = *interno,
                        otro => {
                            return Err(format!(
                                "Línea {}: no se puede indexar un valor de tipo '{}'",
                                idx.linea(),
                                otro
                            ));
                        }
                    }
                }
                let tipo_val = self.verificar_expr_con_esperado(valor, Some(&tipo_actual))?;
                if tipo_actual != tipo_val {
                    return Err(format!(
                        "Línea {}: la posición espera '{}' pero recibió '{}'",
                        linea, tipo_actual, tipo_val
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
                if matches!(t, Tipo::Lista(_)) {
                    return Err(format!(
                        "Línea {}: no se puede imprimir '{}' directamente (recorre sus elementos con 'para')",
                        linea, t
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
                        Sentencia::ParaRango {
                variable,
                inicio,
                fin,
                cuerpo,
                linea,
            } => {
                let ti = self.verificar_expr(inicio)?;
                let tf = self.verificar_expr(fin)?;
                if ti != Tipo::Entero || tf != Tipo::Entero {
                    return Err(format!(
                        "Línea {}: el rango de 'para' requiere enteros, recibió '{}' y '{}'",
                        linea, ti, tf
                    ));
                }
                let mut ambito = HashMap::new();
                ambito.insert(variable.clone(), Tipo::Entero);
                self.ambitos.push(ambito);
                self.profundidad_bucle += 1;
                let mut res = Ok(());
                for instr in cuerpo {
                    if let Err(e) = self.verificar_sentencia(instr) {
                        res = Err(e);
                        break;
                    }
                }
                self.profundidad_bucle -= 1;
                self.ambitos.pop();
                res
            }
            Sentencia::ParaLista {
                variable,
                iterable,
                cuerpo,
                linea,
            } => {
                let tipo_it = self.verificar_expr(iterable)?;
                let tipo_elem = match tipo_it {
                    Tipo::Lista(t) => *t,
                    otro => {
                        return Err(format!(
                            "Línea {}: 'para ... en' espera una lista o rango, recibió '{}'",
                            linea, otro
                        ));
                    }
                };
                let mut ambito = HashMap::new();
                ambito.insert(variable.clone(), tipo_elem);
                self.ambitos.push(ambito);
                self.profundidad_bucle += 1;
                let mut res = Ok(());
                for instr in cuerpo {
                    if let Err(e) = self.verificar_sentencia(instr) {
                        res = Err(e);
                        break;
                    }
                }
                self.profundidad_bucle -= 1;
                self.ambitos.pop();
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
                        let actual = self.verificar_expr_con_esperado(expr, Some(&esp))?;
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

        fn verificar_expr_con_esperado(
        &self,
        expr: &Expr,
        esperado: Option<&Tipo>,
    ) -> Result<Tipo, String> {
        if let Expr::Lista(elems, linea) = expr {
            if elems.is_empty() {
                if let Some(Tipo::Lista(interno)) = esperado {
                    return Ok(Tipo::Lista(interno.clone()));
                }
                return Err(format!(
                    "Línea {}: una lista vacía '[]' necesita tipo explícito (ej. sea datos: lista<entero> = [])",
                    linea
                ));
            }
        }
        self.verificar_expr(expr)
    }

    fn verificar_expr(&self, expr: &Expr) -> Result<Tipo, String> {
        match expr {
            Expr::Entero(_, _) => Ok(Tipo::Entero),
            Expr::Decimal(_, _) => Ok(Tipo::Decimal),
            Expr::Booleano(_, _) => Ok(Tipo::Booleano),
            Expr::Texto(_, _) => Ok(Tipo::Texto),
            Expr::Variable(nombre, linea) => self
                .buscar_var(nombre)
                .ok_or_else(|| format!("Línea {}: variable '{}' no declarada", linea, nombre)),
            Expr::Lista(elementos, linea) => {
                if elementos.is_empty() {
                    return Err(format!(
                        "Línea {}: una lista vacía '[]' necesita tipo explícito",
                        linea
                    ));
                }
                let primero = self.verificar_expr(&elementos[0])?;
                if primero == Tipo::Vacio {
                    return Err(format!(
                        "Línea {}: una lista no puede contener valores 'vacio'",
                        linea
                    ));
                }
                for elem in &elementos[1..] {
                    let t = self.verificar_expr_con_esperado(elem, Some(&primero))?;
                    if t != primero {
                        return Err(format!(
                            "Línea {}: todos los elementos de la lista deben ser '{}', pero se encontró '{}'",
                            elem.linea(),
                            primero,
                            t
                        ));
                    }
                }
                Ok(Tipo::Lista(Box::new(primero)))
            }
            Expr::Indice {
                objetivo,
                indice,
                linea,
            } => {
                let to = self.verificar_expr(objetivo)?;
                let ti = self.verificar_expr(indice)?;
                if ti != Tipo::Entero {
                    return Err(format!(
                        "Línea {}: el índice debe ser 'entero', no '{}'",
                        indice.linea(),
                        ti
                    ));
                }
                match to {
                    Tipo::Lista(interno) => Ok(*interno),
                    otro => Err(format!(
                        "Línea {}: no se puede indexar un valor de tipo '{}'",
                        linea, otro
                    )),
                }
            }
            Expr::Unaria { op, expr, linea } => {
                let t = self.verificar_expr(expr)?;
                match (op, &t) {
                    (OpUnario::Negar, Tipo::Entero) => Ok(Tipo::Entero),
                    (OpUnario::Negar, Tipo::Decimal) => Ok(Tipo::Decimal),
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
                let es_num = |t: &Tipo| matches!(t, Tipo::Entero | Tipo::Decimal);
                let es_imprimible = |t: &Tipo| {
                    matches!(t, Tipo::Texto | Tipo::Entero | Tipo::Decimal | Tipo::Booleano)
                };

                match op {
                    OpBinario::Suma => match (&ti, &td) {
                        (Tipo::Entero, Tipo::Entero) => Ok(Tipo::Entero),
                        (a, b) if es_num(a) && es_num(b) => Ok(Tipo::Decimal),
                        (Tipo::Texto, b) if es_imprimible(b) => Ok(Tipo::Texto),
                        (a, Tipo::Texto) if es_imprimible(a) => Ok(Tipo::Texto),
                        _ => Err(format!(
                            "Línea {}: no se puede sumar '{}' con '{}'",
                            linea, ti, td
                        )),
                    },
                    OpBinario::Resta | OpBinario::Mult | OpBinario::Div => {
                        if ti == Tipo::Entero && td == Tipo::Entero {
                            Ok(Tipo::Entero)
                        } else if es_num(&ti) && es_num(&td) {
                            Ok(Tipo::Decimal)
                        } else {
                            Err(format!(
                                "Línea {}: operación aritmética requiere números, recibió '{}' y '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                    OpBinario::Mod => {
                        if ti == Tipo::Entero && td == Tipo::Entero {
                            Ok(Tipo::Entero)
                        } else {
                            Err(format!(
                                "Línea {}: el operador '%' requiere 'entero', recibió '{}' y '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                    OpBinario::Menor
                    | OpBinario::MenorIgual
                    | OpBinario::Mayor
                    | OpBinario::MayorIgual => {
                        if es_num(&ti) && es_num(&td) {
                            Ok(Tipo::Booleano)
                        } else {
                            Err(format!(
                                "Línea {}: comparación numérica requiere 'entero' o 'decimal', recibió '{}' y '{}'",
                                linea, ti, td
                            ))
                        }
                    }
                    OpBinario::Igual | OpBinario::Diferente => {
                        if (ti == td && ti != Tipo::Vacio && !matches!(ti, Tipo::Lista(_)))
                            || (es_num(&ti) && es_num(&td))
                        {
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
                match nombre.as_str() {
                    "longitud" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'longitud' espera 1 argumento", linea));
                        }
                        let t = self.verificar_expr(&argumentos[0])?;
                        if matches!(t, Tipo::Texto | Tipo::Lista(_)) {
                            return Ok(Tipo::Entero);
                        }
                        return Err(format!(
                            "Línea {}: 'longitud' espera texto o lista, recibió '{}'",
                            linea, t
                        ));
                    }
                    "agregar" => {
                        if argumentos.len() != 2 {
                            return Err(format!(
                                "Línea {}: 'agregar' espera 2 argumentos (lista, elemento)",
                                linea
                            ));
                        }
                        let tl = self.verificar_expr(&argumentos[0])?;
                        let interno = match tl {
                            Tipo::Lista(t) => *t,
                            otro => {
                                return Err(format!(
                                    "Línea {}: el primer argumento de 'agregar' debe ser una lista, no '{}'",
                                    linea, otro
                                ));
                            }
                        };
                        let te =
                            self.verificar_expr_con_esperado(&argumentos[1], Some(&interno))?;
                        if te != interno {
                            return Err(format!(
                                "Línea {}: 'agregar' espera elemento de tipo '{}', recibió '{}'",
                                argumentos[1].linea(),
                                interno,
                                te
                            ));
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "sacar" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'sacar' espera 1 argumento (lista)", linea));
                        }
                        match self.verificar_expr(&argumentos[0])? {
                            Tipo::Lista(t) => return Ok(*t),
                            otro => {
                                return Err(format!(
                                    "Línea {}: 'sacar' espera una lista, recibió '{}'",
                                    linea, otro
                                ));
                            }
                        }
                    }
                    "a_entero" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'a_entero' espera 1 argumento", linea));
                        }
                        let t = self.verificar_expr(&argumentos[0])?;
                        if matches!(t, Tipo::Texto | Tipo::Decimal | Tipo::Entero) {
                            return Ok(Tipo::Entero);
                        }
                        return Err(format!(
                            "Línea {}: no se puede convertir '{}' a 'entero'",
                            linea, t
                        ));
                    }
                    "a_decimal" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'a_decimal' espera 1 argumento", linea));
                        }
                        let t = self.verificar_expr(&argumentos[0])?;
                        if matches!(t, Tipo::Texto | Tipo::Entero | Tipo::Decimal) {
                            return Ok(Tipo::Decimal);
                        }
                        return Err(format!(
                            "Línea {}: no se puede convertir '{}' a 'decimal'",
                            linea, t
                        ));
                    }
                    "a_texto" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'a_texto' espera 1 argumento", linea));
                        }
                        let t = self.verificar_expr(&argumentos[0])?;
                        if matches!(
                            t,
                            Tipo::Entero | Tipo::Decimal | Tipo::Booleano | Tipo::Texto
                        ) {
                            return Ok(Tipo::Texto);
                        }
                        return Err(format!(
                            "Línea {}: no se puede convertir '{}' a 'texto'",
                            linea, t
                        ));
                    }
                    _ => {}
                }

                match nombre.as_str() {
                    "leer" if !self.capacidades.teclado => {
                        return Err(format!(
                            "Línea {}: 'leer()' requiere permiso de teclado (agrega 'pide teclado' al inicio)",
                            linea
                        ));
                    }
                    "leer_archivo" | "escribir_archivo" | "agregar_archivo" | "existe_archivo"
                    | "borrar_archivo" | "crear_carpeta" | "listar_carpeta"
                        if !self.capacidades.archivos =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de archivos (agrega 'pide archivos' al inicio)",
                            linea, nombre
                        ));
                    }
                    "ejecutar_comando" | "ejecutar_shell" | "var_entorno" | "argumentos"
                        if !self.capacidades.sistema =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de sistema (agrega 'pide sistema' al inicio)",
                            linea, nombre
                        ));
                    }
                    "ahora_ms" | "dormir" if !self.capacidades.tiempo => {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de tiempo (agrega 'pide tiempo' al inicio)",
                            linea, nombre
                        ));
                    }
                    _ => {}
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
                    let actual = self.verificar_expr_con_esperado(arg, Some(esperado))?;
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