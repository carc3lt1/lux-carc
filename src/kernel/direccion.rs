use super::*;
use std::fmt;

/// Espacios reservados del direccionamiento lógico `lux://<espacio>/<ruta>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EspacioKernel {
    Sistema,
    Proc,
    Mem,
    Servicio,
    Red,
}

impl EspacioKernel {
    pub fn desde_str(s: &str) -> Option<Self> {
        match s {
            "sistema" => Some(Self::Sistema),
            "proc" => Some(Self::Proc),
            "mem" => Some(Self::Mem),
            "servicio" => Some(Self::Servicio),
            "red" => Some(Self::Red),
            _ => None,
        }
    }

    pub fn como_str(&self) -> &'static str {
        match self {
            Self::Sistema => "sistema",
            Self::Proc => "proc",
            Self::Mem => "mem",
            Self::Servicio => "servicio",
            Self::Red => "red",
        }
    }
}

/// Dirección validada del microkernel: PID directo (`@1`) o URI lógica (`lux://proc/auth`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DireccionKernel {
    Pid(u64),
    Logica {
        espacio: EspacioKernel,
        ruta: String,
    },
}

impl DireccionKernel {
    pub fn parsear(entrada: &str) -> Result<Self, String> {
        let limpia = entrada.trim();
        if limpia.is_empty() {
            return Err("La dirección del kernel no puede estar vacía".to_string());
        }
        if limpia.contains('\0') || limpia.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(format!(
                "Dirección de kernel inválida (contiene caracteres de control o espacios): '{}'",
                entrada
            ));
        }

        if let Some(pid_str) = limpia.strip_prefix('@') {
            let pid: u64 = pid_str
                .parse()
                .map_err(|_| format!("PID inválido en dirección '{}'", entrada))?;
            if pid == 0 {
                return Err("El PID @0 está reservado exclusivamente al núcleo".to_string());
            }
            return Ok(Self::Pid(pid));
        }

        let resto = limpia.strip_prefix("lux://").ok_or_else(|| {
            format!(
                "Dirección inválida '{}': debe iniciar con 'lux://' o '@<pid>'",
                entrada
            )
        })?;

        let mut partes = resto.splitn(2, '/');
        let espacio_str = partes.next().unwrap_or("");
        let espacio = EspacioKernel::desde_str(espacio_str).ok_or_else(|| {
            format!(
                "Espacio de kernel desconocido '{}' en '{}' (válidos: sistema, proc, mem, servicio, red)",
                espacio_str, entrada
            )
        })?;

        let ruta_cruda = partes.next().unwrap_or("").trim_end_matches('/');
        if ruta_cruda.is_empty() {
            return Err(format!(
                "La dirección '{}' debe especificar una ruta después de 'lux://{}/'",
                entrada, espacio_str
            ));
        }

        let mut segmentos = Vec::new();
        for (idx, seg) in ruta_cruda.split('/').enumerate() {
            if seg.is_empty() || seg == "." || seg == ".." {
                return Err(format!(
                    "Segmento de ruta prohibido '{}' en dirección '{}'",
                    seg, entrada
                ));
            }
            let permitido = if espacio == EspacioKernel::Red && idx == 0 {
                seg.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
                    && !seg.starts_with(':')
                    && !seg.ends_with(':')
            } else {
                seg.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            };
            if !permitido {
                return Err(format!(
                    "Caracteres no permitidos en segmento '{}' de dirección '{}'",
                    seg, entrada
                ));
            }
            segmentos.push(seg);
        }

        Ok(Self::Logica {
            espacio,
            ruta: segmentos.join("/"),
        })
    }

    /// Extrae (host:puerto, destino_remoto_canonico) si la dirección pertenece a lux://red/*.
    pub fn extraer_destino_remoto(&self) -> Result<Option<(String, String)>, String> {
        let Self::Logica {
            espacio: EspacioKernel::Red,
            ruta,
        } = self
        else {
            return Ok(None);
        };
        let mut partes = ruta.splitn(2, '/');
        let nodo = partes.next().unwrap_or("");
        let resto = partes.next().unwrap_or("");
        if nodo.is_empty() || !nodo.contains(':') {
            return Err(format!(
                "Nodo remoto inválido '{}' en '{}': usa formato 'host:puerto'",
                nodo,
                self.canonica()
            ));
        }
        if resto.is_empty() {
            return Err(format!(
                "Falta la ruta destino remota después del nodo en '{}'",
                self.canonica()
            ));
        }
        let destino_remoto = Self::parsear(&format!("lux://{}", resto))?;
        if matches!(
            destino_remoto,
            Self::Logica {
                espacio: EspacioKernel::Red,
                ..
            }
        ) {
            return Err(
                "No se permite encadenar saltos 'lux://red/*' dentro de 'lux://red/*'".to_string(),
            );
        }
        Ok(Some((nodo.to_string(), destino_remoto.canonica())))
    }

    pub fn canonica(&self) -> String {
        match self {
            Self::Pid(pid) => format!("@{}", pid),
            Self::Logica { espacio, ruta } => format!("lux://{}/{}", espacio.como_str(), ruta),
        }
    }
}

impl fmt::Display for DireccionKernel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.canonica())
    }
}

/// Evalúa si una dirección destino está autorizada por una lista de prefijos/comodines
/// (ej. `"lux://proc/*"`, `"lux://mem/audio"`, `"*"`).
pub fn direccion_autorizada(destino: &str, patrones: &[String], acceso_libre: bool) -> bool {
    if acceso_libre {
        return true;
    }
    let Ok(dest) = DireccionKernel::parsear(destino) else {
        return false;
    };
    let canon = dest.canonica();
    for patron in patrones {
        let p = patron.trim();
        if p == "*" || p == "lux://*" || p == canon {
            return true;
        }
        if let Some(prefijo) = p.strip_suffix('*') {
            if canon.starts_with(prefijo) {
                return true;
            }
        }
    }
    false
}

pub(super) fn parsear_prefijo_montaje(
    entrada: &str,
    permitir_pid: bool,
) -> Result<(Option<EspacioKernel>, String), String> {
    let limpia = entrada.trim().trim_end_matches('/');
    if limpia.is_empty() {
        return Err("La dirección del montaje no puede estar vacía".to_string());
    }
    if limpia.starts_with('@') {
        if !permitir_pid {
            return Err("No se puede montar un alias sobre un PID físico '@<pid>'".to_string());
        }
        let dir = DireccionKernel::parsear(limpia)?;
        return Ok((None, dir.canonica()));
    }
    if let Some(resto) = limpia.strip_prefix("lux://") {
        if !resto.contains('/') {
            let espacio = EspacioKernel::desde_str(resto).ok_or_else(|| {
                format!(
                    "Espacio de kernel desconocido '{}' en '{}' (válidos: sistema, proc, mem, servicio, red)",
                    resto, entrada
                )
            })?;
            return Ok((Some(espacio), format!("lux://{}", espacio.como_str())));
        }
    }
    let dir = DireccionKernel::parsear(limpia)?;
    let espacio = match &dir {
        DireccionKernel::Logica { espacio, .. } => Some(*espacio),
        DireccionKernel::Pid(_) => None,
    };
    Ok((espacio, dir.canonica()))
}

pub(super) fn resolver_un_salto(tabla: &HashMap<String, String>, actual: &str) -> Option<String> {
    if let Some(exacto) = tabla.get(actual) {
        return Some(exacto.clone());
    }
    // Resolución por prefijo más largo (estilo Plan 9):
    // ej. montaje "lux://servicio" -> "lux://proc" traduce "lux://servicio/auth" -> "lux://proc/auth"
    let mut mejor_prefijo: Option<(&str, &str)> = None;
    for (alias, destino) in tabla {
        if actual.starts_with(alias.as_str())
            && actual.as_bytes().get(alias.len()) == Some(&b'/')
            && mejor_prefijo
                .map(|(p, _)| alias.len() > p.len())
                .unwrap_or(true)
        {
            mejor_prefijo = Some((alias.as_str(), destino.as_str()));
        }
    }
    let (prefijo, destino) = mejor_prefijo?;
    let sufijo = &actual[prefijo.len()..]; // incluye '/' inicial
    Some(format!("{}{}", destino, sufijo))
}
