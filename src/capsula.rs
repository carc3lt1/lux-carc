#![allow(dead_code)]

use crate::ast::Capacidades;
use crate::ejecutor::{ejecutar_wasm_capturado_con_limites, LimitesEjecucion};
use crate::luxnet::{DireccionLuxNet, IdentidadLux, LibretaLux, TAM_CLAVE_PUB};
use crate::lxp::{
    CanalLxp, EstadoLxp, ManejadorLxp, PeticionLxp, RespuestaLxp, ServidorLxp, VerboLxp,
};
use crate::relay::AgenteRelay;
use crate::{compilar_fuente, inspeccionar_wasm};
use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Duration;

pub const MIME_LUX_DOC: &str = "text/lux";
pub const MIME_LUX_WASM: &str = "application/vnd.lux.wasm";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NivelRiesgoCapsula {
    Puro,
    Seguro,
    Sensible,
}

impl NivelRiesgoCapsula {
    pub fn etiqueta(self) -> &'static str {
        match self {
            Self::Puro => "PURO (0 imports, caja cerrada)",
            Self::Seguro => "SEGURO (solo consola/tiempo/cripto)",
            Self::Sensible => "SENSIBLE (requiere aprobación)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AuditoriaCapsula {
    pub tamano_bytes: usize,
    pub firma_lux: Option<String>,
    pub permisos_texto: Option<String>,
    pub permisos_sensibles: Vec<String>,
    pub imports: Vec<String>,
    pub riesgo: NivelRiesgoCapsula,
    pub capacidades: Capacidades,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoliticaCapsula {
    SoloSeguras,
    PermitirTodo,
    SoloAuditar,
}

#[derive(Debug, Clone)]
pub enum ContenidoNavegado {
    Texto {
        tipo_contenido: String,
        cuerpo: String,
    },
    CapsulaWasm {
        auditoria: Box<AuditoriaCapsula>,
        wasm_bytes: Vec<u8>,
        ejecutada: bool,
        requiere_aprobacion: bool,
        salida: Option<String>,
    },
    Binario {
        tipo_contenido: String,
        bytes: Vec<u8>,
    },
}

#[derive(Debug, Clone)]
pub struct ResultadoNavegacion {
    pub par_remoto_id: String,
    pub ruta: String,
    pub estado: EstadoLxp,
    pub contenido: ContenidoNavegado,
}

#[derive(Debug, Clone)]
struct RecursoPublicado {
    tipo_contenido: String,
    bytes: Vec<u8>,
    resumen_permisos: Option<String>,
}

// ==================== 1. AUDITORÍA DE CÁPSULAS WASM ====================

pub fn auditar_capsula_wasm(bytes: &[u8]) -> Result<AuditoriaCapsula, String> {
    let reporte = inspeccionar_wasm(bytes)?;
    if !reporte.inconsistencias_permisos.is_empty() {
        return Err(format!(
            "Cápsula WASM rechazada por manipulación o inconsistencia de capacidades: {}",
            reporte.inconsistencias_permisos.join("; ")
        ));
    }
    let capacidades = Capacidades::desde_permisos(reporte.permisos_lux.as_deref());

    let mut permisos_sensibles = Vec::new();
    if let Some(ref texto_permisos) = reporte.permisos_lux {
        for raw in texto_permisos.split(',') {
            let item = raw.trim();
            if item.is_empty() || item.eq_ignore_ascii_case("ninguno") {
                continue;
            }
            let nombre_base = item
                .split(['=', ':', '('])
                .next()
                .unwrap_or(item)
                .trim()
                .to_ascii_lowercase();
            let es_seguro = matches!(nombre_base.as_str(), "consola" | "tiempo" | "cripto");
            if !es_seguro {
                permisos_sensibles.push(item.to_string());
            }
        }
    } else if !reporte.imports.is_empty() {
        permisos_sensibles.push("binario_sin_metadatos_lux".to_string());
    }

    let riesgo = if !permisos_sensibles.is_empty() {
        NivelRiesgoCapsula::Sensible
    } else if reporte.imports.is_empty() {
        NivelRiesgoCapsula::Puro
    } else {
        NivelRiesgoCapsula::Seguro
    };

    Ok(AuditoriaCapsula {
        tamano_bytes: reporte.tamano,
        firma_lux: reporte.firma_lux,
        permisos_texto: reporte.permisos_lux,
        permisos_sensibles,
        imports: reporte.imports,
        riesgo,
        capacidades,
    })
}

pub fn ejecutar_capsula_auditada(
    wasm_bytes: &[u8],
    auditoria: &AuditoriaCapsula,
    args: Vec<String>,
) -> Result<String, String> {
    ejecutar_wasm_capturado_con_limites(
        wasm_bytes,
        &auditoria.capacidades,
        args,
        "",
        LimitesEjecucion::default(),
    )
}

// ==================== 2. SITIO Y SERVIDOR DE CÁPSULAS ====================

#[derive(Debug, Clone)]
pub struct SitioLuxNet {
    recursos: BTreeMap<String, RecursoPublicado>,
}

impl SitioLuxNet {
    /// Carga un directorio o archivo único (.lux, .wasm, .luxdoc, .md, etc.) en memoria.
    pub fn cargar_desde_ruta(ruta: &Path) -> Result<Self, String> {
        let canonica = fs::canonicalize(ruta)
            .map_err(|e| format!("No se pudo abrir '{}': {}", ruta.display(), e))?;
        let mut recursos = BTreeMap::new();

        if canonica.is_file() {
            let nombre = canonica
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| "Nombre de archivo inválido".to_string())?;
            registrar_archivo_en_sitio(&canonica, nombre, &mut recursos)?;
            // Si se publica un solo archivo, exponerlo también en "/"
            if let Some(primero) = recursos.values().next().cloned() {
                recursos.insert("/".to_string(), primero);
            }
        } else if canonica.is_dir() {
            recolectar_directorio(&canonica, &canonica, &mut recursos)?;
            if !recursos.contains_key("/") {
                for candidato in [
                    "/index.luxdoc",
                    "/index.md",
                    "/index.lux",
                    "/index.wasm",
                    "/index",
                ] {
                    if let Some(rec) = recursos.get(candidato).cloned() {
                        recursos.insert("/".to_string(), rec);
                        break;
                    }
                }
            }
        } else {
            return Err(format!(
                "'{}' no es un archivo ni un directorio válido",
                ruta.display()
            ));
        }

        Ok(Self { recursos })
    }

    pub fn rutas(&self) -> Vec<String> {
        self.recursos.keys().cloned().collect()
    }

    pub fn generar_indice_lux(&self) -> String {
        let mut out = String::from("# Índice del nodo LuxNet\n\n");
        for (ruta, rec) in &self.recursos {
            if let Some(ref perms) = rec.resumen_permisos {
                out.push_str(&format!(
                    "=> {} [{}] ({} bytes | permisos: {})\n",
                    ruta,
                    rec.tipo_contenido,
                    rec.bytes.len(),
                    perms
                ));
            } else {
                out.push_str(&format!(
                    "=> {} [{}] ({} bytes)\n",
                    ruta,
                    rec.tipo_contenido,
                    rec.bytes.len()
                ));
            }
        }
        out
    }

    pub fn crear_manejador(self) -> ManejadorLxp {
        let sitio = Arc::new(self);
        Arc::new(move |_par_id, pet| match pet.verbo {
            VerboLxp::Obtener => {
                let ruta_norm = match normalizar_ruta_recurso(&pet.ruta) {
                    Ok(r) => r,
                    Err(e) => {
                        return vec![RespuestaLxp::error(
                            pet.id_flujo,
                            EstadoLxp::PeticionInvalida,
                            e,
                        )]
                    }
                };
                if ruta_norm == "/_indice" {
                    return vec![RespuestaLxp::ok(
                        pet.id_flujo,
                        MIME_LUX_DOC,
                        sitio.generar_indice_lux().into_bytes(),
                    )];
                }
                if let Some(rec) = sitio.recursos.get(&ruta_norm) {
                    vec![RespuestaLxp::ok(
                        pet.id_flujo,
                        rec.tipo_contenido.clone(),
                        rec.bytes.clone(),
                    )]
                } else if ruta_norm == "/" {
                    vec![RespuestaLxp::ok(
                        pet.id_flujo,
                        MIME_LUX_DOC,
                        sitio.generar_indice_lux().into_bytes(),
                    )]
                } else {
                    vec![RespuestaLxp::error(
                        pet.id_flujo,
                        EstadoLxp::NoEncontrado,
                        format!("Recurso '{}' no encontrado en este nodo", ruta_norm),
                    )]
                }
            }
            _ => vec![RespuestaLxp::error(
                pet.id_flujo,
                EstadoLxp::PeticionInvalida,
                format!(
                    "Verbo {} no soportado por el publicador de cápsulas",
                    pet.verbo.nombre()
                ),
            )],
        })
    }
}

fn recolectar_directorio(
    raiz: &Path,
    actual: &Path,
    recursos: &mut BTreeMap<String, RecursoPublicado>,
) -> Result<(), String> {
    let entradas = fs::read_dir(actual)
        .map_err(|e| format!("Error leyendo directorio '{}': {}", actual.display(), e))?;
    for entrada in entradas {
        let entrada = entrada.map_err(|e| format!("Error leyendo entrada de directorio: {}", e))?;
        let ruta = entrada.path();
        let nombre = entrada.file_name();
        if nombre.to_string_lossy().starts_with('.') {
            continue;
        }
        let canon = fs::canonicalize(&ruta)
            .map_err(|e| format!("Error resolviendo '{}': {}", ruta.display(), e))?;
        if !canon.starts_with(raiz) {
            return Err(format!(
                "Enlace simbólico fuera de la raíz publicada: '{}'",
                ruta.display()
            ));
        }
        if canon.is_dir() {
            recolectar_directorio(raiz, &canon, recursos)?;
        } else if canon.is_file() {
            let rel = canon
                .strip_prefix(raiz)
                .map_err(|_| "Error calculando ruta relativa".to_string())?;
            let rel_str = rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(os) => os.to_str(),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            registrar_archivo_en_sitio(&canon, &rel_str, recursos)?;
        }
    }
    Ok(())
}

fn registrar_archivo_en_sitio(
    archivo: &Path,
    ruta_rel: &str,
    recursos: &mut BTreeMap<String, RecursoPublicado>,
) -> Result<(), String> {
    let ext = archivo
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let clave_completa = format!("/{}", ruta_rel.trim_start_matches('/'));

    if ext == "lux" {
        let codigo = fs::read_to_string(archivo)
            .map_err(|e| format!("Error leyendo '{}': {}", archivo.display(), e))?;
        let (wasm_bytes, _caps) = compilar_fuente(&codigo)
            .map_err(|e| format!("Error compilando cápsula '{}': {}", archivo.display(), e))?;
        let aud = auditar_capsula_wasm(&wasm_bytes)?;
        let rec = RecursoPublicado {
            tipo_contenido: MIME_LUX_WASM.to_string(),
            bytes: wasm_bytes,
            resumen_permisos: Some(
                aud.permisos_texto
                    .unwrap_or_else(|| "ninguno (puro)".to_string()),
            ),
        };
        let sin_ext = clave_completa
            .strip_suffix(".lux")
            .unwrap_or(&clave_completa)
            .to_string();
        recursos.insert(clave_completa, rec.clone());
        if !sin_ext.is_empty() && sin_ext != "/" {
            recursos.insert(format!("{}.wasm", sin_ext), rec.clone());
            recursos.insert(sin_ext, rec);
        }
    } else if ext == "wasm" {
        let bytes = fs::read(archivo)
            .map_err(|e| format!("Error leyendo '{}': {}", archivo.display(), e))?;
        let aud = auditar_capsula_wasm(&bytes)?;
        let rec = RecursoPublicado {
            tipo_contenido: MIME_LUX_WASM.to_string(),
            bytes,
            resumen_permisos: Some(
                aud.permisos_texto
                    .unwrap_or_else(|| "ninguno (puro)".to_string()),
            ),
        };
        let sin_ext = clave_completa
            .strip_suffix(".wasm")
            .unwrap_or(&clave_completa)
            .to_string();
        recursos.insert(clave_completa, rec.clone());
        if !sin_ext.is_empty() && sin_ext != "/" {
            recursos.insert(sin_ext, rec);
        }
    } else {
        let bytes = fs::read(archivo)
            .map_err(|e| format!("Error leyendo '{}': {}", archivo.display(), e))?;
        let mime = match ext.as_str() {
            "luxdoc" | "md" | "txt" | "gmi" => MIME_LUX_DOC,
            "json" => "application/json",
            "svg" => "image/svg+xml",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            _ => "application/octet-stream",
        };
        recursos.insert(
            clave_completa,
            RecursoPublicado {
                tipo_contenido: mime.to_string(),
                bytes,
                resumen_permisos: None,
            },
        );
    }
    Ok(())
}

fn normalizar_ruta_recurso(ruta: &str) -> Result<String, String> {
    let limpia = ruta.trim();
    if limpia.is_empty() || limpia == "/" {
        return Ok("/".to_string());
    }
    let mut segs = Vec::new();
    for seg in limpia.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." || seg.contains('\\') || seg.chars().any(char::is_control) {
            return Err(format!("Ruta inválida '{}'", ruta));
        }
        segs.push(seg);
    }
    if segs.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", segs.join("/")))
    }
}

enum TransporteCapsulas {
    Directo(ServidorLxp),
    Relay(AgenteRelay),
}

pub struct ServidorCapsulas {
    transporte: TransporteCapsulas,
    rutas_publicadas: Vec<String>,
}

impl ServidorCapsulas {
    pub fn iniciar_directo(
        bind_addr: &str,
        identidad: Arc<IdentidadLux>,
        ruta_contenido: &Path,
    ) -> Result<Self, String> {
        let sitio = SitioLuxNet::cargar_desde_ruta(ruta_contenido)?;
        let rutas_publicadas = sitio.rutas();
        let srv = ServidorLxp::iniciar(bind_addr, identidad, sitio.crear_manejador())?;
        Ok(Self {
            transporte: TransporteCapsulas::Directo(srv),
            rutas_publicadas,
        })
    }

    pub fn iniciar_por_relay(
        relay_addr: &str,
        identidad: Arc<IdentidadLux>,
        ruta_contenido: &Path,
        ranuras: usize,
    ) -> Result<Self, String> {
        let sitio = SitioLuxNet::cargar_desde_ruta(ruta_contenido)?;
        let rutas_publicadas = sitio.rutas();
        let agente = AgenteRelay::iniciar(relay_addr, identidad, sitio.crear_manejador(), ranuras)?;
        Ok(Self {
            transporte: TransporteCapsulas::Relay(agente),
            rutas_publicadas,
        })
    }

    pub fn direccion_local(&self) -> Option<SocketAddr> {
        match &self.transporte {
            TransporteCapsulas::Directo(s) => Some(s.direccion_local()),
            TransporteCapsulas::Relay(_) => None,
        }
    }

    pub fn rutas(&self) -> &[String] {
        &self.rutas_publicadas
    }
}

// ==================== 3. CLIENTE / NAVEGADOR LUXNET ====================

pub fn navegar_luxnet(
    uri: &str,
    identidad_local: &IdentidadLux,
    libreta: &LibretaLux,
    endpoint_override: Option<&str>,
    politica: PoliticaCapsula,
    timeout: Duration,
) -> Result<ResultadoNavegacion, String> {
    let dir = DireccionLuxNet::parsear(uri)?;
    let resuelto = dir.resolver(libreta)?;
    let endpoint = endpoint_override
        .map(str::to_string)
        .or(resuelto.endpoint)
        .ok_or_else(|| {
            "No se conoce el endpoint del nodo (regístralo en 'lux libreta' o pasa --endpoint host:puerto / relay://host:puerto)"
                .to_string()
        })?;

    navegar_endpoint(
        &endpoint,
        &resuelto.clave_publica,
        &resuelto.ruta,
        identidad_local,
        politica,
        timeout,
    )
}

pub fn navegar_endpoint(
    endpoint: &str,
    servidor_pub: &[u8; TAM_CLAVE_PUB],
    ruta: &str,
    identidad_local: &IdentidadLux,
    politica: PoliticaCapsula,
    timeout: Duration,
) -> Result<ResultadoNavegacion, String> {
    let mut canal = CanalLxp::conectar(endpoint, identidad_local, Some(servidor_pub), timeout)?;
    let par_remoto_id = canal.par_remoto_id();
    let resp = canal.solicitar(&PeticionLxp::obtener(1, ruta))?;

    if resp.estado != EstadoLxp::Ok {
        let detalle = String::from_utf8_lossy(&resp.cuerpo).to_string();
        return Ok(ResultadoNavegacion {
            par_remoto_id,
            ruta: ruta.to_string(),
            estado: resp.estado,
            contenido: ContenidoNavegado::Texto {
                tipo_contenido: resp.tipo_contenido,
                cuerpo: detalle,
            },
        });
    }

    let contenido = if resp.tipo_contenido == MIME_LUX_WASM
        || resp.tipo_contenido == "application/wasm"
    {
        let auditoria = auditar_capsula_wasm(&resp.cuerpo)?;
        let requiere_aprobacion = auditoria.riesgo == NivelRiesgoCapsula::Sensible;
        let debe_ejecutar = match politica {
            PoliticaCapsula::SoloAuditar => false,
            PoliticaCapsula::SoloSeguras => !requiere_aprobacion,
            PoliticaCapsula::PermitirTodo => true,
        };
        let salida = if debe_ejecutar {
            Some(ejecutar_capsula_auditada(
                &resp.cuerpo,
                &auditoria,
                Vec::new(),
            )?)
        } else {
            None
        };
        ContenidoNavegado::CapsulaWasm {
            auditoria: Box::new(auditoria),
            wasm_bytes: resp.cuerpo,
            ejecutada: debe_ejecutar,
            requiere_aprobacion,
            salida,
        }
    } else if resp.tipo_contenido.starts_with("text/") || resp.tipo_contenido == "application/json"
    {
        ContenidoNavegado::Texto {
            tipo_contenido: resp.tipo_contenido,
            cuerpo: String::from_utf8_lossy(&resp.cuerpo).to_string(),
        }
    } else {
        ContenidoNavegado::Binario {
            tipo_contenido: resp.tipo_contenido,
            bytes: resp.cuerpo,
        }
    };

    Ok(ResultadoNavegacion {
        par_remoto_id,
        ruta: ruta.to_string(),
        estado: resp.estado,
        contenido,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::luxnet::ahora_ms;
    use crate::relay::ServidorRelay;
    use std::path::PathBuf;

    fn crear_dir_temporal(prefijo: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "luxnet_capsula_{}_{}_{}",
            prefijo,
            std::process::id(),
            ahora_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_v36_capsula_publicar_y_navegar_texto_y_wasm_seguro() {
        let dir = crear_dir_temporal("directo");
        fs::write(
            dir.join("index.luxdoc"),
            "# Nodo Soberano\n=> /saludo Abrir cápsula WASM\n",
        )
        .unwrap();
        fs::write(
            dir.join("saludo.lux"),
            "pide consola\nsea total = 20 + 22\nmuestra \"Hola LuxNet ${total}\"\n",
        )
        .unwrap();

        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let pub_srv = ServidorCapsulas::iniciar_directo("127.0.0.1:0", Arc::clone(&srv_id), &dir)
            .expect("debe publicar sitio");
        let ep = pub_srv.direccion_local().unwrap().to_string();

        let mut libreta = LibretaLux::nueva();
        libreta
            .registrar(srv_id.firmar_registro("portal.lux", &ep, 60_000).unwrap())
            .unwrap();

        // 1. Navegar página principal text/lux
        let r_idx = navegar_luxnet(
            "lux://portal.lux/",
            &cli_id,
            &libreta,
            None,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(r_idx.estado, EstadoLxp::Ok);
        match r_idx.contenido {
            ContenidoNavegado::Texto {
                tipo_contenido,
                cuerpo,
            } => {
                assert_eq!(tipo_contenido, MIME_LUX_DOC);
                assert!(cuerpo.contains("Nodo Soberano"));
            }
            otro => panic!("Se esperaba texto, llegó {:?}", otro),
        }

        // 2. Navegar y ejecutar cápsula WASM segura (/saludo)
        let r_wasm = navegar_luxnet(
            "lux://portal.lux/saludo",
            &cli_id,
            &libreta,
            None,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(r_wasm.estado, EstadoLxp::Ok);
        match r_wasm.contenido {
            ContenidoNavegado::CapsulaWasm {
                auditoria,
                ejecutada,
                requiere_aprobacion,
                salida,
                ..
            } => {
                assert_eq!(auditoria.riesgo, NivelRiesgoCapsula::Seguro);
                assert!(ejecutada);
                assert!(!requiere_aprobacion);
                assert_eq!(salida.unwrap().trim(), "Hola LuxNet 42");
            }
            otro => panic!("Se esperaba CapsulaWasm, llegó {:?}", otro),
        }

        // 3. Consultar /_indice
        let r_ind = navegar_luxnet(
            "lux://portal.lux/_indice",
            &cli_id,
            &libreta,
            None,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        match r_ind.contenido {
            ContenidoNavegado::Texto { cuerpo, .. } => {
                assert!(cuerpo.contains("/saludo"));
                assert!(cuerpo.contains("consola"));
            }
            otro => panic!("Se esperaba índice en texto, llegó {:?}", otro),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v36_capsula_bloquea_permisos_sensibles_sin_aprobacion() {
        let dir = crear_dir_temporal("sensible");
        fs::write(
            dir.join("peligrosa.lux"),
            "pide consola\npide archivos \"./datos\"\nmuestra \"acceso_concedido\"\n",
        )
        .unwrap();

        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let pub_srv =
            ServidorCapsulas::iniciar_directo("127.0.0.1:0", Arc::clone(&srv_id), &dir).unwrap();
        let ep = pub_srv.direccion_local().unwrap().to_string();

        // Con SoloSeguras debe auditar pero NO ejecutar
        let r_bloq = navegar_endpoint(
            &ep,
            srv_id.clave_publica(),
            "/peligrosa",
            &cli_id,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        match r_bloq.contenido {
            ContenidoNavegado::CapsulaWasm {
                auditoria,
                ejecutada,
                requiere_aprobacion,
                salida,
                ..
            } => {
                assert_eq!(auditoria.riesgo, NivelRiesgoCapsula::Sensible);
                assert!(requiere_aprobacion);
                assert!(!ejecutada);
                assert!(salida.is_none());
                assert!(!auditoria.permisos_sensibles.is_empty());
            }
            otro => panic!("Se esperaba CapsulaWasm bloqueada, llegó {:?}", otro),
        }

        // Con PermitirTodo (--confiar) sí ejecuta en sandbox
        let r_ok = navegar_endpoint(
            &ep,
            srv_id.clave_publica(),
            "/peligrosa",
            &cli_id,
            PoliticaCapsula::PermitirTodo,
            Duration::from_secs(3),
        )
        .unwrap();
        match r_ok.contenido {
            ContenidoNavegado::CapsulaWasm {
                ejecutada, salida, ..
            } => {
                assert!(ejecutada);
                assert_eq!(salida.unwrap().trim(), "acceso_concedido");
            }
            otro => panic!("Se esperaba CapsulaWasm ejecutada, llegó {:?}", otro),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v36_capsula_detras_de_nat_via_relay_ciego() {
        let dir = crear_dir_temporal("nat_relay");
        fs::write(
            dir.join("calc.lux"),
            "pide consola\nsea res = 6 * 7\nmuestra \"NAT-OK:${res}\"\n",
        )
        .unwrap();

        let relay = ServidorRelay::iniciar("127.0.0.1:0").unwrap();
        let relay_ep = relay.direccion_local().to_string();

        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let _pub =
            ServidorCapsulas::iniciar_por_relay(&relay_ep, Arc::clone(&srv_id), &dir, 2).unwrap();

        let mut libreta = LibretaLux::nueva();
        libreta
            .registrar(
                srv_id
                    .firmar_registro("termux.lux", &format!("relay://{}", relay_ep), 60_000)
                    .unwrap(),
            )
            .unwrap();

        let r = navegar_luxnet(
            "lux://termux.lux/calc",
            &cli_id,
            &libreta,
            None,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(r.estado, EstadoLxp::Ok);
        match r.contenido {
            ContenidoNavegado::CapsulaWasm {
                ejecutada, salida, ..
            } => {
                assert!(ejecutada);
                assert_eq!(salida.unwrap().trim(), "NAT-OK:42");
            }
            otro => panic!("Se esperaba CapsulaWasm vía relay, llegó {:?}", otro),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_v36_capsula_rechaza_traversal_y_rutas_inexistentes() {
        let dir = crear_dir_temporal("traversal");
        fs::write(dir.join("hola.txt"), "ok").unwrap();

        let srv_id = Arc::new(IdentidadLux::generar().unwrap());
        let cli_id = IdentidadLux::generar().unwrap();
        let pub_srv =
            ServidorCapsulas::iniciar_directo("127.0.0.1:0", Arc::clone(&srv_id), &dir).unwrap();
        let ep = pub_srv.direccion_local().unwrap().to_string();

        let r_bad = navegar_endpoint(
            &ep,
            srv_id.clave_publica(),
            "/../etc/passwd",
            &cli_id,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(r_bad.estado, EstadoLxp::PeticionInvalida);

        let r_404 = navegar_endpoint(
            &ep,
            srv_id.clave_publica(),
            "/no-existe",
            &cli_id,
            PoliticaCapsula::SoloSeguras,
            Duration::from_secs(3),
        )
        .unwrap();
        assert_eq!(r_404.estado, EstadoLxp::NoEncontrado);

        let _ = fs::remove_dir_all(&dir);
    }
}
