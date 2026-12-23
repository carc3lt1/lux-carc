//! Validador de capacidades `pide ebpf "..."` y contrato de Ring 0 para Linux 6.6+.

use std::collections::HashSet;

use crate::ast::Sentencia;
use crate::ebpf::isa::helpers;

/// Longitud máxima del nombre de un objeto BPF en Linux (`BPF_OBJ_NAME_LEN - 1`).
pub const MAX_NOMBRE_BPF: usize = 15;
const TAMANO_PAGINA: u32 = 4096;
const MAX_ENTRADAS_DEFECTO_ARRAY: u32 = 1024;
const MAX_ENTRADAS_DEFECTO_HASH: u32 = 4096;
const RINGBUF_DEFECTO_KB: u32 = 256;

/// Tipo de programa eBPF (`enum bpf_prog_type` de Linux).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TipoProgramaBpf {
    Kprobe = 2,
    Tracepoint = 5,
    Xdp = 6,
}

/// Punto de enganche declarado por el programa Lux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngancheBpf {
    Tracepoint { categoria: String, evento: String },
    Kprobe { simbolo: String },
    Xdp { interfaz: Option<String> },
}

impl EngancheBpf {
    pub fn tipo_programa(&self) -> TipoProgramaBpf {
        match self {
            Self::Tracepoint { .. } => TipoProgramaBpf::Tracepoint,
            Self::Kprobe { .. } => TipoProgramaBpf::Kprobe,
            Self::Xdp { .. } => TipoProgramaBpf::Xdp,
        }
    }
}

/// Tipo de mapa BPF (`enum bpf_map_type` de Linux).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum TipoMapaBpf {
    Hash = 1,
    Array = 2,
    RingBuf = 27,
}

/// Descriptor validado de un mapa compartido entre Ring 0 y el runtime de Lux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DescriptorMapa {
    pub nombre: String,
    pub tipo: TipoMapaBpf,
    pub key_size: u32,
    pub value_size: u32,
    pub max_entries: u32,
}

/// Contrato completo verificado antes de generar bytecode eBPF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContratoEbpf {
    pub enganche: EngancheBpf,
    pub mapas: Vec<DescriptorMapa>,
    pub log_habilitado: bool,
}

impl ContratoEbpf {
    pub fn tipo_programa(&self) -> TipoProgramaBpf {
        self.enganche.tipo_programa()
    }

    pub fn mapa(&self, nombre: &str) -> Option<&DescriptorMapa> {
        self.mapas.iter().find(|m| m.nombre == nombre)
    }

    pub fn tiene_mapas_kv(&self) -> bool {
        self.mapas
            .iter()
            .any(|m| matches!(m.tipo, TipoMapaBpf::Array | TipoMapaBpf::Hash))
    }

    pub fn tiene_ringbuf(&self) -> bool {
        self.mapas.iter().any(|m| m.tipo == TipoMapaBpf::RingBuf)
    }

    /// Indica si el contrato `pide ebpf` autoriza emitir `BpfInsn::call(helper_id)`.
    pub fn helper_permitido(&self, helper_id: i32) -> bool {
        match helper_id {
            helpers::KTIME_GET_NS | helpers::GET_SMP_PROCESSOR_ID => true,
            helpers::TRACE_PRINTK => self.log_habilitado,
            helpers::MAP_LOOKUP_ELEM | helpers::MAP_UPDATE_ELEM | helpers::MAP_DELETE_ELEM => {
                self.tiene_mapas_kv()
            }
            helpers::RINGBUF_RESERVE | helpers::RINGBUF_SUBMIT | helpers::RINGBUF_DISCARD => {
                self.tiene_ringbuf()
            }
            helpers::GET_CURRENT_PID_TGID
            | helpers::GET_CURRENT_UID_GID
            | helpers::GET_CURRENT_COMM => {
                matches!(
                    self.tipo_programa(),
                    TipoProgramaBpf::Tracepoint | TipoProgramaBpf::Kprobe
                )
            }
            _ => false,
        }
    }
}

/// Extrae y valida todas las declaraciones `pide` de un bloque de sentencias Lux
/// para compilación hacia el objetivo eBPF.
pub fn analizar_capacidades_ebpf(sentencias: &[Sentencia]) -> Result<ContratoEbpf, String> {
    let mut enganche: Option<EngancheBpf> = None;
    let mut mapas: Vec<DescriptorMapa> = Vec::new();
    let mut nombres_mapas: HashSet<String> = HashSet::new();
    let mut log_habilitado = false;

    for s in sentencias {
        let Sentencia::Pide {
            capacidad,
            recurso,
            linea,
        } = s
        else {
            continue;
        };

        if capacidad != "ebpf" {
            return Err(format!(
                "Línea {}: el permiso 'pide {}' no existe en modo eBPF (Ring 0); usa únicamente declaraciones 'pide ebpf \"...\"'",
                linea, capacidad
            ));
        }

        let spec = recurso
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                format!(
                    "Línea {}: 'pide ebpf' requiere un recurso explícito (ej. \"traza:sched/sched_process_exec\" o \"mapa:execs\")",
                    linea
                )
            })?;

        if spec == "log" {
            log_habilitado = true;
            continue;
        }

        if spec == "xdp" {
            fijar_enganche(&mut enganche, EngancheBpf::Xdp { interfaz: None }, *linea)?;
            continue;
        }

        let (prefijo, resto) = spec.split_once(':').ok_or_else(|| {
            format!(
                "Línea {}: recurso eBPF desconocido '{}'. Formatos válidos: traza:<cat/ev>, kprobe:<simbolo>, xdp[:<iface>], mapa:<nombre>[:<max>], mapa_hash:<nombre>[:<max>], ringbuf:<nombre>[:<kb>], log",
                linea, spec
            )
        })?;

        match prefijo {
            "traza" => {
                let (cat, ev) = validar_tracepoint(resto, *linea)?;
                fijar_enganche(
                    &mut enganche,
                    EngancheBpf::Tracepoint {
                        categoria: cat,
                        evento: ev,
                    },
                    *linea,
                )?;
            }
            "kprobe" => {
                validar_ident_kernel(resto, "símbolo kprobe", *linea)?;
                fijar_enganche(
                    &mut enganche,
                    EngancheBpf::Kprobe {
                        simbolo: resto.to_string(),
                    },
                    *linea,
                )?;
            }
            "xdp" => {
                validar_ident_kernel(resto, "interfaz XDP", *linea)?;
                fijar_enganche(
                    &mut enganche,
                    EngancheBpf::Xdp {
                        interfaz: Some(resto.to_string()),
                    },
                    *linea,
                )?;
            }
            "mapa" | "mapa_array" => {
                let (nombre, max_entries) =
                    parsear_mapa_kv(resto, MAX_ENTRADAS_DEFECTO_ARRAY, *linea)?;
                registrar_mapa(
                    &mut mapas,
                    &mut nombres_mapas,
                    DescriptorMapa {
                        nombre,
                        tipo: TipoMapaBpf::Array,
                        key_size: 4,
                        value_size: 8,
                        max_entries,
                    },
                    *linea,
                )?;
            }
            "mapa_hash" => {
                let (nombre, max_entries) =
                    parsear_mapa_kv(resto, MAX_ENTRADAS_DEFECTO_HASH, *linea)?;
                registrar_mapa(
                    &mut mapas,
                    &mut nombres_mapas,
                    DescriptorMapa {
                        nombre,
                        tipo: TipoMapaBpf::Hash,
                        key_size: 8,
                        value_size: 8,
                        max_entries,
                    },
                    *linea,
                )?;
            }
            "ringbuf" => {
                let (nombre, tam_kb) = parsear_mapa_kv(resto, RINGBUF_DEFECTO_KB, *linea)?;
                let tam_bytes = tam_kb.checked_mul(1024).ok_or_else(|| {
                    format!("Línea {}: tamaño de ringbuf demasiado grande", linea)
                })?;
                if tam_bytes < TAMANO_PAGINA
                    || tam_bytes % TAMANO_PAGINA != 0
                    || !tam_bytes.is_power_of_two()
                {
                    return Err(format!(
                        "Línea {}: el tamaño de ringbuf ({} KB) debe ser múltiplo de 4 KB y potencia de 2 (ej. 4, 16, 64, 256)",
                        linea, tam_kb
                    ));
                }
                registrar_mapa(
                    &mut mapas,
                    &mut nombres_mapas,
                    DescriptorMapa {
                        nombre,
                        tipo: TipoMapaBpf::RingBuf,
                        key_size: 0,
                        value_size: 0,
                        max_entries: tam_bytes,
                    },
                    *linea,
                )?;
            }
            otro => {
                return Err(format!(
                    "Línea {}: tipo de recurso eBPF no soportado '{}'",
                    linea, otro
                ));
            }
        }
    }

    let enganche = enganche.ok_or_else(|| {
        "El programa eBPF debe declarar un punto de enganche (ej. 'pide ebpf \"traza:sched/sched_process_exec\"')".to_string()
    })?;

    Ok(ContratoEbpf {
        enganche,
        mapas,
        log_habilitado,
    })
}

fn fijar_enganche(
    actual: &mut Option<EngancheBpf>,
    nuevo: EngancheBpf,
    linea: usize,
) -> Result<(), String> {
    if actual.is_some() {
        return Err(format!(
            "Línea {}: un módulo eBPF solo puede declarar un punto de enganche por archivo",
            linea
        ));
    }
    *actual = Some(nuevo);
    Ok(())
}

fn registrar_mapa(
    mapas: &mut Vec<DescriptorMapa>,
    nombres: &mut HashSet<String>,
    desc: DescriptorMapa,
    linea: usize,
) -> Result<(), String> {
    if !nombres.insert(desc.nombre.clone()) {
        return Err(format!(
            "Línea {}: el mapa eBPF '{}' ya fue declarado",
            linea, desc.nombre
        ));
    }
    mapas.push(desc);
    Ok(())
}

fn validar_tracepoint(spec: &str, linea: usize) -> Result<(String, String), String> {
    let mut partes = spec.split('/');
    let cat = partes.next().unwrap_or("");
    let ev = partes.next().unwrap_or("");
    if cat.is_empty() || ev.is_empty() || partes.next().is_some() {
        return Err(format!(
            "Línea {}: tracepoint inválido '{}'; usa formato 'categoria/evento' (ej. 'sched/sched_process_exec')",
            linea, spec
        ));
    }
    validar_ident_kernel(cat, "categoría de tracepoint", linea)?;
    validar_ident_kernel(ev, "evento de tracepoint", linea)?;
    Ok((cat.to_string(), ev.to_string()))
}

fn validar_ident_kernel(s: &str, etiqueta: &str, linea: usize) -> Result<(), String> {
    let valido = !s.is_empty()
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !valido {
        return Err(format!(
            "Línea {}: {} inválido '{}'",
            linea, etiqueta, s
        ));
    }
    Ok(())
}

fn parsear_mapa_kv(spec: &str, defecto: u32, linea: usize) -> Result<(String, u32), String> {
    let (nombre, cantidad) = match spec.split_once(':') {
        Some((n, num_str)) => {
            let num: u32 = num_str.parse().map_err(|_| {
                format!(
                    "Línea {}: tamaño de mapa inválido '{}' en '{}'",
                    linea, num_str, spec
                )
            })?;
            if num == 0 {
                return Err(format!(
                    "Línea {}: el tamaño del mapa '{}' debe ser mayor que 0",
                    linea, n
                ));
            }
            (n, num)
        }
        None => (spec, defecto),
    };

    let nombre_ok = !nombre.is_empty()
        && nombre.len() <= MAX_NOMBRE_BPF
        && nombre
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !nombre_ok {
        return Err(format!(
            "Línea {}: nombre de mapa inválido '{}' (solo ASCII alfanumérico/'_', máximo {} caracteres)",
            linea, nombre, MAX_NOMBRE_BPF
        ));
    }
    Ok((nombre.to_string(), cantidad))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pide(cap: &str, rec: Option<&str>, linea: usize) -> Sentencia {
        Sentencia::Pide {
            capacidad: cap.to_string(),
            recurso: rec.map(str::to_string),
            linea,
        }
    }

    #[test]
    fn contrato_valido_tracepoint_con_mapas_y_ringbuf() {
        let sents = vec![
            pide("ebpf", Some("traza:sched/sched_process_exec"), 1),
            pide("ebpf", Some("mapa:execs:16"), 2),
            pide("ebpf", Some("mapa_hash:por_uid"), 3),
            pide("ebpf", Some("ringbuf:eventos:64"), 4),
        ];

        let c = analizar_capacidades_ebpf(&sents).expect("contrato válido");
        assert_eq!(c.tipo_programa(), TipoProgramaBpf::Tracepoint);
        assert_eq!(c.mapas.len(), 3);
        assert_eq!(c.mapa("execs").unwrap().max_entries, 16);
        assert_eq!(c.mapa("por_uid").unwrap().tipo, TipoMapaBpf::Hash);
        assert_eq!(c.mapa("eventos").unwrap().max_entries, 64 * 1024);
        assert!(!c.log_habilitado);

        assert!(c.helper_permitido(helpers::MAP_LOOKUP_ELEM));
        assert!(c.helper_permitido(helpers::GET_CURRENT_UID_GID));
        assert!(c.helper_permitido(helpers::RINGBUF_RESERVE));
        assert!(!c.helper_permitido(helpers::TRACE_PRINTK));
    }

    #[test]
    fn xdp_bloquea_helpers_de_proceso_y_mapas_no_declarados() {
        let sents = vec![pide("ebpf", Some("xdp:wlan0"), 1)];
        let c = analizar_capacidades_ebpf(&sents).expect("contrato xdp válido");

        assert_eq!(c.tipo_programa(), TipoProgramaBpf::Xdp);
        assert!(c.helper_permitido(helpers::KTIME_GET_NS));
        assert!(!c.helper_permitido(helpers::GET_CURRENT_PID_TGID));
        assert!(!c.helper_permitido(helpers::MAP_LOOKUP_ELEM));
    }

    #[test]
    fn rechaza_permisos_de_userspace_y_comodines() {
        let err = analizar_capacidades_ebpf(&[
            pide("ebpf", Some("traza:sched/sched_process_exec"), 1),
            pide("consola", None, 2),
        ])
        .unwrap_err();
        assert!(err.contains("pide consola"));

        let err2 = analizar_capacidades_ebpf(&[pide("ebpf", None, 1)]).unwrap_err();
        assert!(err2.contains("recurso explícito"));
    }

    #[test]
    fn rechaza_path_traversal_en_tracepoint() {
        let err = analizar_capacidades_ebpf(&[pide("ebpf", Some("traza:../etc/passwd"), 1)])
            .unwrap_err();
        assert!(err.contains("tracepoint inválido"));
    }

    #[test]
    fn rechaza_doble_enganche_mapa_duplicado_y_ringbuf_no_potencia_de_dos() {
        let err = analizar_capacidades_ebpf(&[
            pide("ebpf", Some("traza:sched/sched_process_exec"), 1),
            pide("ebpf", Some("kprobe:do_sys_openat2"), 2),
        ])
        .unwrap_err();
        assert!(err.contains("un punto de enganche"));

        let err_dup = analizar_capacidades_ebpf(&[
            pide("ebpf", Some("traza:sched/sched_process_exec"), 1),
            pide("ebpf", Some("mapa:conteo"), 2),
            pide("ebpf", Some("mapa_hash:conteo"), 3),
        ])
        .unwrap_err();
        assert!(err_dup.contains("ya fue declarado"));

        let err_rb = analizar_capacidades_ebpf(&[
            pide("ebpf", Some("traza:sched/sched_process_exec"), 1),
            pide("ebpf", Some("ringbuf:ev:12"), 2),
        ])
        .unwrap_err();
        assert!(err_rb.contains("potencia de 2"));
    }
}
