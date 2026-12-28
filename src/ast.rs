#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoliticaSymlinks {
    Bloquear,
    SoloInternos,
}

pub fn analizar_regla_archivo(regla: &str) -> (PoliticaSymlinks, &str) {
    if let Some(ruta) = regla.trim().strip_prefix("enlaces:") {
        (PoliticaSymlinks::SoloInternos, ruta.trim())
    } else {
        (PoliticaSymlinks::Bloquear, regla)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capacidades {
    pub consola: bool,
    pub teclado: bool,
    pub archivos: bool,
    pub archivos_libre: bool,
    pub rutas_archivos: Vec<String>,
    pub sistema: bool,
    pub sistema_libre: bool,
    pub comandos_sistema: Vec<String>,
    pub entorno: bool,
    pub entorno_libre: bool,
    pub vars_entorno: Vec<String>,
    pub tiempo: bool,
    pub cronos: bool,
    pub cripto: bool,
    pub red: bool,
    pub red_libre: bool,
    pub destinos_red: Vec<String>,
    pub base_datos: bool,
    pub base_datos_libre: bool,
    pub rutas_base_datos: Vec<String>,
    pub estado: bool,
    pub kernel: bool,
    pub kernel_libre: bool,
    pub rutas_kernel: Vec<String>,
    pub luxnet: bool,
    pub luxnet_libre: bool,
    pub destinos_luxnet: Vec<String>,
    pub puente: bool,
    pub puente_libre: bool,
    pub runtimes_puente: Vec<String>,
    pub docker: bool,
    pub docker_libre: bool,
    pub imagenes_docker: Vec<String>,
}

impl Capacidades {
    pub fn es_subconjunto_de(&self, limite: &Capacidades) -> Result<(), Vec<String>> {
        let mut violaciones = Vec::new();

        let check_bool = |nombre: &str, nuevo: bool, orig: bool, out: &mut Vec<String>| {
            if nuevo && !orig {
                out.push(format!("intento de escalar permiso 'pide {}'", nombre));
            }
        };

        check_bool("consola", self.consola, limite.consola, &mut violaciones);
        check_bool("teclado", self.teclado, limite.teclado, &mut violaciones);
        check_bool("tiempo", self.tiempo, limite.tiempo, &mut violaciones);
        check_bool("cronos", self.cronos, limite.cronos, &mut violaciones);
        check_bool("cripto", self.cripto, limite.cripto, &mut violaciones);
        check_bool("estado", self.estado, limite.estado, &mut violaciones);

        let check_granular = |nombre: &str,
                              nuevo: bool,
                              nuevo_libre: bool,
                              nuevos_rec: &[String],
                              orig: bool,
                              orig_libre: bool,
                              orig_rec: &[String],
                              case_insensitive: bool,
                              out: &mut Vec<String>| {
            if !nuevo {
                return;
            }
            if !orig {
                out.push(format!("intento de escalar permiso 'pide {}'", nombre));
                return;
            }
            if orig_libre {
                return;
            }
            if nuevo_libre {
                out.push(format!(
                    "intento de ampliar 'pide {}' a acceso sin restricciones",
                    nombre
                ));
                return;
            }
            for r in nuevos_rec {
                let norm = |s: &str| {
                    let t = s.trim();
                    let t = t.strip_prefix("./").unwrap_or(t);
                    if case_insensitive {
                        t.to_ascii_lowercase()
                    } else {
                        t.to_string()
                    }
                };
                let rn = norm(r);
                if !orig_rec.iter().any(|o| norm(o) == rn) {
                    out.push(format!(
                        "recurso no autorizado en 'pide {}': '{}'",
                        nombre, r
                    ));
                }
            }
        };

        if self.archivos {
            if !limite.archivos {
                violaciones.push("intento de escalar permiso 'pide archivos'".to_string());
            } else if !limite.archivos_libre {
                if self.archivos_libre {
                    violaciones.push(
                        "intento de ampliar 'pide archivos' a acceso sin restricciones".to_string(),
                    );
                } else {
                    let norm_ruta = |s: &str| {
                        let t = s.trim();
                        t.strip_prefix("./").unwrap_or(t).to_string()
                    };
                    for r in &self.rutas_archivos {
                        let (pol_hijo, ruta_hijo) = analizar_regla_archivo(r);
                        let rn = norm_ruta(ruta_hijo);
                        let autorizado = limite.rutas_archivos.iter().any(|o| {
                            let (pol_padre, ruta_padre) = analizar_regla_archivo(o);
                            let pol_ok = pol_padre == PoliticaSymlinks::SoloInternos
                                || pol_hijo == PoliticaSymlinks::Bloquear;
                            pol_ok && norm_ruta(ruta_padre) == rn
                        });
                        if !autorizado {
                            violaciones
                                .push(format!("recurso no autorizado en 'pide archivos': '{}'", r));
                        }
                    }
                }
            }
        }
        check_granular(
            "sistema",
            self.sistema,
            self.sistema_libre,
            &self.comandos_sistema,
            limite.sistema,
            limite.sistema_libre,
            &limite.comandos_sistema,
            false,
            &mut violaciones,
        );
        check_granular(
            "entorno",
            self.entorno,
            self.entorno_libre,
            &self.vars_entorno,
            limite.entorno,
            limite.entorno_libre,
            &limite.vars_entorno,
            false,
            &mut violaciones,
        );
        check_granular(
            "red",
            self.red,
            self.red_libre,
            &self.destinos_red,
            limite.red,
            limite.red_libre,
            &limite.destinos_red,
            true,
            &mut violaciones,
        );
        if self.red_vpn() && !limite.red_vpn() {
            violaciones.push(
                "intento de escalar permiso 'pide red \"vpn\"': el modo VPN/túnel requiere autorización explícita"
                    .to_string(),
            );
        }
        check_granular(
            "base_datos",
            self.base_datos,
            self.base_datos_libre,
            &self.rutas_base_datos,
            limite.base_datos,
            limite.base_datos_libre,
            &limite.rutas_base_datos,
            false,
            &mut violaciones,
        );

        if self.kernel {
            if !limite.kernel {
                violaciones.push("intento de escalar permiso 'pide kernel'".to_string());
            } else if !limite.kernel_libre {
                if self.kernel_libre {
                    violaciones.push(
                        "intento de ampliar 'pide kernel' a acceso sin restricciones".to_string(),
                    );
                } else {
                    for r in &self.rutas_kernel {
                        let rn = r.trim();
                        let autorizado = limite.rutas_kernel.iter().any(|o| {
                            let on = o.trim();
                            if on == "*" || on == "lux://*" || on == rn {
                                true
                            } else if let Some(pref) = on.strip_suffix('*') {
                                rn.starts_with(pref)
                            } else {
                                false
                            }
                        });
                        if !autorizado {
                            violaciones
                                .push(format!("recurso no autorizado en 'pide kernel': '{}'", r));
                        }
                    }
                }
            }
        }

        if self.luxnet {
            if !limite.luxnet {
                violaciones.push("intento de escalar permiso 'pide luxnet'".to_string());
            } else if !limite.luxnet_libre {
                if self.luxnet_libre {
                    violaciones.push(
                        "intento de ampliar 'pide luxnet' a acceso sin restricciones".to_string(),
                    );
                } else {
                    for r in &self.destinos_luxnet {
                        let rn = r.trim().to_ascii_lowercase();
                        let autorizado = limite.destinos_luxnet.iter().any(|o| {
                            let on = o.trim().to_ascii_lowercase();
                            if on == "*" || on == "lux://*" || on == rn {
                                true
                            } else if let Some(pref) = on.strip_suffix('*') {
                                rn.starts_with(pref)
                            } else {
                                false
                            }
                        });
                        if !autorizado {
                            violaciones
                                .push(format!("destino no autorizado en 'pide luxnet': '{}'", r));
                        }
                    }
                }
            }
        }

        if self.puente {
            if !limite.puente {
                violaciones.push("intento de escalar permiso 'pide puente'".to_string());
            } else if !limite.puente_libre {
                if self.puente_libre {
                    violaciones.push(
                        "intento de ampliar 'pide puente' a acceso sin restricciones".to_string(),
                    );
                } else {
                    for r in &self.runtimes_puente {
                        let rn = r.trim().to_ascii_lowercase();
                        let autorizado = limite.runtimes_puente.iter().any(|o| {
                            let on = o.trim().to_ascii_lowercase();
                            on == "*" || on == rn
                        });
                        if !autorizado {
                            violaciones
                                .push(format!("runtime no autorizado en 'pide puente': '{}'", r));
                        }
                    }
                }
            }
        }

        if self.docker {
            if !limite.docker {
                violaciones.push("intento de escalar permiso 'pide docker'".to_string());
            } else if !limite.docker_libre {
                if self.docker_libre {
                    violaciones.push(
                        "intento de ampliar 'pide docker' a acceso sin restricciones".to_string(),
                    );
                } else {
                    for img in &self.imagenes_docker {
                        let im_n = img.trim().to_ascii_lowercase();
                        let autorizado = limite.imagenes_docker.iter().any(|o| {
                            let on = o.trim().to_ascii_lowercase();
                            if on == "*" || on == im_n {
                                true
                            } else if let Some(pref) = on.strip_suffix('*') {
                                im_n.starts_with(pref)
                            } else if !on.contains(':') {
                                im_n.starts_with(&format!("{}:", on))
                            } else {
                                false
                            }
                        });
                        if !autorizado {
                            violaciones
                                .push(format!("imagen no autorizada en 'pide docker': '{}'", img));
                        }
                    }
                }
            }
        }

        if violaciones.is_empty() {
            Ok(())
        } else {
            Err(violaciones)
        }
    }

    pub fn usa_host_lux(&self) -> bool {
        self.archivos
            || self.sistema
            || self.entorno
            || self.tiempo
            || self.cronos
            || self.cripto
            || self.red
            || self.base_datos
            || self.estado
            || self.kernel
            || self.luxnet
            || self.puente
            || self.docker
    }

    pub fn agregar_kernel(&mut self, recurso: Option<&str>) {
        self.kernel = true;
        match recurso {
            None => {
                self.kernel_libre = true;
                self.rutas_kernel.clear();
            }
            Some(ruta) => {
                if !self.kernel_libre && !self.rutas_kernel.iter().any(|r| r == ruta) {
                    self.rutas_kernel.push(ruta.to_string());
                }
            }
        }
    }

    pub fn agregar_luxnet(&mut self, recurso: Option<&str>) {
        self.luxnet = true;
        match recurso {
            None => {
                self.luxnet_libre = true;
                self.destinos_luxnet.clear();
            }
            Some(dest) => {
                if !self.luxnet_libre && !self.destinos_luxnet.iter().any(|d| d == dest) {
                    self.destinos_luxnet.push(dest.to_string());
                }
            }
        }
    }

    pub fn agregar_puente(&mut self, recurso: Option<&str>) {
        self.puente = true;
        match recurso {
            None => {
                self.puente_libre = true;
                self.runtimes_puente.clear();
            }
            Some(rt) => {
                if !self.puente_libre && !self.runtimes_puente.iter().any(|r| r == rt) {
                    self.runtimes_puente.push(rt.to_string());
                }
            }
        }
    }

    pub fn agregar_docker(&mut self, recurso: Option<&str>) {
        self.docker = true;
        match recurso {
            None => {
                self.docker_libre = true;
                self.imagenes_docker.clear();
            }
            Some(img) => {
                if !self.docker_libre && !self.imagenes_docker.iter().any(|i| i == img) {
                    self.imagenes_docker.push(img.to_string());
                }
            }
        }
    }

    pub fn agregar_base_datos(&mut self, recurso: Option<&str>) {
        self.base_datos = true;
        match recurso {
            None => {
                self.base_datos_libre = true;
                self.rutas_base_datos.clear();
            }
            Some(ruta) => {
                if !self.base_datos_libre && !self.rutas_base_datos.iter().any(|r| r == ruta) {
                    self.rutas_base_datos.push(ruta.to_string());
                }
            }
        }
    }

    pub fn agregar_archivos(&mut self, recurso: Option<&str>) {
        self.archivos = true;
        match recurso {
            None => {
                self.archivos_libre = true;
                self.rutas_archivos.clear();
            }
            Some(ruta) => {
                if !self.archivos_libre && !self.rutas_archivos.iter().any(|r| r == ruta) {
                    self.rutas_archivos.push(ruta.to_string());
                }
            }
        }
    }

    pub fn agregar_sistema(&mut self, recurso: Option<&str>) {
        self.sistema = true;
        match recurso {
            None => {
                self.sistema_libre = true;
                self.comandos_sistema.clear();
            }
            Some(cmd) => {
                if !self.sistema_libre && !self.comandos_sistema.iter().any(|c| c == cmd) {
                    self.comandos_sistema.push(cmd.to_string());
                }
            }
        }
    }

    pub fn agregar_entorno(&mut self, recurso: Option<&str>) {
        self.entorno = true;
        match recurso {
            None => {
                self.entorno_libre = true;
                self.vars_entorno.clear();
            }
            Some(var) => {
                if !self.entorno_libre && !self.vars_entorno.iter().any(|v| v == var) {
                    self.vars_entorno.push(var.to_string());
                }
            }
        }
    }

    /// `pide red` sin destino = internet pública (equivale a `"*"`: bloquea direcciones internas).
    /// `pide red "vpn"` = modo VPN/túnel explícito (sin restricción, incluye direcciones internas);
    /// ese token sobrevive al orden de las declaraciones.
    pub fn agregar_red(&mut self, recurso: Option<&str>) {
        self.red = true;
        match recurso {
            None => {
                self.red_libre = true;
                self.destinos_red
                    .retain(|d| d.trim().eq_ignore_ascii_case("vpn"));
            }
            Some(dest) => {
                let es_vpn = dest.trim().eq_ignore_ascii_case("vpn");
                if (es_vpn || !self.red_libre) && !self.destinos_red.iter().any(|d| d == dest) {
                    self.destinos_red.push(dest.to_string());
                }
            }
        }
    }

    /// `true` si se pidió el modo VPN/túnel (`pide red "vpn"`).
    pub fn red_vpn(&self) -> bool {
        self.red
            && self
                .destinos_red
                .iter()
                .any(|d| d.trim().eq_ignore_ascii_case("vpn"))
    }

    pub fn serializar_permisos(&self) -> String {
        let mut lista = Vec::new();
        if self.consola {
            lista.push("consola".to_string());
        }
        if self.teclado {
            lista.push("teclado".to_string());
        }
        if self.archivos {
            if self.rutas_archivos.is_empty() {
                lista.push("archivos".to_string());
            } else {
                for r in &self.rutas_archivos {
                    lista.push(format!("archivos({})", r));
                }
            }
        }
        if self.sistema {
            if self.comandos_sistema.is_empty() {
                lista.push("sistema".to_string());
            } else {
                for c in &self.comandos_sistema {
                    lista.push(format!("sistema({})", c));
                }
            }
        }
        if self.entorno {
            if self.vars_entorno.is_empty() {
                lista.push("entorno".to_string());
            } else {
                for v in &self.vars_entorno {
                    lista.push(format!("entorno({})", v));
                }
            }
        }
        if self.base_datos {
            if self.rutas_base_datos.is_empty() {
                lista.push("base_datos".to_string());
            } else {
                for r in &self.rutas_base_datos {
                    lista.push(format!("base_datos({})", r));
                }
            }
        }
        if self.estado {
            lista.push("estado".to_string());
        }
        if self.kernel {
            if self.rutas_kernel.is_empty() {
                lista.push("kernel".to_string());
            } else {
                for r in &self.rutas_kernel {
                    lista.push(format!("kernel({})", r));
                }
            }
        }
        if self.luxnet {
            if self.destinos_luxnet.is_empty() {
                lista.push("luxnet".to_string());
            } else {
                for d in &self.destinos_luxnet {
                    lista.push(format!("luxnet({})", d));
                }
            }
        }
        if self.puente {
            if self.runtimes_puente.is_empty() {
                lista.push("puente".to_string());
            } else {
                for r in &self.runtimes_puente {
                    lista.push(format!("puente({})", r));
                }
            }
        }
        if self.docker {
            if self.imagenes_docker.is_empty() {
                lista.push("docker".to_string());
            } else {
                for img in &self.imagenes_docker {
                    lista.push(format!("docker({})", img));
                }
            }
        }
        if self.tiempo {
            lista.push("tiempo".to_string());
        }
        if self.cronos {
            lista.push("cronos".to_string());
        }
        if self.cripto {
            lista.push("cripto".to_string());
        }
        if self.red {
            if self.destinos_red.is_empty() {
                lista.push("red".to_string());
            } else {
                for d in &self.destinos_red {
                    lista.push(format!("red({})", d));
                }
            }
        }
        if lista.is_empty() {
            "ninguno (caja cerrada pura)".to_string()
        } else {
            lista.join(",")
        }
    }

    pub fn desde_permisos(permisos: Option<&str>) -> Self {
        let mut c = Self::default();
        if let Some(p) = permisos {
            for item in p.split(',') {
                let it = item.trim();
                if it == "consola" {
                    c.consola = true;
                } else if it == "teclado" {
                    c.teclado = true;
                } else if it == "archivos" {
                    c.agregar_archivos(None);
                } else if let Some(ruta) = it
                    .strip_prefix("archivos(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_archivos(Some(ruta));
                } else if it == "sistema" {
                    c.agregar_sistema(None);
                } else if let Some(cmd) = it
                    .strip_prefix("sistema(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_sistema(Some(cmd));
                } else if it == "entorno" {
                    c.agregar_entorno(None);
                } else if let Some(var) = it
                    .strip_prefix("entorno(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_entorno(Some(var));
                } else if it == "tiempo" {
                    c.tiempo = true;
                } else if it == "cronos" {
                    c.cronos = true;
                } else if it == "cripto" {
                    c.cripto = true;
                } else if it == "red" {
                    c.agregar_red(None);
                } else if let Some(dest) = it.strip_prefix("red(").and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_red(Some(dest));
                } else if it == "base_datos" {
                    c.agregar_base_datos(None);
                } else if let Some(ruta) = it
                    .strip_prefix("base_datos(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_base_datos(Some(ruta));
                } else if it == "estado" {
                    c.estado = true;
                } else if it == "kernel" {
                    c.agregar_kernel(None);
                } else if let Some(ruta) =
                    it.strip_prefix("kernel(").and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_kernel(Some(ruta));
                } else if it == "luxnet" {
                    c.agregar_luxnet(None);
                } else if let Some(dest) =
                    it.strip_prefix("luxnet(").and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_luxnet(Some(dest));
                } else if it == "puente" {
                    c.agregar_puente(None);
                } else if let Some(rt) =
                    it.strip_prefix("puente(").and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_puente(Some(rt));
                } else if it == "docker" {
                    c.agregar_docker(None);
                } else if let Some(img) =
                    it.strip_prefix("docker(").and_then(|s| s.strip_suffix(')'))
                {
                    c.agregar_docker(Some(img));
                }
            }
        }
        c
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
pub struct MetodoEstructura {
    pub nombre: String,
    pub parametros: Vec<Parametro>,
    pub tipo_retorno: Option<Tipo>,
    pub cuerpo: Vec<Sentencia>,
    pub linea: usize,
}

pub fn nombre_interno_metodo(estructura: &str, metodo: &str) -> String {
    format!("{}::{}", estructura, metodo)
}

#[derive(Debug, Clone)]
pub enum Sentencia {
    Pide {
        capacidad: String,
        recurso: Option<String>,
        linea: usize,
    },
    Importar {
        ruta: String,
        alias: Option<String>,
        linea: usize,
    },
    Estructura {
        nombre: String,
        campos: Vec<Parametro>,
        metodos: Vec<MetodoEstructura>,
        linea: usize,
    },
    Declaracion {
        nombre: String,
        tipo: Option<Tipo>,
        valor: Expr,
        inmutable: bool,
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
    Coincidir {
        valor: Expr,
        ramas: Vec<(Vec<Expr>, Vec<Sentencia>)>,
        defecto: Option<Vec<Sentencia>>,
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
        inclusivo: bool,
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
pub enum SegmentoTexto {
    Literal(String),
    Expresion(Expr),
}

#[derive(Debug, Clone)]
pub enum Expr {
    Entero(i64, usize),
    Decimal(f64, usize),
    Booleano(bool, usize),
    Texto(String, usize),
    TextoInterpolado(Vec<SegmentoTexto>, usize),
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
    LlamadaMetodo {
        objetivo: Box<Expr>,
        metodo: String,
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
            | Expr::TextoInterpolado(_, l)
            | Expr::Variable(_, l)
            | Expr::Lista(_, l)
            | Expr::Mapa(_, l)
            | Expr::CrearEstructura { linea: l, .. }
            | Expr::Indice { linea: l, .. }
            | Expr::Campo { linea: l, .. }
            | Expr::Binaria { linea: l, .. }
            | Expr::Unaria { linea: l, .. }
            | Expr::Llamada { linea: l, .. }
            | Expr::LlamadaMetodo { linea: l, .. } => *l,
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

#[cfg(test)]
mod tests {
    use super::Capacidades;

    #[test]
    fn herencia_permisos_archivos_con_enlaces() {
        let mut padre_enlaces = Capacidades::default();
        padre_enlaces.agregar_archivos(Some("enlaces:./dir"));

        let mut padre_estricto = Capacidades::default();
        padre_estricto.agregar_archivos(Some("./dir"));

        let mut hijo_enlaces = Capacidades::default();
        hijo_enlaces.agregar_archivos(Some("enlaces:./dir"));

        let mut hijo_estricto = Capacidades::default();
        hijo_estricto.agregar_archivos(Some("./dir"));

        let mut hijo_otro = Capacidades::default();
        hijo_otro.agregar_archivos(Some("enlaces:./otro"));

        // Degradar de "enlaces:./dir" a "./dir" permitido
        assert!(hijo_estricto.es_subconjunto_de(&padre_enlaces).is_ok());
        // Igualdad con "enlaces:./dir" permitida
        assert!(hijo_enlaces.es_subconjunto_de(&padre_enlaces).is_ok());
        // Escalar de "./dir" a "enlaces:./dir" bloqueado
        assert!(hijo_enlaces.es_subconjunto_de(&padre_estricto).is_err());
        // Otra ruta sigue bloqueada
        assert!(hijo_otro.es_subconjunto_de(&padre_enlaces).is_err());

        // Serialización y reconstrucción preserva el prefijo
        let ser = padre_enlaces.serializar_permisos();
        assert_eq!(ser, "archivos(enlaces:./dir)");
        assert_eq!(Capacidades::desde_permisos(Some(&ser)), padre_enlaces);
    }
}
