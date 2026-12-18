use crate::ast::Capacidades;
use crate::ejecutor::LimitesEjecucion;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_LATIDO_TTL_MS: u64 = 15_000;
pub const DEFAULT_ESPERA_DEPENDENCIA_MS: u64 = 15_000;

pub const CAPACIDADES_VALIDAS: &[&str] = &[
    "consola",
    "teclado",
    "tiempo",
    "cripto",
    "archivos",
    "base_datos",
    "estado",
    "kernel",
    "luxnet",
    "puente",
    "docker",
    "sistema",
    "entorno",
    "red",
    // Autorización explícita del modo VPN/túnel (`pide red "vpn"`); `red` por sí sola no la concede.
    "vpn",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BovedaManifiesto {
    pub blindar: Option<bool>,
    pub llave_archivo: Option<String>,
    pub llave_env: Option<String>,
    pub frase_env: Option<String>,
    pub llave_remota: Option<String>,
    pub servidor_boveda_pub: Option<String>,
    pub identidad_nodo: Option<String>,
    pub relay_boveda: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProyectoManifiesto {
    pub nombre: String,
    pub version: String,
    pub entrada: String,
    pub salida: String,
    pub env_archivo: Option<String>,
    pub target: crate::codegen::TargetCompilacion,
    pub boveda: BovedaManifiesto,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LimitesManifiesto {
    pub max_memoria_mb: Option<usize>,
    pub max_combustible: Option<u64>,
}

impl LimitesManifiesto {
    pub fn aplicar_a(&self, mut base: LimitesEjecucion) -> LimitesEjecucion {
        if let Some(mb) = self.max_memoria_mb {
            if mb > 0 {
                base.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
            }
        }
        if let Some(comb) = self.max_combustible {
            if comb > 0 {
                base.max_combustible = comb;
            }
        }
        base
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeguridadManifiesto {
    pub permisos_permitidos: Option<Vec<String>>,
    pub permisos_bloqueados: Option<Vec<String>>,
    pub firmar: bool,
    pub clave_firma: Option<String>,
    pub autor_firma: Option<String>,
    pub requerir_sello: bool,
    pub boveda: BovedaManifiesto,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PerfilManifiesto {
    pub entrada: Option<String>,
    pub salida: Option<String>,
    pub env_archivo: Option<String>,
    pub target: Option<crate::codegen::TargetCompilacion>,
    pub limites: LimitesManifiesto,
    pub permisos_permitidos: Option<Vec<String>>,
    pub permisos_bloqueados: Option<Vec<String>>,
    pub boveda: BovedaManifiesto,
    pub entorno: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoliticaReinicioServicio {
    Siempre,
    EnFallo,
    Nunca,
}

impl PoliticaReinicioServicio {
    pub fn desde_str(s: &str) -> Result<Self, String> {
        match s.trim() {
            "siempre" => Ok(Self::Siempre),
            "en_fallo" => Ok(Self::EnFallo),
            "nunca" => Ok(Self::Nunca),
            otro => Err(format!(
                "Valor inválido para 'reiniciar': '{}' (valores válidos: \"siempre\", \"en_fallo\", \"nunca\")",
                otro
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServicioManifiesto {
    pub nombre: String,
    pub entrada: String,
    pub salida: Option<String>,
    pub perfil: Option<String>,
    pub reiniciar: Option<PoliticaReinicioServicio>,
    pub salud_url: Option<String>,
    pub salud_tcp: Option<String>,
    pub salud_latido: Option<String>,
    pub latido_ttl_ms: Option<u64>,
    pub depende_de: Vec<String>,
    pub espera_dependencia_ms: Option<u64>,
    pub intervalo_ms: Option<u64>,
    pub gracia_inicio_ms: Option<u64>,
    pub env_archivo: Option<String>,
    pub boveda: BovedaManifiesto,
    pub permisos_permitidos: Option<Vec<String>>,
    pub permisos_bloqueados: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependenciaManifiesto {
    pub alias: String,
    pub ruta: Option<String>,
    pub url: Option<String>,
    pub sha256: Option<String>,
    pub permisos: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependenciaResuelta {
    pub alias: String,
    pub archivo_local: PathBuf,
    pub raiz_proyecto: PathBuf,
    pub url: Option<String>,
    pub sha256: Option<String>,
    pub permisos: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifiestoLux {
    pub proyecto: ProyectoManifiesto,
    pub construccion: BovedaManifiesto,
    pub construccion_target: Option<crate::codegen::TargetCompilacion>,
    pub limites: LimitesManifiesto,
    pub seguridad: SeguridadManifiesto,
    pub entorno: BTreeMap<String, String>,
    pub perfiles: BTreeMap<String, PerfilManifiesto>,
    pub servicios: Vec<ServicioManifiesto>,
    pub orden_arranque_servicios: Vec<String>,
    pub dependencias: BTreeMap<String, DependenciaManifiesto>,
}

/// Valida que una dirección TCP tenga formato `host:puerto` válido (IPv4/hostname o `[ipv6]:puerto`, puerto 1..=65535).
pub fn validar_host_puerto_tcp(dir: &str) -> Result<(String, u16), String> {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return Err("salud_tcp no puede estar vacío".to_string());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "salud_tcp inválido '{}': no debe contener espacios ni caracteres de control",
            dir
        ));
    }
    if trimmed.contains("://") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(format!(
            "salud_tcp inválido '{}': debe tener formato 'host:puerto' sin esquema ni ruta",
            dir
        ));
    }

    let (host, puerto_str) = if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((h, cola)) = rest.split_once(']') else {
            return Err(format!("Host IPv6 malformado en salud_tcp '{}'", dir));
        };
        let Some(p_str) = cola.strip_prefix(':') else {
            return Err(format!(
                "salud_tcp inválido '{}': falta ':puerto' tras host IPv6",
                dir
            ));
        };
        if h.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(format!(
                "Dirección IPv6 inválida '{}' en salud_tcp '{}'",
                h, dir
            ));
        }
        (h.to_string(), p_str)
    } else {
        let Some((h, p_str)) = trimmed.rsplit_once(':') else {
            return Err(format!(
                "salud_tcp inválido '{}': debe tener formato 'host:puerto'",
                dir
            ));
        };
        if h.is_empty() {
            return Err(format!("Falta host en salud_tcp '{}'", dir));
        }
        if h.contains(':')
            || h.contains('[')
            || h.contains(']')
            || h.contains('@')
            || h.contains('?')
            || h.contains('#')
        {
            return Err(format!(
                "Host inválido '{}' en salud_tcp '{}' (usa [ipv6]:puerto para IPv6)",
                h, dir
            ));
        }
        (h.to_string(), p_str)
    };

    if puerto_str.is_empty() || !puerto_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "Puerto inválido '{}' en salud_tcp '{}'",
            puerto_str, dir
        ));
    }
    let puerto: u16 = puerto_str.parse().map_err(|_| {
        format!(
            "Puerto fuera de rango '{}' en salud_tcp '{}'",
            puerto_str, dir
        )
    })?;
    if puerto == 0 {
        return Err(format!("Puerto inválido 0 en salud_tcp '{}'", dir));
    }

    Ok((host, puerto))
}

fn validar_config_salud_servicio(srv: &ServicioManifiesto, etiqueta: &str) -> Result<(), String> {
    let mecanismos = usize::from(srv.salud_url.is_some())
        + usize::from(srv.salud_tcp.is_some())
        + usize::from(srv.salud_latido.is_some());
    if mecanismos > 1 {
        return Err(format!(
            "En {}: solo se puede definir un mecanismo de salud ('salud_url', 'salud_tcp' o 'salud_latido' son mutuamente excluyentes)",
            etiqueta
        ));
    }
    if let Some(ref url) = srv.salud_url {
        if url.trim().is_empty() {
            return Err(format!("En {}: 'salud_url' no puede estar vacío", etiqueta));
        }
    }
    if let Some(ref tcp) = srv.salud_tcp {
        validar_host_puerto_tcp(tcp).map_err(|e| format!("En {}: {}", etiqueta, e))?;
    }
    if let Some(ref latido) = srv.salud_latido {
        if latido.trim().is_empty() || latido.contains('\0') {
            return Err(format!(
                "En {}: 'salud_latido' no puede estar vacío ni contener caracteres nulos",
                etiqueta
            ));
        }
    }
    if srv.latido_ttl_ms == Some(0) {
        return Err(format!(
            "En {}: 'latido_ttl_ms' debe ser mayor que 0",
            etiqueta
        ));
    }
    Ok(())
}

/// Valida dependencias (`depende_de`) y configuración de salud de los servicios,
/// devolviendo el orden de arranque topológico determinista.
pub fn orden_arranque_servicios(servicios: &[ServicioManifiesto]) -> Result<Vec<String>, String> {
    let n = servicios.len();
    let mut indice_por_nombre: BTreeMap<&str, usize> = BTreeMap::new();
    for (idx, srv) in servicios.iter().enumerate() {
        let etiqueta = format!("servicio '{}'", srv.nombre);
        if srv.nombre.trim().is_empty() {
            return Err(format!(
                "El nombre del servicio #{} no puede estar vacío",
                idx + 1
            ));
        }
        if indice_por_nombre.insert(srv.nombre.as_str(), idx).is_some() {
            return Err(format!(
                "Nombre de servicio duplicado '{}' en el manifiesto",
                srv.nombre
            ));
        }
        validar_config_salud_servicio(srv, &etiqueta)?;
    }

    let mut dependientes: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut prereqs: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut grado_entrada: Vec<usize> = vec![0; n];

    for (idx, srv) in servicios.iter().enumerate() {
        let mut deps_vistas = BTreeSet::new();
        for dep in &srv.depende_de {
            if dep.trim().is_empty() {
                return Err(format!(
                    "El servicio '{}' contiene una dependencia vacía en 'depende_de'",
                    srv.nombre
                ));
            }
            if dep == &srv.nombre {
                return Err(format!(
                    "Auto-dependencia detectada en servicio '{}': no puede depender de sí mismo en 'depende_de'",
                    srv.nombre
                ));
            }
            let Some(&dep_idx) = indice_por_nombre.get(dep.as_str()) else {
                return Err(format!(
                    "El servicio '{}' depende de '{}', que no existe en [[servicio]]",
                    srv.nombre, dep
                ));
            };
            if deps_vistas.insert(dep_idx) {
                dependientes[dep_idx].push(idx);
                prereqs[idx].push(dep_idx);
                grado_entrada[idx] += 1;
            }
        }
    }

    let mut listos: BTreeSet<usize> = BTreeSet::new();
    for (idx, &deg) in grado_entrada.iter().enumerate() {
        if deg == 0 {
            listos.insert(idx);
        }
    }

    let mut orden_indices = Vec::with_capacity(n);
    let mut resuelto = vec![false; n];
    while let Some(&u) = listos.iter().next() {
        listos.remove(&u);
        resuelto[u] = true;
        orden_indices.push(u);
        for &v in &dependientes[u] {
            grado_entrada[v] -= 1;
            if grado_entrada[v] == 0 {
                listos.insert(v);
            }
        }
    }

    if orden_indices.len() < n {
        // Reconstruir un ciclo determinista entre los nodos no resueltos
        let inicio = (0..n).find(|&i| !resuelto[i]).unwrap_or(0);
        let mut ruta: Vec<usize> = Vec::new();
        let mut actual = inicio;
        let ciclo_nombres: Vec<String> = loop {
            if let Some(pos) = ruta.iter().position(|&x| x == actual) {
                let mut nombres: Vec<String> = ruta[pos..]
                    .iter()
                    .map(|&i| servicios[i].nombre.clone())
                    .collect();
                nombres.push(servicios[actual].nombre.clone());
                break nombres;
            }
            ruta.push(actual);
            if let Some(&sig) = prereqs[actual].iter().find(|&&p| !resuelto[p]) {
                actual = sig;
            } else {
                let mut nombres: Vec<String> =
                    ruta.iter().map(|&i| servicios[i].nombre.clone()).collect();
                nombres.push(servicios[inicio].nombre.clone());
                break nombres;
            }
        };
        return Err(format!(
            "Ciclo detectado en dependencias de servicios ('depende_de'): {}",
            ciclo_nombres.join(" -> ")
        ));
    }

    Ok(orden_indices
        .into_iter()
        .map(|i| servicios[i].nombre.clone())
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigResueltaProyecto {
    pub raiz_proyecto: PathBuf,
    pub ruta_manifiesto: PathBuf,
    pub nombre: String,
    pub version: String,
    pub perfil_activo: Option<String>,
    pub entrada: PathBuf,
    pub salida: PathBuf,
    pub env_archivo: Option<PathBuf>,
    pub target: crate::codegen::TargetCompilacion,
    pub limites: LimitesManifiesto,
    pub permisos_permitidos: Option<Vec<String>>,
    pub permisos_bloqueados: Option<Vec<String>>,
    pub firmar: bool,
    pub clave_firma: Option<PathBuf>,
    pub autor_firma: Option<String>,
    pub requerir_sello: bool,
    pub blindar: bool,
    pub llave_archivo: Option<PathBuf>,
    pub llave_env: Option<String>,
    pub frase_env: Option<String>,
    pub llave_remota: Option<String>,
    pub servidor_boveda_pub: Option<String>,
    pub identidad_nodo: Option<PathBuf>,
    pub relay_boveda: Option<String>,
    pub entorno: BTreeMap<String, String>,
    pub dependencias: BTreeMap<String, DependenciaResuelta>,
}

#[derive(Debug, Clone)]
enum ValorToml {
    Cadena(String),
    Entero(i64),
    Booleano(#[allow(dead_code)] bool),
    Arreglo(Vec<(ValorToml, usize)>),
}

impl ValorToml {
    fn tipo_nombre(&self) -> &'static str {
        match self {
            ValorToml::Cadena(_) => "cadena",
            ValorToml::Entero(_) => "entero",
            ValorToml::Booleano(_) => "booleano",
            ValorToml::Arreglo(_) => "arreglo",
        }
    }
}

#[derive(Debug, Clone)]
struct EntradaToml {
    valor: ValorToml,
    linea: usize,
}

type TablaToml = BTreeMap<String, EntradaToml>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum SeccionActiva {
    Proyecto,
    Construccion,
    Limites,
    Seguridad,
    Entorno,
    Perfil(String),
    PerfilLimites(String),
    PerfilEntorno(String),
    Dependencia(String),
    Servicio(usize),
}

impl SeccionActiva {
    fn etiqueta(&self) -> String {
        match self {
            SeccionActiva::Proyecto => "[proyecto]".to_string(),
            SeccionActiva::Construccion => "[construccion]".to_string(),
            SeccionActiva::Limites => "[limites]".to_string(),
            SeccionActiva::Seguridad => "[seguridad]".to_string(),
            SeccionActiva::Entorno => "[entorno]".to_string(),
            SeccionActiva::Perfil(n) => format!("[perfil.{}]", n),
            SeccionActiva::PerfilLimites(n) => format!("[perfil.{}.limites]", n),
            SeccionActiva::PerfilEntorno(n) => format!("[perfil.{}.entorno]", n),
            SeccionActiva::Dependencia(a) => format!("[dependencias.{}]", a),
            SeccionActiva::Servicio(i) => format!("[[servicio]] #{}", i + 1),
        }
    }
}

fn es_alias_dependencia_valido(alias: &str) -> bool {
    !alias.is_empty()
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parsear_tabla_dependencias(
    tablas: BTreeMap<String, TablaToml>,
) -> Result<BTreeMap<String, DependenciaManifiesto>, String> {
    let mut deps = BTreeMap::new();
    for (alias, tabla) in tablas {
        let sec_label = format!("[dependencias.{}]", alias);
        let mut ruta: Option<String> = None;
        let mut url: Option<String> = None;
        let mut sha256: Option<String> = None;
        let mut permisos: Option<Vec<String>> = None;

        for (k, ent) in &tabla {
            match k.as_str() {
                "ruta" => ruta = Some(as_cadena_no_vacia(ent, k)?),
                "url" => {
                    let u = as_cadena_no_vacia(ent, k)?;
                    if u.chars().any(|c| c.is_control() || c.is_whitespace())
                        || (!u.starts_with("https://") && !u.starts_with("http://"))
                    {
                        return Err(format!(
                            "Línea {}: 'url' inválida '{}' en {} (debe comenzar con 'https://' o 'http://' sin espacios)",
                            ent.linea, u, sec_label
                        ));
                    }
                    url = Some(u);
                }
                "sha256" => {
                    let raw = as_cadena_no_vacia(ent, k)?;
                    let hex = raw.trim().to_ascii_lowercase();
                    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(format!(
                            "Línea {}: 'sha256' inválido '{}' en {} (se requieren 64 dígitos hexadecimales)",
                            ent.linea, raw, sec_label
                        ));
                    }
                    sha256 = Some(hex);
                }
                "permisos" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    permisos = Some(lista);
                }
                otro => {
                    return Err(format!(
                        "Línea {}: clave desconocida '{}' en {}",
                        ent.linea, otro, sec_label
                    ));
                }
            }
        }

        match (&ruta, &url) {
            (None, None) => {
                return Err(format!(
                    "Falta el origen en {}: especifica exactamente 'ruta' o 'url'",
                    sec_label
                ));
            }
            (Some(_), Some(_)) => {
                return Err(format!(
                    "Configuración ambigua en {}: no puedes especificar 'ruta' y 'url' a la vez",
                    sec_label
                ));
            }
            (None, Some(_)) if sha256.is_none() => {
                return Err(format!(
                    "La dependencia remota {} con 'url' requiere el campo obligatorio 'sha256'",
                    sec_label
                ));
            }
            _ => {}
        }

        deps.insert(
            alias.clone(),
            DependenciaManifiesto {
                alias,
                ruta,
                url,
                sha256,
                permisos: permisos.unwrap_or_default(),
            },
        );
    }
    Ok(deps)
}

struct CursorToml<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    linea: usize,
}

impl<'a> CursorToml<'a> {
    fn nuevo(src: &'a str) -> Self {
        let limpio = src.strip_prefix('\u{FEFF}').unwrap_or(src);
        Self {
            src: limpio,
            bytes: limpio.as_bytes(),
            pos: 0,
            linea: 1,
        }
    }

    fn fin(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn avanzar_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        if ch == '\n' {
            self.linea += 1;
        }
        Some(ch)
    }

    fn saltar_espacios_horizontales(&mut self) {
        while let Some(b) = self.peek_byte() {
            if b == b' ' || b == b'\t' || b == b'\r' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn saltar_comentario_hasta_fin_linea(&mut self) {
        if self.peek_byte() == Some(b'#') {
            while let Some(b) = self.peek_byte() {
                if b == b'\n' {
                    break;
                }
                self.pos += 1;
            }
        }
    }

    fn saltar_espacios_y_comentarios_multilinea(&mut self) {
        loop {
            self.saltar_espacios_horizontales();
            if self.peek_byte() == Some(b'#') {
                self.saltar_comentario_hasta_fin_linea();
            }
            if self.peek_byte() == Some(b'\n') {
                self.avanzar_char();
                continue;
            }
            break;
        }
    }

    fn consumir_fin_de_linea(&mut self, contexto: &str) -> Result<(), String> {
        self.saltar_espacios_horizontales();
        if self.peek_byte() == Some(b'#') {
            self.saltar_comentario_hasta_fin_linea();
        }
        match self.peek_byte() {
            None => Ok(()),
            Some(b'\n') => {
                self.avanzar_char();
                Ok(())
            }
            Some(_) => {
                let resto: String = self.src[self.pos..].chars().take(24).collect();
                Err(format!(
                    "Línea {}: contenido inesperado '{}' {}",
                    self.linea,
                    resto.trim_end(),
                    contexto
                ))
            }
        }
    }

    fn parsear_cadena_basica(&mut self) -> Result<String, String> {
        let linea_inicio = self.linea;
        if self.avanzar_char() != Some('"') {
            return Err(format!("Línea {}: se esperaba '\"'", linea_inicio));
        }
        let mut out = String::new();
        while let Some(ch) = self.avanzar_char() {
            match ch {
                '"' => return Ok(out),
                '\n' | '\r' => {
                    return Err(format!(
                        "Línea {}: cadena '\"...\"' sin cerrar antes del salto de línea",
                        linea_inicio
                    ));
                }
                '\\' => match self.avanzar_char() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(otro) => {
                        return Err(format!(
                            "Línea {}: secuencia de escape inválida '\\{}'",
                            self.linea, otro
                        ));
                    }
                    None => {
                        return Err(format!(
                            "Línea {}: cadena '\"...\"' sin cerrar tras '\\'",
                            linea_inicio
                        ));
                    }
                },
                c => out.push(c),
            }
        }
        Err(format!(
            "Línea {}: cadena '\"...\"' sin cerrar",
            linea_inicio
        ))
    }

    fn parsear_cadena_literal(&mut self) -> Result<String, String> {
        let linea_inicio = self.linea;
        if self.avanzar_char() != Some('\'') {
            return Err(format!("Línea {}: se esperaba '''", linea_inicio));
        }
        let mut out = String::new();
        while let Some(ch) = self.avanzar_char() {
            match ch {
                '\'' => return Ok(out),
                '\n' | '\r' => {
                    return Err(format!(
                        "Línea {}: cadena literal ''...' sin cerrar antes del salto de línea",
                        linea_inicio
                    ));
                }
                c => out.push(c),
            }
        }
        Err(format!(
            "Línea {}: cadena literal ''...' sin cerrar",
            linea_inicio
        ))
    }

    fn parsear_clave_o_segmento(&mut self) -> Result<String, String> {
        let linea_inicio = self.linea;
        match self.peek_byte() {
            Some(b'"') => {
                let s = self.parsear_cadena_basica()?;
                if s.is_empty() {
                    return Err(format!("Línea {}: clave vacía no permitida", linea_inicio));
                }
                Ok(s)
            }
            Some(b'\'') => {
                let s = self.parsear_cadena_literal()?;
                if s.is_empty() {
                    return Err(format!("Línea {}: clave vacía no permitida", linea_inicio));
                }
                Ok(s)
            }
            _ => {
                let inicio = self.pos;
                while let Some(b) = self.peek_byte() {
                    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let clave = &self.src[inicio..self.pos];
                if clave.is_empty() {
                    return Err(format!(
                        "Línea {}: se esperaba una clave válida",
                        linea_inicio
                    ));
                }
                Ok(clave.to_string())
            }
        }
    }

    fn parsear_encabezado(&mut self) -> Result<(bool, Vec<String>, usize), String> {
        let linea_inicio = self.linea;
        self.pos += 1; // '['
        let es_arreglo = if self.peek_byte() == Some(b'[') {
            self.pos += 1;
            true
        } else {
            false
        };

        self.saltar_espacios_horizontales();
        let mut segmentos = Vec::new();
        loop {
            let seg = self.parsear_clave_o_segmento()?;
            segmentos.push(seg);
            self.saltar_espacios_horizontales();
            if self.peek_byte() == Some(b'.') {
                self.pos += 1;
                self.saltar_espacios_horizontales();
                continue;
            }
            break;
        }

        if es_arreglo {
            if !self.src[self.pos..].starts_with("]]") {
                return Err(format!(
                    "Línea {}: encabezado de arreglo de tablas sin cerrar con ']]'",
                    linea_inicio
                ));
            }
            self.pos += 2;
        } else {
            if self.peek_byte() != Some(b']') {
                return Err(format!(
                    "Línea {}: encabezado de tabla sin cerrar con ']'",
                    linea_inicio
                ));
            }
            self.pos += 1;
        }

        self.consumir_fin_de_linea("tras encabezado de sección")?;
        Ok((es_arreglo, segmentos, linea_inicio))
    }

    fn parsear_valor(&mut self) -> Result<(ValorToml, usize), String> {
        let linea_inicio = self.linea;
        match self.peek_byte() {
            Some(b'"') => Ok((
                ValorToml::Cadena(self.parsear_cadena_basica()?),
                linea_inicio,
            )),
            Some(b'\'') => Ok((
                ValorToml::Cadena(self.parsear_cadena_literal()?),
                linea_inicio,
            )),
            Some(b'[') => Ok((self.parsear_arreglo()?, linea_inicio)),
            Some(b't') if self.src[self.pos..].starts_with("true") => {
                let despues = self.bytes.get(self.pos + 4).copied();
                if es_delimitador_valor(despues) {
                    self.pos += 4;
                    Ok((ValorToml::Booleano(true), linea_inicio))
                } else {
                    self.error_valor_invalido(linea_inicio)
                }
            }
            Some(b'f') if self.src[self.pos..].starts_with("false") => {
                let despues = self.bytes.get(self.pos + 5).copied();
                if es_delimitador_valor(despues) {
                    self.pos += 5;
                    Ok((ValorToml::Booleano(false), linea_inicio))
                } else {
                    self.error_valor_invalido(linea_inicio)
                }
            }
            Some(b'+' | b'-' | b'0'..=b'9') => {
                let n = self.parsear_entero(linea_inicio)?;
                Ok((ValorToml::Entero(n), linea_inicio))
            }
            Some(_) => self.error_valor_invalido(linea_inicio),
            None => Err(format!(
                "Línea {}: falta el valor después de '='",
                linea_inicio
            )),
        }
    }

    fn error_valor_invalido(&self, linea: usize) -> Result<(ValorToml, usize), String> {
        let token: String = self.src[self.pos..]
            .chars()
            .take_while(|c| !matches!(c, ' ' | '\t' | '\r' | '\n' | '#' | ',' | ']'))
            .collect();
        Err(format!("Línea {}: valor TOML inválido '{}'", linea, token))
    }

    fn parsear_entero(&mut self, linea: usize) -> Result<i64, String> {
        let inicio = self.pos;
        while let Some(b) = self.peek_byte() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'#' | b',' | b']') {
                break;
            }
            self.pos += 1;
        }
        let raw = &self.src[inicio..self.pos];
        let (signo, cuerpo) = if let Some(rest) = raw.strip_prefix('-') {
            (-1i64, rest)
        } else if let Some(rest) = raw.strip_prefix('+') {
            (1i64, rest)
        } else {
            (1i64, raw)
        };

        if cuerpo.is_empty()
            || cuerpo.starts_with('_')
            || cuerpo.ends_with('_')
            || cuerpo.contains("__")
            || !cuerpo.bytes().all(|b| b.is_ascii_digit() || b == b'_')
        {
            return Err(format!("Línea {}: entero TOML inválido '{}'", linea, raw));
        }

        let limpio: String = cuerpo.chars().filter(|&c| c != '_').collect();
        if signo < 0 {
            let con_signo = format!("-{}", limpio);
            con_signo
                .parse::<i64>()
                .map_err(|_| format!("Línea {}: entero fuera de rango '{}'", linea, raw))
        } else {
            limpio
                .parse::<i64>()
                .map_err(|_| format!("Línea {}: entero fuera de rango '{}'", linea, raw))
        }
    }

    fn parsear_arreglo(&mut self) -> Result<ValorToml, String> {
        let linea_inicio = self.linea;
        self.pos += 1; // '['
        let mut items = Vec::new();
        loop {
            self.saltar_espacios_y_comentarios_multilinea();
            if self.fin() {
                return Err(format!("Línea {}: arreglo '[' sin cerrar", linea_inicio));
            }
            if self.peek_byte() == Some(b']') {
                self.pos += 1;
                return Ok(ValorToml::Arreglo(items));
            }

            let val = self.parsear_valor()?;
            items.push(val);

            self.saltar_espacios_y_comentarios_multilinea();
            match self.peek_byte() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(ValorToml::Arreglo(items));
                }
                None => {
                    return Err(format!("Línea {}: arreglo '[' sin cerrar", linea_inicio));
                }
                Some(otro) => {
                    return Err(format!(
                        "Línea {}: se esperaba ',' o ']' en el arreglo, se encontró '{}'",
                        self.linea, otro as char
                    ));
                }
            }
        }
    }
}

fn es_delimitador_valor(b: Option<u8>) -> bool {
    matches!(
        b,
        None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'#' | b',' | b']')
    )
}

pub fn es_nombre_var_valido(nombre: &str) -> bool {
    let mut chars = nombre.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn insertar_clave_unica(
    tabla: &mut TablaToml,
    clave: String,
    entrada: EntradaToml,
    seccion: &str,
) -> Result<(), String> {
    if tabla.contains_key(&clave) {
        return Err(format!(
            "Línea {}: clave duplicada '{}' en {}",
            entrada.linea, clave, seccion
        ));
    }
    tabla.insert(clave, entrada);
    Ok(())
}

fn as_cadena<'a>(ent: &'a EntradaToml, clave: &str) -> Result<&'a str, String> {
    match &ent.valor {
        ValorToml::Cadena(s) => Ok(s.as_str()),
        otro => Err(format!(
            "Línea {}: '{}' debe ser una cadena de texto, se recibió {}",
            ent.linea,
            clave,
            otro.tipo_nombre()
        )),
    }
}

fn as_cadena_no_vacia(ent: &EntradaToml, clave: &str) -> Result<String, String> {
    let s = as_cadena(ent, clave)?;
    if s.trim().is_empty() {
        return Err(format!(
            "Línea {}: '{}' no puede estar vacío",
            ent.linea, clave
        ));
    }
    Ok(s.to_string())
}

fn as_u64(ent: &EntradaToml, clave: &str) -> Result<u64, String> {
    match ent.valor {
        ValorToml::Entero(n) if n >= 0 => Ok(n as u64),
        ValorToml::Entero(n) => Err(format!(
            "Línea {}: '{}' no puede ser negativo ({})",
            ent.linea, clave, n
        )),
        ref otro => Err(format!(
            "Línea {}: '{}' debe ser un entero no negativo, se recibió {}",
            ent.linea,
            clave,
            otro.tipo_nombre()
        )),
    }
}

fn as_usize(ent: &EntradaToml, clave: &str) -> Result<usize, String> {
    let v = as_u64(ent, clave)?;
    usize::try_from(v).map_err(|_| {
        format!(
            "Línea {}: valor demasiado grande para '{}': {}",
            ent.linea, clave, v
        )
    })
}

fn as_booleano(ent: &EntradaToml, clave: &str) -> Result<bool, String> {
    match ent.valor {
        ValorToml::Booleano(b) => Ok(b),
        ref otro => Err(format!(
            "Línea {}: '{}' debe ser booleano (true/false), se recibió {}",
            ent.linea,
            clave,
            otro.tipo_nombre()
        )),
    }
}

fn as_lista_cadenas(ent: &EntradaToml, clave: &str) -> Result<Vec<String>, String> {
    match &ent.valor {
        ValorToml::Arreglo(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (val, linea) in items {
                match val {
                    ValorToml::Cadena(s) => out.push(s.clone()),
                    otro => {
                        return Err(format!(
                            "Línea {}: todos los elementos de '{}' deben ser cadenas, se recibió {}",
                            linea,
                            clave,
                            otro.tipo_nombre()
                        ));
                    }
                }
            }
            Ok(out)
        }
        otro => Err(format!(
            "Línea {}: '{}' debe ser un arreglo de texto [...], se recibió {}",
            ent.linea,
            clave,
            otro.tipo_nombre()
        )),
    }
}

fn validar_lista_permisos(items: &[String], linea: usize) -> Result<(), String> {
    for p in items {
        if !CAPACIDADES_VALIDAS.contains(&p.as_str()) {
            return Err(format!(
                "Línea {}: capacidad desconocida '{}' en permisos_permitidos (válidas: {})",
                linea,
                p,
                CAPACIDADES_VALIDAS.join(", ")
            ));
        }
    }
    Ok(())
}

fn as_memoria_mb_positiva(ent: &EntradaToml, clave: &str) -> Result<usize, String> {
    let mb = as_usize(ent, clave)?;
    if mb == 0 {
        return Err(format!(
            "Línea {}: '{}' debe ser mayor que 0 MiB en lux.toml",
            ent.linea, clave
        ));
    }
    Ok(mb)
}

fn as_combustible_positivo(ent: &EntradaToml, clave: &str) -> Result<u64, String> {
    let comb = as_u64(ent, clave)?;
    if comb == 0 {
        return Err(format!(
            "Línea {}: '{}' debe ser mayor que 0 en lux.toml",
            ent.linea, clave
        ));
    }
    Ok(comb)
}

fn parsear_limites_tabla(tabla: &TablaToml, seccion: &str) -> Result<LimitesManifiesto, String> {
    let mut lim = LimitesManifiesto::default();
    for (k, ent) in tabla {
        match k.as_str() {
            "max_memoria_mb" => lim.max_memoria_mb = Some(as_memoria_mb_positiva(ent, k)?),
            "max_combustible" => lim.max_combustible = Some(as_combustible_positivo(ent, k)?),
            otro => {
                return Err(format!(
                    "Línea {}: clave desconocida '{}' en {}",
                    ent.linea, otro, seccion
                ));
            }
        }
    }
    Ok(lim)
}

fn parsear_entorno_tabla(
    tabla: &TablaToml,
    seccion: &str,
) -> Result<BTreeMap<String, String>, String> {
    let mut mapa = BTreeMap::new();
    for (k, ent) in tabla {
        if !es_nombre_var_valido(k) {
            return Err(format!(
                "Línea {}: nombre de variable de entorno inválido '{}' en {}",
                ent.linea, k, seccion
            ));
        }
        let val = as_cadena(ent, k)?;
        mapa.insert(k.clone(), val.to_string());
    }
    Ok(mapa)
}

fn aplicar_campo_boveda(
    boveda: &mut BovedaManifiesto,
    clave: &str,
    ent: &EntradaToml,
) -> Result<bool, String> {
    match clave {
        "blindar" => {
            boveda.blindar = Some(as_booleano(ent, clave)?);
            Ok(true)
        }
        "llave_archivo" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if s.contains('\0') {
                return Err(format!(
                    "Línea {}: 'llave_archivo' no puede contener carácter nulo",
                    ent.linea
                ));
            }
            boveda.llave_archivo = Some(s);
            Ok(true)
        }
        "llave_env" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if !es_nombre_var_valido(&s) {
                return Err(format!(
                    "Línea {}: nombre de variable inválido en 'llave_env': '{}'",
                    ent.linea, s
                ));
            }
            boveda.llave_env = Some(s);
            Ok(true)
        }
        "frase_env" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if !es_nombre_var_valido(&s) {
                return Err(format!(
                    "Línea {}: nombre de variable inválido en 'frase_env': '{}'",
                    ent.linea, s
                ));
            }
            boveda.frase_env = Some(s);
            Ok(true)
        }
        "llave_remota" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if s.contains('\0') {
                return Err(format!(
                    "Línea {}: 'llave_remota' no puede contener carácter nulo",
                    ent.linea
                ));
            }
            boveda.llave_remota = Some(s);
            Ok(true)
        }
        "servidor_boveda_pub" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if s.contains('\0') {
                return Err(format!(
                    "Línea {}: 'servidor_boveda_pub' no puede contener carácter nulo",
                    ent.linea
                ));
            }
            boveda.servidor_boveda_pub = Some(s);
            Ok(true)
        }
        "identidad_nodo" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if s.contains('\0') {
                return Err(format!(
                    "Línea {}: 'identidad_nodo' no puede contener carácter nulo",
                    ent.linea
                ));
            }
            boveda.identidad_nodo = Some(s);
            Ok(true)
        }
        "relay_boveda" => {
            let s = as_cadena_no_vacia(ent, clave)?;
            if s.contains('\0') {
                return Err(format!(
                    "Línea {}: 'relay_boveda' no puede contener carácter nulo",
                    ent.linea
                ));
            }
            boveda.relay_boveda = Some(s);
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn validar_boveda_manifiesto(boveda: &BovedaManifiesto, seccion: &str) -> Result<(), String> {
    let locales = usize::from(boveda.llave_archivo.is_some())
        + usize::from(boveda.llave_env.is_some())
        + usize::from(boveda.frase_env.is_some());
    let hay_remota = boveda.llave_remota.is_some()
        || boveda.servidor_boveda_pub.is_some()
        || boveda.identidad_nodo.is_some()
        || boveda.relay_boveda.is_some();
    if locales > 1 || (locales > 0 && hay_remota) {
        return Err(format!(
            "En {}: solo se puede especificar una fuente de credencial ('llave_archivo', 'llave_env', 'frase_env' o modo remoto 'llave_remota'/'relay_boveda')",
            seccion
        ));
    }
    Ok(())
}

pub fn fusionar_boveda_manifiesto(base: &mut BovedaManifiesto, overlay: &BovedaManifiesto) {
    if let Some(b) = overlay.blindar {
        base.blindar = Some(b);
    }
    let overlay_local = overlay.llave_archivo.is_some()
        || overlay.llave_env.is_some()
        || overlay.frase_env.is_some();
    let overlay_remota = overlay.llave_remota.is_some()
        || overlay.servidor_boveda_pub.is_some()
        || overlay.identidad_nodo.is_some()
        || overlay.relay_boveda.is_some();
    if overlay_local {
        base.llave_archivo = overlay.llave_archivo.clone();
        base.llave_env = overlay.llave_env.clone();
        base.frase_env = overlay.frase_env.clone();
        base.llave_remota = None;
        base.servidor_boveda_pub = None;
        base.identidad_nodo = None;
        base.relay_boveda = None;
    } else if overlay_remota {
        base.llave_archivo = None;
        base.llave_env = None;
        base.frase_env = None;
        if let Some(ref ep) = overlay.llave_remota {
            base.llave_remota = Some(ep.clone());
        }
        if let Some(ref pub_k) = overlay.servidor_boveda_pub {
            base.servidor_boveda_pub = Some(pub_k.clone());
        }
        if let Some(ref id_nodo) = overlay.identidad_nodo {
            base.identidad_nodo = Some(id_nodo.clone());
        }
        if let Some(ref relay) = overlay.relay_boveda {
            base.relay_boveda = Some(relay.clone());
        }
    }
}

pub fn resolver_spec_pub_servidor(
    raiz_proyecto: &Path,
    raw: &str,
    campo: &str,
) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || raw.contains('\0') {
        return Err(format!(
            "El campo '{}' no puede estar vacío ni contener NUL",
            campo
        ));
    }
    let sin_arroba = trimmed.strip_prefix('@').unwrap_or(trimmed);
    if trimmed.starts_with('@')
        || (sin_arroba.len() == 64 && sin_arroba.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Ok(trimmed.to_string());
    }
    Ok(resolver_ruta_llave(raiz_proyecto, trimmed, campo)?
        .to_string_lossy()
        .into_owned())
}

pub fn validar_boveda_resuelta_remota(
    boveda: &BovedaManifiesto,
    seccion: &str,
) -> Result<(), String> {
    let tiene_transporte = boveda.llave_remota.is_some() || boveda.relay_boveda.is_some();
    let tiene_meta_remota = boveda.servidor_boveda_pub.is_some() || boveda.identidad_nodo.is_some();
    if tiene_transporte && boveda.servidor_boveda_pub.is_none() {
        return Err(format!(
            "En {}: el desbloqueo remoto ('llave_remota' / 'relay_boveda') requiere 'servidor_boveda_pub' para prevenir MITM",
            seccion
        ));
    }
    if !tiene_transporte && tiene_meta_remota {
        return Err(format!(
            "En {}: 'servidor_boveda_pub' / 'identidad_nodo' requieren 'llave_remota' o 'relay_boveda'",
            seccion
        ));
    }
    Ok(())
}

pub fn resolver_ruta_llave(
    raiz_proyecto: &Path,
    raw: &str,
    campo: &str,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || raw.contains('\0') {
        return Err(format!(
            "La ruta '{}' no puede estar vacía ni contener NUL",
            campo
        ));
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        Ok(p.to_path_buf())
    } else {
        Ok(raiz_proyecto.join(p))
    }
}

pub fn parsear_manifiesto(contenido: &str) -> Result<ManifiestoLux, String> {
    let mut cursor = CursorToml::nuevo(contenido);
    let mut seccion_actual: Option<SeccionActiva> = None;
    let mut secciones_vistas: BTreeSet<String> = BTreeSet::new();

    let mut tabla_proyecto: Option<TablaToml> = None;
    let mut tabla_construccion: Option<TablaToml> = None;
    let mut tabla_limites: Option<TablaToml> = None;
    let mut tabla_seguridad: Option<TablaToml> = None;
    let mut tabla_entorno: Option<TablaToml> = None;
    let mut tablas_perfiles: BTreeMap<String, TablaToml> = BTreeMap::new();
    let mut tablas_perfiles_limites: BTreeMap<String, TablaToml> = BTreeMap::new();
    let mut tablas_perfiles_entorno: BTreeMap<String, TablaToml> = BTreeMap::new();
    let mut tablas_dependencias: BTreeMap<String, TablaToml> = BTreeMap::new();
    let mut tablas_servicios: Vec<TablaToml> = Vec::new();

    while !cursor.fin() {
        cursor.saltar_espacios_horizontales();
        match cursor.peek_byte() {
            None => break,
            Some(b'\n') => {
                cursor.avanzar_char();
            }
            Some(b'#') => {
                cursor.saltar_comentario_hasta_fin_linea();
                if cursor.peek_byte() == Some(b'\n') {
                    cursor.avanzar_char();
                }
            }
            Some(b'[') => {
                let (es_arreglo, segs, linea_enc) = cursor.parsear_encabezado()?;
                let nueva = if es_arreglo {
                    if segs.len() == 1 && segs[0] == "servicio" {
                        let idx = tablas_servicios.len();
                        tablas_servicios.push(BTreeMap::new());
                        SeccionActiva::Servicio(idx)
                    } else {
                        return Err(format!(
                            "Línea {}: arreglo de tablas desconocido '[[{}]]' (solo se admite [[servicio]])",
                            linea_enc,
                            segs.join(".")
                        ));
                    }
                } else {
                    let nombre_canon = match segs.as_slice() {
                        [s] if s == "proyecto" => {
                            tabla_proyecto.get_or_insert_with(BTreeMap::new);
                            (SeccionActiva::Proyecto, "[proyecto]".to_string())
                        }
                        [s] if s == "construccion" => {
                            tabla_construccion.get_or_insert_with(BTreeMap::new);
                            (SeccionActiva::Construccion, "[construccion]".to_string())
                        }
                        [s] if s == "limites" => {
                            tabla_limites.get_or_insert_with(BTreeMap::new);
                            (SeccionActiva::Limites, "[limites]".to_string())
                        }
                        [s] if s == "seguridad" => {
                            tabla_seguridad.get_or_insert_with(BTreeMap::new);
                            (SeccionActiva::Seguridad, "[seguridad]".to_string())
                        }
                        [s] if s == "entorno" => {
                            tabla_entorno.get_or_insert_with(BTreeMap::new);
                            (SeccionActiva::Entorno, "[entorno]".to_string())
                        }
                        [d, alias] if d == "dependencias" => {
                            if !es_alias_dependencia_valido(alias) {
                                return Err(format!(
                                    "Línea {}: alias de dependencia inválido '{}' en '[dependencias.{}]' (usa [A-Za-z0-9_-])",
                                    linea_enc, alias, alias
                                ));
                            }
                            tablas_dependencias.entry(alias.clone()).or_default();
                            (
                                SeccionActiva::Dependencia(alias.clone()),
                                format!("[dependencias.{}]", alias),
                            )
                        }
                        [p, nombre] if p == "perfil" => {
                            if nombre.trim().is_empty() {
                                return Err(format!(
                                    "Línea {}: nombre de perfil vacío en '[perfil.]'",
                                    linea_enc
                                ));
                            }
                            tablas_perfiles.entry(nombre.clone()).or_default();
                            (
                                SeccionActiva::Perfil(nombre.clone()),
                                format!("[perfil.{}]", nombre),
                            )
                        }
                        [p, nombre, sub] if p == "perfil" && sub == "entorno" => {
                            if nombre.trim().is_empty() {
                                return Err(format!("Línea {}: nombre de perfil vacío", linea_enc));
                            }
                            tablas_perfiles.entry(nombre.clone()).or_default();
                            tablas_perfiles_entorno.entry(nombre.clone()).or_default();
                            (
                                SeccionActiva::PerfilEntorno(nombre.clone()),
                                format!("[perfil.{}.entorno]", nombre),
                            )
                        }
                        [p, nombre, sub] if p == "perfil" && sub == "limites" => {
                            if nombre.trim().is_empty() {
                                return Err(format!("Línea {}: nombre de perfil vacío", linea_enc));
                            }
                            tablas_perfiles.entry(nombre.clone()).or_default();
                            tablas_perfiles_limites.entry(nombre.clone()).or_default();
                            (
                                SeccionActiva::PerfilLimites(nombre.clone()),
                                format!("[perfil.{}.limites]", nombre),
                            )
                        }
                        _ => {
                            return Err(format!(
                                "Línea {}: sección desconocida '[{}]'",
                                linea_enc,
                                segs.join(".")
                            ));
                        }
                    };
                    if !secciones_vistas.insert(nombre_canon.1.clone()) {
                        return Err(format!(
                            "Línea {}: sección duplicada {}",
                            linea_enc, nombre_canon.1
                        ));
                    }
                    nombre_canon.0
                };
                seccion_actual = Some(nueva);
            }
            Some(_) => {
                let linea_clave = cursor.linea;
                let clave = cursor.parsear_clave_o_segmento()?;
                cursor.saltar_espacios_horizontales();
                if cursor.peek_byte() != Some(b'=') {
                    return Err(format!(
                        "Línea {}: se esperaba '=' tras la clave '{}'",
                        linea_clave, clave
                    ));
                }
                cursor.pos += 1;
                cursor.saltar_espacios_horizontales();
                let (valor, linea_val) = cursor.parsear_valor()?;
                cursor.consumir_fin_de_linea("tras el valor")?;

                let Some(sec) = seccion_actual.as_ref() else {
                    return Err(format!(
                        "Línea {}: clave '{}' fuera de una sección (debe ir bajo [proyecto], [limites], etc.)",
                        linea_clave, clave
                    ));
                };
                let etiqueta = sec.etiqueta();
                let entrada = EntradaToml {
                    valor,
                    linea: linea_val,
                };
                match sec {
                    SeccionActiva::Proyecto => {
                        let t = tabla_proyecto.get_or_insert_with(BTreeMap::new);
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Construccion => {
                        let t = tabla_construccion.get_or_insert_with(BTreeMap::new);
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Limites => {
                        let t = tabla_limites.get_or_insert_with(BTreeMap::new);
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Seguridad => {
                        let t = tabla_seguridad.get_or_insert_with(BTreeMap::new);
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Entorno => {
                        let t = tabla_entorno.get_or_insert_with(BTreeMap::new);
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Perfil(n) => {
                        let t = tablas_perfiles.entry(n.clone()).or_default();
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::PerfilLimites(n) => {
                        let t = tablas_perfiles_limites.entry(n.clone()).or_default();
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::PerfilEntorno(n) => {
                        let t = tablas_perfiles_entorno.entry(n.clone()).or_default();
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Dependencia(alias) => {
                        let t = tablas_dependencias.entry(alias.clone()).or_default();
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                    SeccionActiva::Servicio(idx) => {
                        let t = &mut tablas_servicios[*idx];
                        insertar_clave_unica(t, clave, entrada, &etiqueta)?;
                    }
                }
            }
        }
    }

    // [proyecto] (obligatorio)
    let t_proy = tabla_proyecto.ok_or_else(|| {
        "Línea 1: falta la sección obligatoria [proyecto] en lux.toml".to_string()
    })?;
    let parsear_target_entrada = |ent: &EntradaToml, clave: &str| {
        let val = as_cadena_no_vacia(ent, clave)?;
        crate::codegen::TargetCompilacion::desde_str(&val)
            .map_err(|e| format!("Línea {}: {}", ent.linea, e))
    };

    let mut nombre: Option<String> = None;
    let mut version: Option<String> = None;
    let mut entrada: Option<String> = None;
    let mut salida: Option<String> = None;
    let mut env_archivo: Option<String> = None;
    let mut target_proyecto: Option<crate::codegen::TargetCompilacion> = None;
    let mut boveda_proyecto = BovedaManifiesto::default();
    for (k, ent) in &t_proy {
        match k.as_str() {
            "nombre" => {
                let s = as_cadena_no_vacia(ent, k)?;
                if s.contains('/') || s.contains('\\') || s.contains("..") {
                    return Err(format!(
                        "Línea {}: el nombre del proyecto '{}' no puede contener '/', '\\' ni '..'",
                        ent.linea, s
                    ));
                }
                nombre = Some(s);
            }
            "version" => version = Some(as_cadena_no_vacia(ent, k)?),
            "entrada" => entrada = Some(as_cadena_no_vacia(ent, k)?),
            "salida" => salida = Some(as_cadena_no_vacia(ent, k)?),
            "env_archivo" => env_archivo = Some(as_cadena_no_vacia(ent, k)?),
            "target" => target_proyecto = Some(parsear_target_entrada(ent, k)?),
            clave if aplicar_campo_boveda(&mut boveda_proyecto, clave, ent)? => {}
            otro => {
                return Err(format!(
                    "Línea {}: clave desconocida '{}' en [proyecto]",
                    ent.linea, otro
                ));
            }
        }
    }
    validar_boveda_manifiesto(&boveda_proyecto, "[proyecto]")?;
    let nombre = nombre.ok_or_else(|| {
        "Falta el campo obligatorio 'nombre' en la sección [proyecto]".to_string()
    })?;
    let proyecto = ProyectoManifiesto {
        salida: salida.unwrap_or_else(|| format!("{}.wasm", nombre)),
        nombre,
        version: version.unwrap_or_else(|| "0.1.0".to_string()),
        entrada: entrada.unwrap_or_else(|| "main.lux".to_string()),
        env_archivo,
        target: target_proyecto.unwrap_or_default(),
        boveda: boveda_proyecto,
    };

    // [construccion]
    let mut construccion = BovedaManifiesto::default();
    let mut construccion_target: Option<crate::codegen::TargetCompilacion> = None;
    if let Some(ref t) = tabla_construccion {
        for (k, ent) in t {
            if k == "target" {
                construccion_target = Some(parsear_target_entrada(ent, k)?);
            } else if !aplicar_campo_boveda(&mut construccion, k.as_str(), ent)? {
                return Err(format!(
                    "Línea {}: clave desconocida '{}' en [construccion]",
                    ent.linea, k
                ));
            }
        }
        validar_boveda_manifiesto(&construccion, "[construccion]")?;
    }

    // [limites]
    let limites = match tabla_limites {
        Some(ref t) => parsear_limites_tabla(t, "[limites]")?,
        None => LimitesManifiesto::default(),
    };

    // [seguridad]
    let mut seguridad = SeguridadManifiesto::default();
    if let Some(ref t) = tabla_seguridad {
        for (k, ent) in t {
            match k.as_str() {
                "permisos_permitidos" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    seguridad.permisos_permitidos = Some(lista);
                }
                "permisos_bloqueados" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    seguridad.permisos_bloqueados = Some(lista);
                }
                "firmar" => {
                    seguridad.firmar = as_booleano(ent, k)?;
                }
                "clave_firma" => {
                    seguridad.clave_firma = Some(as_cadena_no_vacia(ent, k)?);
                }
                "autor_firma" => {
                    seguridad.autor_firma = Some(as_cadena_no_vacia(ent, k)?);
                }
                "requerir_sello" => {
                    seguridad.requerir_sello = as_booleano(ent, k)?;
                }
                clave if aplicar_campo_boveda(&mut seguridad.boveda, clave, ent)? => {}
                otro => {
                    return Err(format!(
                        "Línea {}: clave desconocida '{}' en [seguridad]",
                        ent.linea, otro
                    ));
                }
            }
        }
        validar_boveda_manifiesto(&seguridad.boveda, "[seguridad]")?;
    }

    // [entorno]
    let entorno = match tabla_entorno {
        Some(ref t) => parsear_entorno_tabla(t, "[entorno]")?,
        None => BTreeMap::new(),
    };

    // [perfil.<nombre>]
    let mut perfiles = BTreeMap::new();
    for (nombre_perfil, t) in &tablas_perfiles {
        let sec_label = format!("[perfil.{}]", nombre_perfil);
        let mut perf = PerfilManifiesto::default();
        for (k, ent) in t {
            match k.as_str() {
                "entrada" => perf.entrada = Some(as_cadena_no_vacia(ent, k)?),
                "salida" => perf.salida = Some(as_cadena_no_vacia(ent, k)?),
                "env_archivo" => perf.env_archivo = Some(as_cadena_no_vacia(ent, k)?),
                "target" => perf.target = Some(parsear_target_entrada(ent, k)?),
                "max_memoria_mb" => {
                    perf.limites.max_memoria_mb = Some(as_memoria_mb_positiva(ent, k)?)
                }
                "max_combustible" => {
                    perf.limites.max_combustible = Some(as_combustible_positivo(ent, k)?)
                }
                "permisos_permitidos" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    perf.permisos_permitidos = Some(lista);
                }
                "permisos_bloqueados" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    perf.permisos_bloqueados = Some(lista);
                }
                clave if aplicar_campo_boveda(&mut perf.boveda, clave, ent)? => {}
                otro => {
                    return Err(format!(
                        "Línea {}: clave desconocida '{}' en {}",
                        ent.linea, otro, sec_label
                    ));
                }
            }
        }
        validar_boveda_manifiesto(&perf.boveda, &sec_label)?;
        if let Some(t_lim) = tablas_perfiles_limites.get(nombre_perfil) {
            let sub_lim =
                parsear_limites_tabla(t_lim, &format!("[perfil.{}.limites]", nombre_perfil))?;
            if let Some(mb) = sub_lim.max_memoria_mb {
                if perf.limites.max_memoria_mb.is_some() {
                    return Err(format!(
                        "Clave duplicada 'max_memoria_mb' entre [perfil.{}] y [perfil.{}.limites]",
                        nombre_perfil, nombre_perfil
                    ));
                }
                perf.limites.max_memoria_mb = Some(mb);
            }
            if let Some(c) = sub_lim.max_combustible {
                if perf.limites.max_combustible.is_some() {
                    return Err(format!(
                        "Clave duplicada 'max_combustible' entre [perfil.{}] y [perfil.{}.limites]",
                        nombre_perfil, nombre_perfil
                    ));
                }
                perf.limites.max_combustible = Some(c);
            }
        }
        if let Some(t_env) = tablas_perfiles_entorno.get(nombre_perfil) {
            perf.entorno =
                parsear_entorno_tabla(t_env, &format!("[perfil.{}.entorno]", nombre_perfil))?;
        }
        perfiles.insert(nombre_perfil.clone(), perf);
    }

    // [[servicio]]
    let mut servicios = Vec::with_capacity(tablas_servicios.len());
    let mut nombres_servicios = BTreeSet::new();
    for (idx, t) in tablas_servicios.iter().enumerate() {
        let sec_label = format!("[[servicio]] #{}", idx + 1);
        let mut nombre_srv: Option<String> = None;
        let mut entrada_srv: Option<String> = None;
        let mut salida_srv: Option<String> = None;
        let mut perfil_srv: Option<String> = None;
        let mut reiniciar_srv: Option<PoliticaReinicioServicio> = None;
        let mut salud_url_srv: Option<String> = None;
        let mut salud_tcp_srv: Option<String> = None;
        let mut salud_latido_srv: Option<String> = None;
        let mut latido_ttl_ms_srv: Option<u64> = None;
        let mut depende_de_srv: Vec<String> = Vec::new();
        let mut espera_dependencia_ms_srv: Option<u64> = None;
        let mut intervalo_ms_srv: Option<u64> = None;
        let mut gracia_inicio_ms_srv: Option<u64> = None;
        let mut env_archivo_srv: Option<String> = None;
        let mut boveda_srv = BovedaManifiesto::default();
        let mut permisos_permitidos_srv: Option<Vec<String>> = None;
        let mut permisos_bloqueados_srv: Option<Vec<String>> = None;

        for (k, ent) in t {
            match k.as_str() {
                "nombre" => nombre_srv = Some(as_cadena_no_vacia(ent, k)?),
                "entrada" => entrada_srv = Some(as_cadena_no_vacia(ent, k)?),
                "salida" => salida_srv = Some(as_cadena_no_vacia(ent, k)?),
                "perfil" => perfil_srv = Some(as_cadena_no_vacia(ent, k)?),
                "reiniciar" => {
                    let s = as_cadena_no_vacia(ent, k)?;
                    let pol = PoliticaReinicioServicio::desde_str(&s)
                        .map_err(|e| format!("Línea {}: {}", ent.linea, e))?;
                    reiniciar_srv = Some(pol);
                }
                "salud_url" => salud_url_srv = Some(as_cadena_no_vacia(ent, k)?),
                "salud_tcp" => {
                    let s = as_cadena_no_vacia(ent, k)?;
                    validar_host_puerto_tcp(&s)
                        .map_err(|e| format!("Línea {}: {}", ent.linea, e))?;
                    salud_tcp_srv = Some(s);
                }
                "salud_latido" => {
                    let s = as_cadena_no_vacia(ent, k)?;
                    if s.contains('\0') {
                        return Err(format!(
                            "Línea {}: 'salud_latido' no puede contener caracteres nulos",
                            ent.linea
                        ));
                    }
                    salud_latido_srv = Some(s);
                }
                "latido_ttl_ms" => {
                    let ttl = as_u64(ent, k)?;
                    if ttl == 0 {
                        return Err(format!(
                            "Línea {}: 'latido_ttl_ms' debe ser mayor que 0",
                            ent.linea
                        ));
                    }
                    latido_ttl_ms_srv = Some(ttl);
                }
                "depende_de" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    for dep in &lista {
                        if dep.trim().is_empty() {
                            return Err(format!(
                                "Línea {}: los nombres en 'depende_de' no pueden estar vacíos",
                                ent.linea
                            ));
                        }
                    }
                    depende_de_srv = lista;
                }
                "espera_dependencia_ms" => espera_dependencia_ms_srv = Some(as_u64(ent, k)?),
                "intervalo_ms" => intervalo_ms_srv = Some(as_u64(ent, k)?),
                "gracia_inicio_ms" => gracia_inicio_ms_srv = Some(as_u64(ent, k)?),
                "env_archivo" => env_archivo_srv = Some(as_cadena_no_vacia(ent, k)?),
                "permisos_permitidos" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    permisos_permitidos_srv = Some(lista);
                }
                "permisos_bloqueados" => {
                    let lista = as_lista_cadenas(ent, k)?;
                    validar_lista_permisos(&lista, ent.linea)?;
                    permisos_bloqueados_srv = Some(lista);
                }
                clave if aplicar_campo_boveda(&mut boveda_srv, clave, ent)? => {}
                otro => {
                    return Err(format!(
                        "Línea {}: clave desconocida '{}' en {}",
                        ent.linea, otro, sec_label
                    ));
                }
            }
        }
        validar_boveda_manifiesto(&boveda_srv, &sec_label)?;
        let nombre_srv = nombre_srv
            .ok_or_else(|| format!("Falta el campo obligatorio 'nombre' en {}", sec_label))?;
        if !nombres_servicios.insert(nombre_srv.clone()) {
            return Err(format!(
                "Nombre de servicio duplicado '{}' en {}",
                nombre_srv, sec_label
            ));
        }
        let entrada_srv = entrada_srv
            .ok_or_else(|| format!("Falta el campo obligatorio 'entrada' en {}", sec_label))?;
        let srv = ServicioManifiesto {
            nombre: nombre_srv,
            entrada: entrada_srv,
            salida: salida_srv,
            perfil: perfil_srv,
            reiniciar: reiniciar_srv,
            salud_url: salud_url_srv,
            salud_tcp: salud_tcp_srv,
            salud_latido: salud_latido_srv,
            latido_ttl_ms: latido_ttl_ms_srv,
            depende_de: depende_de_srv,
            espera_dependencia_ms: espera_dependencia_ms_srv,
            intervalo_ms: intervalo_ms_srv,
            gracia_inicio_ms: gracia_inicio_ms_srv,
            env_archivo: env_archivo_srv,
            boveda: boveda_srv,
            permisos_permitidos: permisos_permitidos_srv,
            permisos_bloqueados: permisos_bloqueados_srv,
        };
        validar_config_salud_servicio(&srv, &sec_label)?;
        servicios.push(srv);
    }

    let dependencias = parsear_tabla_dependencias(tablas_dependencias)?;
    let orden_arranque_servicios = orden_arranque_servicios(&servicios)?;

    Ok(ManifiestoLux {
        proyecto,
        construccion,
        construccion_target,
        limites,
        seguridad,
        entorno,
        perfiles,
        servicios,
        orden_arranque_servicios,
        dependencias,
    })
}

pub fn buscar_manifiesto(inicio: &Path) -> Option<PathBuf> {
    let candidato = if inicio.is_file() {
        inicio.to_path_buf()
    } else {
        inicio.join("lux.toml")
    };
    if candidato.is_file() {
        Some(candidato)
    } else {
        None
    }
}

pub fn cargar_manifiesto_desde_archivo(ruta: &Path) -> Result<(ManifiestoLux, PathBuf), String> {
    if !ruta.is_file() {
        return Err(format!(
            "No se encontró el archivo de manifiesto '{}'",
            ruta.display()
        ));
    }
    let contenido = fs::read_to_string(ruta)
        .map_err(|e| format!("No se pudo leer '{}': {}", ruta.display(), e))?;
    let manifiesto = parsear_manifiesto(&contenido)
        .map_err(|e| format!("Error en manifiesto '{}': {}", ruta.display(), e))?;
    let ruta_abs = fs::canonicalize(ruta).unwrap_or_else(|_| ruta.to_path_buf());
    Ok((manifiesto, ruta_abs))
}

pub fn resolver_ruta_segura(
    raiz_proyecto: &Path,
    ruta_rel: &str,
    campo: &str,
) -> Result<PathBuf, String> {
    if ruta_rel.trim().is_empty() {
        return Err(format!("La ruta '{}' no puede estar vacía", campo));
    }
    if ruta_rel.contains('\0') {
        return Err(format!("Ruta inválida con carácter nulo en '{}'", campo));
    }
    if ruta_rel.starts_with('/') || ruta_rel.starts_with('\\') || Path::new(ruta_rel).is_absolute()
    {
        return Err(format!(
            "Ruta absoluta no permitida en '{}': '{}' (debe ser relativa a la raíz del proyecto)",
            campo, ruta_rel
        ));
    }

    let mut partes = Vec::new();
    for comp in Path::new(ruta_rel).components() {
        match comp {
            Component::Normal(seg) => partes.push(seg.to_os_string()),
            Component::CurDir => {}
            Component::ParentDir => {
                if partes.pop().is_none() {
                    return Err(format!(
                        "Ruta insegura en '{}': '{}' intenta escapar fuera de la raíz del proyecto mediante '..'",
                        campo, ruta_rel
                    ));
                }
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Ruta absoluta no permitida en '{}': '{}'",
                    campo, ruta_rel
                ));
            }
        }
    }

    if partes.is_empty() {
        return Err(format!("Ruta inválida en '{}': '{}'", campo, ruta_rel));
    }

    let mut resuelta = raiz_proyecto.to_path_buf();
    for p in &partes {
        resuelta.push(p);
    }

    if let Ok(raiz_canon) = fs::canonicalize(raiz_proyecto) {
        let mut probe = resuelta.clone();
        loop {
            if probe.exists() {
                let probe_canon = fs::canonicalize(&probe).map_err(|e| {
                    format!(
                        "No se pudo verificar la ruta '{}' ({}): {}",
                        ruta_rel, campo, e
                    )
                })?;
                if !probe_canon.starts_with(&raiz_canon) {
                    return Err(format!(
                        "Ruta insegura en '{}': '{}' escapa fuera de la raíz del proyecto",
                        campo, ruta_rel
                    ));
                }
                break;
            }
            if !probe.pop() {
                break;
            }
        }
    }

    Ok(resuelta)
}

pub fn parsear_dotenv(contenido: &str) -> Result<BTreeMap<String, String>, String> {
    let mut vars = BTreeMap::new();
    let limpio = contenido.strip_prefix('\u{FEFF}').unwrap_or(contenido);

    for (idx, linea_cruda) in limpio.lines().enumerate() {
        let num_linea = idx + 1;
        let linea = linea_cruda.trim();
        if linea.is_empty() || linea.starts_with('#') {
            continue;
        }

        let sin_export = if let Some(rest) = linea.strip_prefix("export") {
            if rest.starts_with(|c: char| c.is_ascii_whitespace()) {
                rest.trim_start()
            } else {
                linea
            }
        } else {
            linea
        };

        let Some((clave_raw, val_raw)) = sin_export.split_once('=') else {
            return Err(format!(
                "Línea {} del archivo .env: falta '=' en '{}'",
                num_linea, linea
            ));
        };

        let clave = clave_raw.trim();
        if !es_nombre_var_valido(clave) {
            return Err(format!(
                "Línea {} del archivo .env: nombre de variable inválido '{}'",
                num_linea, clave
            ));
        }

        let val_inicio = val_raw.trim_start();
        let valor = if let Some(rest) = val_inicio.strip_prefix('"') {
            let mut out = String::new();
            let mut chars = rest.chars();
            let mut cerrada = false;
            while let Some(c) = chars.next() {
                match c {
                    '"' => {
                        cerrada = true;
                        break;
                    }
                    '\\' => match chars.next() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some(otro) => {
                            return Err(format!(
                                "Línea {} del archivo .env: secuencia de escape inválida '\\{}'",
                                num_linea, otro
                            ));
                        }
                        None => {
                            return Err(format!(
                                "Línea {} del archivo .env: cadena '\"...\"' sin cerrar",
                                num_linea
                            ));
                        }
                    },
                    otro => out.push(otro),
                }
            }
            if !cerrada {
                return Err(format!(
                    "Línea {} del archivo .env: cadena '\"...\"' sin cerrar",
                    num_linea
                ));
            }
            let cola = chars.as_str().trim();
            if !cola.is_empty() && !cola.starts_with('#') {
                return Err(format!(
                    "Línea {} del archivo .env: contenido inesperado tras '\"': '{}'",
                    num_linea, cola
                ));
            }
            out
        } else if let Some(rest) = val_inicio.strip_prefix('\'') {
            let Some((contenido_lit, cola)) = rest.split_once('\'') else {
                return Err(format!(
                    "Línea {} del archivo .env: cadena literal ''...' sin cerrar",
                    num_linea
                ));
            };
            let cola_trim = cola.trim();
            if !cola_trim.is_empty() && !cola_trim.starts_with('#') {
                return Err(format!(
                    "Línea {} del archivo .env: contenido inesperado tras '''': '{}'",
                    num_linea, cola_trim
                ));
            }
            contenido_lit.to_string()
        } else {
            let mut corte = val_inicio.len();
            let mut prev_ws = false;
            for (byte_idx, ch) in val_inicio.char_indices() {
                if ch == '#' && prev_ws {
                    corte = byte_idx;
                    break;
                }
                prev_ws = ch.is_ascii_whitespace();
            }
            val_inicio[..corte].trim_end().to_string()
        };

        vars.insert(clave.to_string(), valor);
    }

    Ok(vars)
}

pub fn resolver_proyecto(
    manifiesto: &ManifiestoLux,
    ruta_manifiesto: &Path,
    perfil: Option<&str>,
) -> Result<ConfigResueltaProyecto, String> {
    let raiz_proyecto = ruta_manifiesto
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    let perf_opt = match perfil {
        Some(nombre_perf) => {
            let p = manifiesto.perfiles.get(nombre_perf).ok_or_else(|| {
                let disponibles: Vec<&str> =
                    manifiesto.perfiles.keys().map(|s| s.as_str()).collect();
                if disponibles.is_empty() {
                    format!(
                        "El perfil '{}' no existe en '{}' (no hay perfiles declarados)",
                        nombre_perf,
                        ruta_manifiesto.display()
                    )
                } else {
                    format!(
                        "El perfil '{}' no existe en '{}' (disponibles: {})",
                        nombre_perf,
                        ruta_manifiesto.display(),
                        disponibles.join(", ")
                    )
                }
            })?;
            Some((nombre_perf.to_string(), p))
        }
        None => None,
    };

    let entrada_rel = perf_opt
        .as_ref()
        .and_then(|(_, p)| p.entrada.as_deref())
        .unwrap_or(&manifiesto.proyecto.entrada);
    let salida_rel = perf_opt
        .as_ref()
        .and_then(|(_, p)| p.salida.as_deref())
        .unwrap_or(&manifiesto.proyecto.salida);
    let env_rel = perf_opt
        .as_ref()
        .and_then(|(_, p)| p.env_archivo.as_deref())
        .or(manifiesto.proyecto.env_archivo.as_deref());

    let entrada = resolver_ruta_segura(&raiz_proyecto, entrada_rel, "entrada")?;
    let salida = resolver_ruta_segura(&raiz_proyecto, salida_rel, "salida")?;
    let env_archivo = match env_rel {
        Some(rel) => Some(resolver_ruta_segura(&raiz_proyecto, rel, "env_archivo")?),
        None => None,
    };

    let target = perf_opt
        .as_ref()
        .and_then(|(_, p)| p.target)
        .or(manifiesto.construccion_target)
        .unwrap_or(manifiesto.proyecto.target);

    let mut limites = manifiesto.limites.clone();
    if let Some((_, p)) = &perf_opt {
        if let Some(mb) = p.limites.max_memoria_mb {
            limites.max_memoria_mb = Some(mb);
        }
        if let Some(comb) = p.limites.max_combustible {
            limites.max_combustible = Some(comb);
        }
    }

    let permisos_permitidos = perf_opt
        .as_ref()
        .and_then(|(_, p)| p.permisos_permitidos.clone())
        .or_else(|| manifiesto.seguridad.permisos_permitidos.clone());
    let permisos_bloqueados = perf_opt
        .as_ref()
        .and_then(|(_, p)| p.permisos_bloqueados.clone())
        .or_else(|| manifiesto.seguridad.permisos_bloqueados.clone());

    let mut boveda_resuelta = manifiesto.proyecto.boveda.clone();
    fusionar_boveda_manifiesto(&mut boveda_resuelta, &manifiesto.seguridad.boveda);
    fusionar_boveda_manifiesto(&mut boveda_resuelta, &manifiesto.construccion);
    if let Some((_, p)) = &perf_opt {
        fusionar_boveda_manifiesto(&mut boveda_resuelta, &p.boveda);
    }
    validar_boveda_resuelta_remota(&boveda_resuelta, "boveda")?;
    let llave_archivo = match boveda_resuelta.llave_archivo.as_deref() {
        Some(raw) => Some(resolver_ruta_llave(
            &raiz_proyecto,
            raw,
            "boveda.llave_archivo",
        )?),
        None => None,
    };
    let servidor_boveda_pub = match boveda_resuelta.servidor_boveda_pub.as_deref() {
        Some(raw) => Some(resolver_spec_pub_servidor(
            &raiz_proyecto,
            raw,
            "boveda.servidor_boveda_pub",
        )?),
        None => None,
    };
    let identidad_nodo = match boveda_resuelta.identidad_nodo.as_deref() {
        Some(raw) => Some(resolver_ruta_llave(
            &raiz_proyecto,
            raw,
            "boveda.identidad_nodo",
        )?),
        None => None,
    };

    let clave_firma = match manifiesto.seguridad.clave_firma.as_deref() {
        Some(raw) => Some(resolver_ruta_llave(
            &raiz_proyecto,
            raw,
            "seguridad.clave_firma",
        )?),
        None => None,
    };

    // Precedencia de entorno: env_archivo < [entorno] < [perfil.<nombre>.entorno]
    let mut entorno = BTreeMap::new();
    if let Some(ref ruta_env) = env_archivo {
        let contenido_env = fs::read_to_string(ruta_env).map_err(|e| {
            format!(
                "No se pudo leer el archivo de entorno '{}': {}",
                ruta_env.display(),
                e
            )
        })?;
        let desde_archivo = parsear_dotenv(&contenido_env)?;
        for (k, v) in desde_archivo {
            entorno.insert(k, v);
        }
    }
    for (k, v) in &manifiesto.entorno {
        entorno.insert(k.clone(), v.clone());
    }
    if let Some((_, p)) = &perf_opt {
        for (k, v) in &p.entorno {
            entorno.insert(k.clone(), v.clone());
        }
    }

    let dependencias = resolver_dependencias_manifiesto(manifiesto, &raiz_proyecto)?;

    Ok(ConfigResueltaProyecto {
        raiz_proyecto,
        ruta_manifiesto: ruta_manifiesto.to_path_buf(),
        nombre: manifiesto.proyecto.nombre.clone(),
        version: manifiesto.proyecto.version.clone(),
        perfil_activo: perf_opt.map(|(n, _)| n),
        entrada,
        salida,
        env_archivo,
        target,
        limites,
        permisos_permitidos,
        permisos_bloqueados,
        firmar: manifiesto.seguridad.firmar,
        clave_firma,
        autor_firma: manifiesto.seguridad.autor_firma.clone(),
        requerir_sello: manifiesto.seguridad.requerir_sello,
        blindar: boveda_resuelta.blindar.unwrap_or(false),
        llave_archivo,
        llave_env: boveda_resuelta.llave_env,
        frase_env: boveda_resuelta.frase_env,
        llave_remota: boveda_resuelta.llave_remota,
        servidor_boveda_pub,
        identidad_nodo,
        relay_boveda: boveda_resuelta.relay_boveda,
        entorno,
        dependencias,
    })
}

pub fn resolver_dependencias_manifiesto(
    manifiesto: &ManifiestoLux,
    raiz_proyecto: &Path,
) -> Result<BTreeMap<String, DependenciaResuelta>, String> {
    let mut dependencias = BTreeMap::new();
    for (alias, dep) in &manifiesto.dependencias {
        let archivo_local = if let Some(ref rel) = dep.ruta {
            resolver_ruta_segura(raiz_proyecto, rel, &format!("dependencias.{}.ruta", alias))?
        } else {
            resolver_ruta_segura(
                raiz_proyecto,
                &format!(".lux_cache/{}.lux", alias),
                &format!("dependencias.{}.cache", alias),
            )?
        };
        dependencias.insert(
            alias.clone(),
            DependenciaResuelta {
                alias: alias.clone(),
                archivo_local,
                raiz_proyecto: raiz_proyecto.to_path_buf(),
                url: dep.url.clone(),
                sha256: dep.sha256.clone(),
                permisos: dep.permisos.clone(),
            },
        );
    }
    Ok(dependencias)
}

pub fn capacidades_solicitadas(caps: &Capacidades) -> Vec<&'static str> {
    let mut out = Vec::new();
    if caps.consola {
        out.push("consola");
    }
    if caps.teclado {
        out.push("teclado");
    }
    if caps.tiempo {
        out.push("tiempo");
    }
    if caps.cronos {
        out.push("cronos");
    }
    if caps.cripto {
        out.push("cripto");
    }
    if caps.archivos {
        out.push("archivos");
    }
    if caps.base_datos {
        out.push("base_datos");
    }
    if caps.estado {
        out.push("estado");
    }
    if caps.kernel {
        out.push("kernel");
    }
    if caps.luxnet {
        out.push("luxnet");
    }
    if caps.puente {
        out.push("puente");
    }
    if caps.docker {
        out.push("docker");
    }
    if caps.sistema {
        out.push("sistema");
    }
    if caps.entorno {
        out.push("entorno");
    }
    if caps.red {
        out.push("red");
    }
    if caps.red_vpn() {
        out.push("vpn");
    }
    out
}

pub fn validar_permisos_bloqueados(
    caps: &Capacidades,
    permisos_bloqueados: Option<&[String]>,
) -> Result<(), String> {
    let Some(bloqueados) = permisos_bloqueados else {
        return Ok(());
    };
    let solicitadas = capacidades_solicitadas(caps);
    let rechazadas: Vec<&str> = solicitadas
        .into_iter()
        .filter(|cap| bloqueados.iter().any(|b| b == cap))
        .collect();
    if rechazadas.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Política de seguridad 'permisos_bloqueados' rechazó capacidades prohibidas: [{}]",
            rechazadas.join(", ")
        ))
    }
}

pub fn validar_politica_permisos_completa(
    caps: &Capacidades,
    permisos_permitidos: Option<&[String]>,
    permisos_bloqueados: Option<&[String]>,
) -> Result<(), String> {
    validar_permisos_contra_politica(caps, permisos_permitidos)?;
    validar_permisos_bloqueados(caps, permisos_bloqueados)
}

pub fn validar_permisos_contra_politica(
    caps: &Capacidades,
    permisos_permitidos: Option<&[String]>,
) -> Result<(), String> {
    let Some(permitidos) = permisos_permitidos else {
        return Ok(());
    };
    let solicitadas = capacidades_solicitadas(caps);
    let no_autorizadas: Vec<&str> = solicitadas
        .into_iter()
        .filter(|cap| !permitidos.iter().any(|p| p == cap))
        .collect();
    if no_autorizadas.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Política de seguridad [seguridad].permisos_permitidos bloqueó capacidades no autorizadas: [{}] (permitidos: [{}])",
            no_autorizadas.join(", "),
            permitidos.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_parsea_completo_tablas_perfiles_servicios_y_multilinea() {
        let toml = r#"
# Manifiesto completo de prueba
[proyecto]
nombre = "mi_servicio"
version = '1.2.3' # cadena literal
entrada = "src/main.lux"
salida = "dist/app.wasm"
env_archivo = ".env"

[limites]
max_memoria_mb = 128
max_combustible = 250_000_000 # con separador _

[seguridad]
permisos_permitidos = [
  "consola", # comentario dentro de arreglo
  "entorno",
  "red",
]

[entorno]
APP_ENV = "base"
URL = "https://ejemplo.com/#ancla"
ESCAPE = "linea1\nlinea2\t\"ok\"\\fin"
LITERAL = 'sin\escape\aqui'

[perfil.prod]
salida = "dist/prod/app.wasm"
max_memoria_mb = 256
max_combustible = 1_000_000
permisos_permitidos = ["consola", "entorno"]

[perfil.prod.entorno]
APP_ENV = "produccion"
SOLO_PROD = "si"

[[servicio]]
nombre = "api"
entrada = "api.lux"
salida = "dist/api.wasm"
perfil = "prod"
reiniciar = "siempre"
salud_url = "http://127.0.0.1:8080/salud"
intervalo_ms = 5_000
env_archivo = ".env.api"

[[servicio]]
nombre = "worker"
entrada = "worker.lux"
reiniciar = "en_fallo"
"#;
        let m = parsear_manifiesto(toml).expect("TOML válido debe parsearse");
        assert_eq!(m.proyecto.nombre, "mi_servicio");
        assert_eq!(m.proyecto.version, "1.2.3");
        assert_eq!(m.proyecto.entrada, "src/main.lux");
        assert_eq!(m.proyecto.salida, "dist/app.wasm");
        assert_eq!(m.proyecto.env_archivo.as_deref(), Some(".env"));
        assert_eq!(m.limites.max_memoria_mb, Some(128));
        assert_eq!(m.limites.max_combustible, Some(250_000_000));
        assert_eq!(
            m.seguridad.permisos_permitidos,
            Some(vec![
                "consola".to_string(),
                "entorno".to_string(),
                "red".to_string()
            ])
        );
        assert_eq!(m.entorno.get("APP_ENV").map(String::as_str), Some("base"));
        assert_eq!(
            m.entorno.get("URL").map(String::as_str),
            Some("https://ejemplo.com/#ancla")
        );
        assert_eq!(
            m.entorno.get("ESCAPE").map(String::as_str),
            Some("linea1\nlinea2\t\"ok\"\\fin")
        );
        assert_eq!(
            m.entorno.get("LITERAL").map(String::as_str),
            Some(r"sin\escape\aqui")
        );

        let prod = m.perfiles.get("prod").expect("perfil prod");
        assert_eq!(prod.salida.as_deref(), Some("dist/prod/app.wasm"));
        assert_eq!(prod.limites.max_memoria_mb, Some(256));
        assert_eq!(prod.limites.max_combustible, Some(1_000_000));
        assert_eq!(
            prod.permisos_permitidos,
            Some(vec!["consola".to_string(), "entorno".to_string()])
        );
        assert_eq!(
            prod.entorno.get("APP_ENV").map(String::as_str),
            Some("produccion")
        );

        assert_eq!(m.servicios.len(), 2);
        assert_eq!(m.servicios[0].nombre, "api");
        assert_eq!(
            m.servicios[0].reiniciar,
            Some(PoliticaReinicioServicio::Siempre)
        );
        assert_eq!(m.servicios[0].intervalo_ms, Some(5000));
        assert_eq!(m.servicios[1].nombre, "worker");
        assert_eq!(
            m.servicios[1].reiniciar,
            Some(PoliticaReinicioServicio::EnFallo)
        );
    }

    #[test]
    fn toml_rechaza_claves_duplicadas_desconocidas_y_errores_con_linea() {
        let dup = "[proyecto]\nnombre = \"a\"\nnombre = \"b\"\n";
        let err_dup = parsear_manifiesto(dup).expect_err("debe rechazar clave duplicada");
        assert!(err_dup.contains("Línea 3"), "err: {}", err_dup);
        assert!(err_dup.contains("duplicada"), "err: {}", err_dup);

        let typo = "[proyecto]\nnombre = \"a\"\n\n[limites]\nmax_memora_mb = 64\n";
        let err_typo = parsear_manifiesto(typo).expect_err("debe rechazar typo");
        assert!(err_typo.contains("Línea 5"), "err: {}", err_typo);
        assert!(err_typo.contains("max_memora_mb"), "err: {}", err_typo);

        let tipo_bool = "[proyecto]\nnombre = true\n";
        let err_bool = parsear_manifiesto(tipo_bool).expect_err("debe rechazar booleano en nombre");
        assert!(err_bool.contains("Línea 2"), "err: {}", err_bool);
        assert!(err_bool.contains("booleano"), "err: {}", err_bool);

        let cap_inv = "[proyecto]\nnombre = \"a\"\n[seguridad]\npermisos_permitidos = [\"consola\", \"teletransporte\"]\n";
        let err_cap = parsear_manifiesto(cap_inv).expect_err("debe rechazar capacidad inválida");
        assert!(err_cap.contains("Línea 4"), "err: {}", err_cap);
        assert!(err_cap.contains("teletransporte"), "err: {}", err_cap);

        let sintaxis = "[proyecto]\nnombre = \"sin cerrar\n";
        let err_sin = parsear_manifiesto(sintaxis).expect_err("debe rechazar cadena sin cerrar");
        assert!(err_sin.contains("Línea 2"), "err: {}", err_sin);
    }

    #[test]
    fn dotenv_y_precedencia_entorno() {
        let raw = r#"
# Comentario inicial
VACIA=
export API_HOST="127.0.0.1" # comentario tras comilla
export SECRETO='valor$literal\n'
CON_HASH=https://lux.dev/#v4
CON_COMENTARIO=42 # comentario en línea
ESCAPES="a\nb\t\"c\"\\"
"#;
        let parsed = parsear_dotenv(raw).expect(".env válido");
        assert_eq!(parsed.get("VACIA").map(String::as_str), Some(""));
        assert_eq!(
            parsed.get("API_HOST").map(String::as_str),
            Some("127.0.0.1")
        );
        assert_eq!(
            parsed.get("SECRETO").map(String::as_str),
            Some(r"valor$literal\n")
        );
        assert_eq!(
            parsed.get("CON_HASH").map(String::as_str),
            Some("https://lux.dev/#v4")
        );
        assert_eq!(parsed.get("CON_COMENTARIO").map(String::as_str), Some("42"));
        assert_eq!(
            parsed.get("ESCAPES").map(String::as_str),
            Some("a\nb\t\"c\"\\")
        );

        let invalido = "123_MAL=abc\n";
        let err = parsear_dotenv(invalido).expect_err("debe rechazar nombre inválido");
        assert!(err.contains("Línea 1"), "err: {}", err);

        // Verificar precedencia: env_archivo < [entorno] < [perfil.<nombre>.entorno]
        let tmp = std::env::temp_dir().join(format!("lux_manif_prec_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(
            tmp.join(".env"),
            "VAR_SOLO_ENV=desde_dotenv\nVAR_COMUN=desde_dotenv\nVAR_PERFIL=desde_dotenv\n",
        )
        .unwrap();
        let toml = r#"
[proyecto]
nombre = "prec"
env_archivo = ".env"

[entorno]
VAR_COMUN = "desde_entorno"
VAR_PERFIL = "desde_entorno"
VAR_SOLO_TOML = "desde_entorno"

[perfil.prod]

[perfil.prod.entorno]
VAR_PERFIL = "desde_perfil_prod"
VAR_SOLO_PROD = "solo_prod"
"#;
        let ruta_toml = tmp.join("lux.toml");
        fs::write(&ruta_toml, toml).unwrap();

        let (man, ruta_abs) = cargar_manifiesto_desde_archivo(&ruta_toml).unwrap();
        let cfg = resolver_proyecto(&man, &ruta_abs, Some("prod")).unwrap();
        assert_eq!(
            cfg.entorno.get("VAR_SOLO_ENV").map(String::as_str),
            Some("desde_dotenv")
        );
        assert_eq!(
            cfg.entorno.get("VAR_COMUN").map(String::as_str),
            Some("desde_entorno")
        );
        assert_eq!(
            cfg.entorno.get("VAR_PERFIL").map(String::as_str),
            Some("desde_perfil_prod")
        );
        assert_eq!(
            cfg.entorno.get("VAR_SOLO_TOML").map(String::as_str),
            Some("desde_entorno")
        );
        assert_eq!(
            cfg.entorno.get("VAR_SOLO_PROD").map(String::as_str),
            Some("solo_prod")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn seguridad_rechaza_path_traversal_y_permisos_no_autorizados() {
        let tmp = std::env::temp_dir().join(format!("lux_manif_trav_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        assert!(resolver_ruta_segura(&tmp, "../fuera.wasm", "salida").is_err());
        assert!(resolver_ruta_segura(&tmp, "sub/../../fuera.lux", "entrada").is_err());
        assert!(resolver_ruta_segura(&tmp, "/etc/passwd", "env_archivo").is_err());
        assert!(resolver_ruta_segura(&tmp, "dist/app.wasm", "salida").is_ok());

        let mut caps = Capacidades {
            consola: true,
            ..Capacidades::default()
        };
        caps.agregar_red(Some("example.com"));
        let err = validar_permisos_contra_politica(&caps, Some(&["consola".to_string()]))
            .expect_err("debe bloquear capacidad 'red'");
        assert!(err.contains("red"), "err: {}", err);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn servicio_parsea_salud_tcp_latido_y_ordenamiento_topologico_determinista() {
        let toml = r#"
[proyecto]
nombre = "daemons"

[[servicio]]
nombre = "api"
entrada = "api.lux"
salud_url = "http://127.0.0.1:8080/salud"
depende_de = ["worker", "broker"]
espera_dependencia_ms = 8000

[[servicio]]
nombre = "worker"
entrada = "worker.lux"
salud_latido = ".lux/latidos/worker.ts"
latido_ttl_ms = 12000
depende_de = ["broker"]

[[servicio]]
nombre = "broker"
entrada = "broker.lux"
salud_tcp = "127.0.0.1:1883"

[[servicio]]
nombre = "metricas"
entrada = "metricas.lux"
latido_ttl_ms = 5000
"#;
        let m = parsear_manifiesto(toml).expect("manifiesto válido con daemons no-HTTP");
        assert_eq!(m.servicios.len(), 4);

        let api = &m.servicios[0];
        assert_eq!(api.depende_de, vec!["worker", "broker"]);
        assert_eq!(api.espera_dependencia_ms, Some(8000));

        let worker = &m.servicios[1];
        assert_eq!(
            worker.salud_latido.as_deref(),
            Some(".lux/latidos/worker.ts")
        );
        assert_eq!(worker.latido_ttl_ms, Some(12000));
        assert_eq!(worker.depende_de, vec!["broker"]);
        assert_eq!(worker.espera_dependencia_ms, None);

        let broker = &m.servicios[2];
        assert_eq!(broker.salud_tcp.as_deref(), Some("127.0.0.1:1883"));

        let metricas = &m.servicios[3];
        assert_eq!(metricas.salud_latido, None);
        assert_eq!(metricas.latido_ttl_ms, Some(5000));

        // Orden determinista: broker (idx 2, deg 0) < metricas (idx 3, deg 0);
        // al procesar broker, worker (idx 1) queda con deg 0 < metricas (idx 3);
        // al procesar worker, api (idx 0) queda con deg 0 < metricas (idx 3).
        assert_eq!(
            m.orden_arranque_servicios,
            vec!["broker", "worker", "api", "metricas"]
        );

        // También validar IPv6 entre corchetes en salud_tcp
        let toml_v6 = r#"
[proyecto]
nombre = "v6"

[[servicio]]
nombre = "srv"
entrada = "srv.lux"
salud_tcp = "[::1]:9000"
"#;
        let mv6 = parsear_manifiesto(toml_v6).expect("IPv6 con corchetes válido");
        assert_eq!(mv6.servicios[0].salud_tcp.as_deref(), Some("[::1]:9000"));
    }

    #[test]
    fn servicio_rechaza_ciclos_autodep_inexistente_y_chequeos_invalidos() {
        // 1. Ciclo A -> B -> A
        let ciclo = r#"
[proyecto]
nombre = "ciclo"

[[servicio]]
nombre = "a"
entrada = "a.lux"
depende_de = ["b"]

[[servicio]]
nombre = "b"
entrada = "b.lux"
depende_de = ["a"]
"#;
        let err_ciclo = parsear_manifiesto(ciclo).expect_err("debe rechazar ciclo");
        assert!(err_ciclo.contains("Ciclo"), "err: {}", err_ciclo);
        assert!(
            err_ciclo.contains("a") && err_ciclo.contains("b"),
            "err: {}",
            err_ciclo
        );

        // 2. Auto-dependencia
        let autodep = r#"
[proyecto]
nombre = "autodep"

[[servicio]]
nombre = "a"
entrada = "a.lux"
depende_de = ["a"]
"#;
        let err_auto = parsear_manifiesto(autodep).expect_err("debe rechazar auto-dependencia");
        assert!(
            err_auto.contains("Auto-dependencia") || err_auto.contains("sí mismo"),
            "err: {}",
            err_auto
        );

        // 3. Dependencia inexistente
        let inexistente = r#"
[proyecto]
nombre = "inex"

[[servicio]]
nombre = "api"
entrada = "api.lux"
depende_de = ["fantasma"]
"#;
        let err_inex =
            parsear_manifiesto(inexistente).expect_err("debe rechazar dependencia inexistente");
        assert!(err_inex.contains("fantasma"), "err: {}", err_inex);

        // 4. Combinación de dos chequeos de salud en el mismo servicio
        for combo in [
            "salud_url = \"http://127.0.0.1:8080/salud\"\nsalud_tcp = \"127.0.0.1:8080\"",
            "salud_url = \"http://127.0.0.1:8080/salud\"\nsalud_latido = \".lux/latidos/a\"",
            "salud_tcp = \"127.0.0.1:1883\"\nsalud_latido = \".lux/latidos/a\"",
        ] {
            let toml = format!(
                "[proyecto]\nnombre = \"combo\"\n\n[[servicio]]\nnombre = \"s\"\nentrada = \"s.lux\"\n{}\n",
                combo
            );
            let err = parsear_manifiesto(&toml).expect_err("debe rechazar doble chequeo de salud");
            assert!(
                err.contains("mutuamente excluyentes"),
                "err inesperado: {}",
                err
            );
        }

        // 5. salud_tcp inválido, salud_latido vacío, latido_ttl_ms == 0
        for bad_tcp in [
            "127.0.0.1",
            ":1883",
            "127.0.0.1:0",
            "127.0.0.1:abc",
            "http://127.0.0.1:1883",
            "::1:1883",
            "127.0.0.1:+80",
        ] {
            let toml = format!(
                "[proyecto]\nnombre = \"tcp\"\n\n[[servicio]]\nnombre = \"s\"\nentrada = \"s.lux\"\nsalud_tcp = \"{}\"\n",
                bad_tcp
            );
            assert!(
                parsear_manifiesto(&toml).is_err(),
                "salud_tcp '{}' debió ser rechazado",
                bad_tcp
            );
        }

        let lat_vacio = "[proyecto]\nnombre = \"lat\"\n\n[[servicio]]\nnombre = \"s\"\nentrada = \"s.lux\"\nsalud_latido = \"   \"\n";
        assert!(parsear_manifiesto(lat_vacio).is_err());

        let ttl_cero = "[proyecto]\nnombre = \"ttl\"\n\n[[servicio]]\nnombre = \"s\"\nentrada = \"s.lux\"\nsalud_latido = \".lux/hb\"\nlatido_ttl_ms = 0\n";
        assert!(parsear_manifiesto(ttl_cero).is_err());
    }
    #[test]
    fn servicio_parsea_gracia_inicio_ms_opcional() {
        let toml = r#"
[proyecto]
nombre = "demo"

[[servicio]]
nombre = "api"
entrada = "main.lux"
salud_tcp = "127.0.0.1:9000"
gracia_inicio_ms = 3500
"#;
        let m = parsear_manifiesto(toml).expect("debe parsear gracia_inicio_ms");
        assert_eq!(m.servicios.len(), 1);
        assert_eq!(m.servicios[0].gracia_inicio_ms, Some(3500));

        let toml_invalido = r#"
[proyecto]
nombre = "demo"

[[servicio]]
nombre = "api"
entrada = "main.lux"
gracia_inicio_ms = "rapido"
"#;
        assert!(parsear_manifiesto(toml_invalido).is_err());
    }
    #[test]
    fn seguridad_parsea_firma_automatica_y_requerir_sello() {
        let toml = r#"
[proyecto]
nombre = "firmado"

[seguridad]
firmar = true
clave_firma = ".lux/ci.key"
autor_firma = "CARC3LT-CI"
requerir_sello = true
"#;
        let m = parsear_manifiesto(toml).expect("debe parsear [seguridad] de firma");
        assert!(m.seguridad.firmar);
        assert_eq!(m.seguridad.clave_firma.as_deref(), Some(".lux/ci.key"));
        assert_eq!(m.seguridad.autor_firma.as_deref(), Some("CARC3LT-CI"));
        assert!(m.seguridad.requerir_sello);

        let cfg = resolver_proyecto(&m, Path::new("/tmp/demo/lux.toml"), None).unwrap();
        assert!(cfg.firmar);
        assert_eq!(
            cfg.clave_firma,
            Some(PathBuf::from("/tmp/demo/.lux/ci.key"))
        );
        assert_eq!(cfg.autor_firma.as_deref(), Some("CARC3LT-CI"));
        assert!(cfg.requerir_sello);
    }

    #[test]
    fn boveda_y_permisos_bloqueados_en_manifiesto() {
        let toml = r#"
[proyecto]
nombre = "boveda_app"
entrada = "main.lux"

[construccion]
blindar = true
llave_archivo = ".lux/app.key"

[seguridad]
permisos_bloqueados = ["sistema", "docker"]

[[servicio]]
nombre = "api"
entrada = "api.luxb"
frase_env = "LUX_FRASE_API"
"#;
        let m = parsear_manifiesto(toml).expect("debe parsear [construccion] y boveda");
        assert_eq!(m.construccion.blindar, Some(true));
        assert_eq!(
            m.construccion.llave_archivo.as_deref(),
            Some(".lux/app.key")
        );
        assert_eq!(
            m.seguridad.permisos_bloqueados.as_deref(),
            Some(&["sistema".to_string(), "docker".to_string()][..])
        );
        assert_eq!(
            m.servicios[0].boveda.frase_env.as_deref(),
            Some("LUX_FRASE_API")
        );

        let cfg = resolver_proyecto(&m, Path::new("/tmp/demo/lux.toml"), None).unwrap();
        assert!(cfg.blindar);
        assert_eq!(
            cfg.llave_archivo,
            Some(PathBuf::from("/tmp/demo/.lux/app.key"))
        );

        let caps_ok = Capacidades {
            consola: true,
            ..Default::default()
        };
        assert!(validar_permisos_bloqueados(&caps_ok, cfg.permisos_bloqueados.as_deref()).is_ok());

        let mut caps_bad = Capacidades::default();
        caps_bad.agregar_sistema(None);
        let err = validar_permisos_bloqueados(&caps_bad, cfg.permisos_bloqueados.as_deref())
            .expect_err("debe bloquear capacidad prohibida");
        assert!(err.contains("sistema"), "{}", err);

        // Rechazar múltiples fuentes de credencial en el mismo bloque
        let toml_doble = r#"
[proyecto]
nombre = "mal"

[construccion]
blindar = true
llave_archivo = "a.key"
llave_env = "K_VAR"
"#;
        assert!(parsear_manifiesto(toml_doble).is_err());

        let toml_var_invalida = r#"
[proyecto]
nombre = "mal_var"
frase_env = "123NO"
"#;
        assert!(parsear_manifiesto(toml_var_invalida).is_err());

        // Soporte remoto en [proyecto], [perfil.*] y [[servicio]]
        let toml_remoto = r#"
[proyecto]
nombre = "boveda_remota"
entrada = "main.luxb"

[construccion]
blindar = true
llave_archivo = "local_compilar.key"

[seguridad]
llave_remota = "127.0.0.1:7443"
servidor_boveda_pub = "@0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
identidad_nodo = ".lux/nodo.key"

[[servicio]]
nombre = "api"
entrada = "api.luxb"
llave_remota = "10.0.0.5:7443"
servidor_boveda_pub = "@fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
relay_boveda = "127.0.0.1:7000"
"#;
        let m_rem = parsear_manifiesto(toml_remoto).expect("debe parsear configuracion remota");
        assert_eq!(
            m_rem.seguridad.boveda.llave_remota.as_deref(),
            Some("127.0.0.1:7443")
        );
        assert_eq!(
            m_rem.servicios[0].boveda.relay_boveda.as_deref(),
            Some("127.0.0.1:7000")
        );
        let cfg_rem = resolver_proyecto(&m_rem, Path::new("/tmp/demo/lux.toml"), None).unwrap();
        assert_eq!(
            cfg_rem.llave_archivo.as_deref(),
            Some(Path::new("/tmp/demo/local_compilar.key"))
        );
        assert!(cfg_rem.llave_remota.is_none());

        let toml_remoto_sin_pub = r#"
[proyecto]
nombre = "rem_invalido"
llave_remota = "127.0.0.1:7443"
"#;
        let m_sin_pub = parsear_manifiesto(toml_remoto_sin_pub).unwrap();
        assert!(resolver_proyecto(&m_sin_pub, Path::new("/tmp/demo/lux.toml"), None).is_err());

        let toml_mezcla = r#"
[proyecto]
nombre = "mezcla"
llave_archivo = "a.key"
llave_remota = "127.0.0.1:7443"
"#;
        assert!(parsear_manifiesto(toml_mezcla).is_err());
    }

    #[test]
    fn test_v471_manifiesto_rechaza_limites_cero() {
        let casos = [
            "[proyecto]\nnombre = \"x\"\n[limites]\nmax_memoria_mb = 0\n",
            "[proyecto]\nnombre = \"x\"\n[limites]\nmax_combustible = 0\n",
            "[proyecto]\nnombre = \"x\"\n[perfil.prod]\nmax_memoria_mb = 0\n",
            "[proyecto]\nnombre = \"x\"\n[perfil.prod]\nmax_combustible = 0\n",
        ];
        for toml in casos {
            assert!(
                parsear_manifiesto(toml).is_err(),
                "manifiesto con límite 0 debe rechazarse:\n{}",
                toml
            );
        }
    }

    #[test]
    fn test_v500_manifiesto_target_edge_y_precedencia() {
        let toml_def = "[proyecto]\nnombre = \"base\"\n";
        let m_def = parsear_manifiesto(toml_def).unwrap();
        assert_eq!(
            m_def.proyecto.target,
            crate::codegen::TargetCompilacion::Wasm
        );
        let cfg_def = resolver_proyecto(&m_def, Path::new("/tmp/p/lux.toml"), None).unwrap();
        assert_eq!(cfg_def.target, crate::codegen::TargetCompilacion::Wasm);

        let toml_edge = r#"
[proyecto]
nombre = "edge_app"
entrada = "src/main.lux"
salida = "dist/app.wasm"
target = "edge"

[perfil.nativo]
target = "wasm"

[perfil.worker]
target = "edge"
"#;
        let m_edge = parsear_manifiesto(toml_edge).expect("debe parsear target edge");
        let cfg_edge = resolver_proyecto(&m_edge, Path::new("/tmp/p/lux.toml"), None).unwrap();
        assert_eq!(cfg_edge.target, crate::codegen::TargetCompilacion::Edge);

        let cfg_nat =
            resolver_proyecto(&m_edge, Path::new("/tmp/p/lux.toml"), Some("nativo")).unwrap();
        assert_eq!(cfg_nat.target, crate::codegen::TargetCompilacion::Wasm);

        let toml_cons = r#"
[proyecto]
nombre = "edge_cons"

[construccion]
target = "edge"
"#;
        let m_cons = parsear_manifiesto(toml_cons).expect("debe aceptar target en [construccion]");
        let cfg_cons = resolver_proyecto(&m_cons, Path::new("/tmp/p/lux.toml"), None).unwrap();
        assert_eq!(cfg_cons.target, crate::codegen::TargetCompilacion::Edge);

        let toml_bad = "[proyecto]\nnombre = \"bad\"\ntarget = \"desconocido\"\n";
        let err = parsear_manifiesto(toml_bad).expect_err("target inválido debe fallar");
        assert!(err.contains("Target desconocido"), "{}", err);
    }

    #[test]
    fn test_v500_deps_parseo_y_validacion_fail_closed() {
        let hash_valido = "A".repeat(64);
        let toml_ok = format!(
            r#"
[proyecto]
nombre = "app_deps"

[dependencias.fechas]
ruta = "libs/fechas.lux"

[dependencias.logger]
ruta = "libs/logger.lux"
sha256 = "{hash}"
permisos = ["consola", "tiempo"]

[dependencias.remota]
url = "https://paquetes.ejemplo.org/remota.lux"
sha256 = "{hash}"
"#,
            hash = hash_valido
        );
        let m = parsear_manifiesto(&toml_ok).expect("debe parsear [dependencias.*]");
        assert_eq!(m.dependencias.len(), 3);

        // Por defecto permisos = [] (caja cerrada pura / fail-closed)
        let d_fechas = m.dependencias.get("fechas").unwrap();
        assert!(d_fechas.permisos.is_empty());
        assert_eq!(d_fechas.ruta.as_deref(), Some("libs/fechas.lux"));

        let d_logger = m.dependencias.get("logger").unwrap();
        assert_eq!(d_logger.permisos, vec!["consola", "tiempo"]);
        assert_eq!(d_logger.sha256.as_deref(), Some("a".repeat(64).as_str()));

        let res = resolver_proyecto(&m, Path::new("/tmp/proy/lux.toml"), None).unwrap();
        assert_eq!(
            res.dependencias["fechas"].archivo_local,
            PathBuf::from("/tmp/proy/libs/fechas.lux")
        );
        assert_eq!(
            res.dependencias["remota"].archivo_local,
            PathBuf::from("/tmp/proy/.lux_cache/remota.lux")
        );

        // Rechazar dependencia sin ruta ni url
        assert!(parsear_manifiesto(
            "[proyecto]\nnombre = \"x\"\n[dependencias.vacia]\npermisos = []\n"
        )
        .is_err());

        // Rechazar ruta y url simultáneas
        assert!(parsear_manifiesto(
            &format!(
                "[proyecto]\nnombre = \"x\"\n[dependencias.doble]\nruta = \"a.lux\"\nurl = \"https://ejemplo.org/a.lux\"\nsha256 = \"{}\"\n",
                "b".repeat(64)
            )
        )
        .is_err());

        // Rechazar url sin sha256
        let err_url_sin_sha = parsear_manifiesto(
            "[proyecto]\nnombre = \"x\"\n[dependencias.rem]\nurl = \"https://ejemplo.org/a.lux\"\n",
        )
        .unwrap_err();
        assert!(err_url_sin_sha.contains("sha256"), "{}", err_url_sin_sha);

        // Rechazar permiso desconocido
        let err_perm = parsear_manifiesto(
            "[proyecto]\nnombre = \"x\"\n[dependencias.badp]\nruta = \"a.lux\"\npermisos = [\"superpoder\"]\n",
        )
        .unwrap_err();
        assert!(err_perm.contains("superpoder"), "{}", err_perm);

        // Rechazar sha256 inválido
        assert!(parsear_manifiesto(
            "[proyecto]\nnombre = \"x\"\n[dependencias.badsha]\nruta = \"a.lux\"\nsha256 = \"1234\"\n"
        )
        .is_err());

        // Rechazar traversal en ruta de dependencia
        let m_trav = parsear_manifiesto(
            "[proyecto]\nnombre = \"x\"\n[dependencias.trav]\nruta = \"../fuera.lux\"\n",
        )
        .unwrap();
        assert!(resolver_proyecto(&m_trav, Path::new("/tmp/proy/lux.toml"), None).is_err());
    }
}

#[cfg(test)]
mod tests_vpn_v502 {
    use super::*;

    #[test]
    fn modo_vpn_requiere_autorizacion_explicita() {
        let mut vpn = Capacidades::default();
        vpn.agregar_red(Some("vpn"));
        assert!(vpn.red_vpn());
        assert!(capacidades_solicitadas(&vpn).contains(&"vpn"));

        // Política: "red" sola NO concede el modo VPN; hace falta "vpn".
        let solo_red = vec!["red".to_string()];
        let err = validar_permisos_contra_politica(&vpn, Some(&solo_red)).unwrap_err();
        assert!(err.contains("vpn"), "{}", err);
        let con_vpn = vec!["red".to_string(), "vpn".to_string()];
        assert!(validar_permisos_contra_politica(&vpn, Some(&con_vpn)).is_ok());
        // Y se puede prohibir explícitamente.
        let bloqueados = vec!["vpn".to_string()];
        assert!(validar_permisos_bloqueados(&vpn, Some(&bloqueados)).is_err());

        // `pide red` sin lista (internet pública) no necesita "vpn".
        let mut publico = Capacidades::default();
        publico.agregar_red(None);
        assert!(!publico.red_vpn());
        assert!(validar_permisos_contra_politica(&publico, Some(&solo_red)).is_ok());

        // Atenuación: no se puede escalar a "vpn" desde un límite de red pública.
        assert!(vpn.es_subconjunto_de(&publico).is_err());
        let mut limite_vpn = Capacidades::default();
        limite_vpn.agregar_red(Some("vpn"));
        assert!(vpn.es_subconjunto_de(&limite_vpn).is_ok());
    }

    #[test]
    fn vpn_es_un_permiso_valido_del_manifiesto() {
        assert!(CAPACIDADES_VALIDAS.contains(&"vpn"));
        assert!(CAPACIDADES_VALIDAS.contains(&"red"));
    }
}
