#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capacidades {
    pub consola: bool,
    pub teclado: bool,
    pub archivos: bool,
    pub sistema: bool,
    pub tiempo: bool,
}

impl Capacidades {
    pub fn usa_host_lux(&self) -> bool {
        self.archivos || self.sistema || self.tiempo
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tipo {
    Entero,
    Decimal,
    Booleano,
    Texto,
    Bytes,
    Vacio,
    Lista(Box<Tipo>),
    Mapa(Box<Tipo>),
    Estructura(String),
}

impl std::fmt::Display for Tipo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Tipo::Entero => write!(f, "entero"),
            Tipo::Decimal => write!(f, "decimal"),
            Tipo::Booleano => write!(f, "booleano"),
            Tipo::Texto => write!(f, "texto"),
            Tipo::Bytes => write!(f, "bytes"),
            Tipo::Vacio => write!(f, "vacio"),
            Tipo::Lista(t) => write!(f, "lista<{}>", t),
            Tipo::Mapa(t) => write!(f, "mapa<{}>", t),
            Tipo::Estructura(n) => write!(f, "{}", n),
        }
    }
}

#[derive(Debug, Clone)]
pub enum Acceso {
    Indice(Expr, usize),
    Campo(String, usize),
}

#[derive(Debug, Clone)]
pub struct Programa {
    pub sentencias: Vec<Sentencia>,
}

#[derive(Debug, Clone)]
pub struct Parametro {
    pub nombre: String,
    pub tipo: Tipo,
}

#[derive(Debug, Clone)]
pub enum Sentencia {
    Pide {
        capacidad: String,
        #[allow(dead_code)]
        recurso: Option<String>,
        linea: usize,
    },
        Importar {
        ruta: String,
        linea: usize,
    },
    Estructura {
        nombre: String,
        campos: Vec<Parametro>,
        linea: usize,
    },
    Declaracion {
        nombre: String,
        tipo: Option<Tipo>,
        valor: Expr,
        linea: usize,
    },
    Asignacion {
        nombre: String,
        valor: Expr,
        linea: usize,
    },
    AsignacionAcceso {
        nombre: String,
        accesos: Vec<Acceso>,
        valor: Expr,
        linea: usize,
    },
    Muestra {
        valor: Expr,
        linea: usize,
    },
    Si {
        condicion: Expr,
        bloque_si: Vec<Sentencia>,
        ramas_sino_si: Vec<(Expr, Vec<Sentencia>)>,
        bloque_sino: Option<Vec<Sentencia>>,
        linea: usize,
    },
    Mientras {
        condicion: Expr,
        cuerpo: Vec<Sentencia>,
        linea: usize,
    },
    ParaRango {
        variable: String,
        inicio: Expr,
        fin: Expr,
        cuerpo: Vec<Sentencia>,
        linea: usize,
    },
    ParaLista {
        variable: String,
        iterable: Expr,
        cuerpo: Vec<Sentencia>,
        linea: usize,
    },
    Funcion {
        nombre: String,
        parametros: Vec<Parametro>,
        tipo_retorno: Option<Tipo>,
        cuerpo: Vec<Sentencia>,
        linea: usize,
    },
    Retorna {
        valor: Option<Expr>,
        linea: usize,
    },
        Intentar {
        cuerpo: Vec<Sentencia>,
        variable_error: String,
        capturar: Vec<Sentencia>,
        #[allow(dead_code)]
        linea: usize,
    },
    Lanzar {
        mensaje: Expr,
        linea: usize,
    },
    Romper {
        linea: usize,
    },
    Continuar {
        linea: usize,
    },
    Expresion {
        expr: Expr,
        #[allow(dead_code)]
        linea: usize,
    },
}

#[derive(Debug, Clone)]
pub enum Expr {
    Entero(i64, usize),
    Decimal(f64, usize),
    Booleano(bool, usize),
    Texto(String, usize),
    Variable(String, usize),
    Lista(Vec<Expr>, usize),
    Mapa(Vec<(Expr, Expr)>, usize),
    CrearEstructura {
        nombre: String,
        campos: Vec<(String, Expr)>,
        linea: usize,
    },
    Indice {
        objetivo: Box<Expr>,
        indice: Box<Expr>,
        linea: usize,
    },
    Campo {
        objetivo: Box<Expr>,
        campo: String,
        linea: usize,
    },
    Binaria {
        izq: Box<Expr>,
        op: OpBinario,
        der: Box<Expr>,
        linea: usize,
    },
    Unaria {
        op: OpUnario,
        expr: Box<Expr>,
        linea: usize,
    },
    Llamada {
        nombre: String,
        argumentos: Vec<Expr>,
        linea: usize,
    },
}

impl Expr {
    pub fn linea(&self) -> usize {
        match self {
            Expr::Entero(_, l)
            | Expr::Decimal(_, l)
            | Expr::Booleano(_, l)
            | Expr::Texto(_, l)
            | Expr::Variable(_, l)
            | Expr::Lista(_, l)
            | Expr::Mapa(_, l)
            | Expr::CrearEstructura { linea: l, .. }
            | Expr::Indice { linea: l, .. }
            | Expr::Campo { linea: l, .. }
            | Expr::Binaria { linea: l, .. }
            | Expr::Unaria { linea: l, .. }
            | Expr::Llamada { linea: l, .. } => *l,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpBinario {
    Suma,
    Resta,
    Mult,
    Div,
    Mod,
    Igual,
    Diferente,
    Menor,
    MenorIgual,
    Mayor,
    MayorIgual,
    Y,
    O,
    BitY,
    BitO,
    BitXor,
    DespIzq,
    DespDer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpUnario {
    Negar,
    No,
    BitNo,
}