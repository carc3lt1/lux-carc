mod host_base;
mod host_datos;
mod host_estado;
mod host_integracion;
mod host_kernel;
mod host_red;
#[cfg(feature = "turbo")]
#[allow(dead_code)]
pub mod turbo;
#[cfg(feature = "turbo")]
mod turbo_estado;
#[cfg(feature = "turbo")]
mod turbo_integracion;
#[cfg(feature = "turbo")]
mod turbo_kernel;
#[cfg(feature = "turbo")]
mod turbo_luxnet;
#[cfg(feature = "turbo")]
mod turbo_red;

use crate::ast::Capacidades;
use crate::caja_negra::{
    GrabacionCajaNegra, ModoCajaNegra, ReproductorCajaNegra, ResultadoEvento,
    SENAL_DETENER_REBOBINADO,
};
use crate::red::GestorRed;
use crate::runtime::{ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG, ADDR_HEAP_BASE, ADDR_HEAP_PTR};
use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wasmi::{
    Caller, Config, Engine, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder,
};

#[derive(Debug, Clone, Copy)]
pub struct LimitesEjecucion {
    pub max_memoria_bytes: usize,
    pub max_combustible: u64,
}

#[derive(Debug, Clone, Default)]
pub struct ConfigEjecucion {
    pub limites: LimitesEjecucion,
    pub entorno: std::collections::BTreeMap<String, String>,
}

impl Default for LimitesEjecucion {
    fn default() -> Self {
        Self {
            max_memoria_bytes: 64 * 1024 * 1024, // 64 MiB
            max_combustible: 500_000_000,        // 500M instrucciones WASM
        }
    }
}

impl LimitesEjecucion {
    pub fn desde_entorno() -> Self {
        Self::desde_vars(
            env::var("LUX_MAX_MEMORIA_MB").ok().as_deref(),
            env::var("LUX_MAX_PASOS").ok().as_deref(),
            env::var("LUX_PERMITIR_SIN_LIMITES").ok().as_deref(),
        )
    }

    /// Resuelve límites de ejecución desde variables explícitas (fail-closed ante 0 o valores inválidos).
    pub fn desde_vars(
        max_memoria_mb: Option<&str>,
        max_pasos: Option<&str>,
        permitir_sin_limites: Option<&str>,
    ) -> Self {
        let mut lim = Self::default();
        if let Some(v) = max_memoria_mb {
            if let Ok(mb) = v.trim().parse::<usize>() {
                if mb > 0 {
                    lim.max_memoria_bytes = mb.saturating_mul(1024 * 1024);
                }
            }
        }
        let sin_limites_explicito = permitir_sin_limites.is_some_and(|v| v.trim() == "1");
        if let Some(v) = max_pasos {
            if let Ok(pasos) = v.trim().parse::<u64>() {
                if pasos > 0 || (pasos == 0 && sin_limites_explicito) {
                    lim.max_combustible = pasos;
                }
            }
        }
        lim
    }
}

pub fn parsear_max_memoria_mb(val: &str, bandera: &str) -> Result<usize, String> {
    let mb: usize = val
        .parse()
        .map_err(|_| format!("Valor inválido para {}: '{}'", bandera, val))?;
    if mb == 0 {
        return Err(format!(
            "Valor inválido para {}: debe ser mayor que 0 MiB (no se permite desactivar el límite de memoria)",
            bandera
        ));
    }
    Ok(mb)
}

pub fn parsear_max_pasos(val: &str, bandera: &str) -> Result<u64, String> {
    let pasos: u64 = val
        .parse()
        .map_err(|_| format!("Valor inválido para {}: '{}'", bandera, val))?;
    if pasos == 0 {
        return Err(format!(
            "Valor inválido para {}: debe ser mayor que 0 (si realmente necesitas desactivar el límite de pasos en desarrollo, define LUX_MAX_PASOS=0 junto con LUX_PERMITIR_SIN_LIMITES=1)",
            bandera
        ));
    }
    Ok(pasos)
}

fn construir_limites_store(max_memoria_bytes: usize) -> StoreLimits {
    let bytes_efectivos = if max_memoria_bytes == 0 {
        LimitesEjecucion::default().max_memoria_bytes
    } else {
        max_memoria_bytes
    };
    StoreLimitsBuilder::new()
        .memory_size(bytes_efectivos)
        .tables(16)
        .instances(16)
        .build()
}

pub(crate) type PoolsWorkers = std::sync::Arc<
    std::sync::Mutex<
        std::collections::HashMap<i64, std::sync::Arc<crate::workers::ControlPoolWorkers>>,
    >,
>;

pub(crate) type EnrutadoresRed = std::sync::Arc<
    std::sync::Mutex<
        std::collections::HashMap<i64, std::sync::Arc<crate::enrutador::ControlEnrutador>>,
    >,
>;

pub(crate) type KvCompartido = std::sync::Arc<std::sync::Mutex<crate::cache::MotorKv>>;

pub(crate) type CachesHttp = std::sync::Arc<
    std::sync::Mutex<
        std::collections::HashMap<i64, std::sync::Arc<std::sync::Mutex<crate::cache::CacheHttp>>>,
    >,
>;

pub(crate) type ColasMapa = std::sync::Arc<
    std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<crate::colas::ColaInterna>>>,
>;

pub(crate) type TareasCronMapa = std::sync::Arc<
    std::sync::Mutex<
        std::collections::HashMap<i64, std::sync::Arc<std::sync::Mutex<crate::colas::ControlCron>>>,
    >,
>;

pub(crate) struct EstadoHost {
    pub(crate) caps: Capacidades,
    args: Vec<String>,
    rutas_archivos: Vec<String>,
    comandos_sistema: Vec<String>,
    vars_entorno: Vec<String>,
    entorno_proyecto: std::sync::Arc<std::collections::BTreeMap<String, String>>,
    destinos_red: Vec<String>,
    pub(crate) red: GestorRed,
    pub(crate) mqtt: crate::mqtt::GestorMqtt,
    rutas_base_datos: Vec<String>,
    base_datos_libre: bool,
    bd: crate::bd::GestorBd,
    estado_persistente: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    pools_workers: PoolsWorkers,
    enrutadores: EnrutadoresRed,
    kv: KvCompartido,
    caches_http: CachesHttp,
    colas: ColasMapa,
    tareas_cron: TareasCronMapa,
    siguiente_tarea_id: i64,
    fondo_activos: Vec<crate::colas::ManejadorSegundoPlano>,
    senal_recarga: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    detenido_por_recarga: bool,
    wasm_actual: Vec<u8>,
    permisos_actuales: String,
    caja_negra: ModoCajaNegra,
    salida_capturada: Option<Vec<u8>>,
    entrada_simulada: Option<(Vec<u8>, usize)>,
    pub(crate) limites: StoreLimits,
    max_combustible: u64,
    nucleo: std::sync::Arc<crate::kernel::NucleoLux>,
    kernel_pid: u64,
    luxnet: std::sync::Arc<crate::lxp::GestorLuxNet>,
    puente: std::sync::Arc<crate::puente::GestorPuente>,
    hotswap_arranque: Option<std::sync::Arc<SenalArranqueHotswap>>,
    cronos: Option<crate::cronos::EstadoCintaCronos>,
}

fn exigir_permiso_archivos(caller: &Caller<'_, EstadoHost>) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.archivos {
        return Err("permiso denegado: operación de archivos requiere 'pide archivos'".to_string());
    }
    Ok(d.rutas_archivos.clone())
}

fn exigir_permiso_red(caller: &Caller<'_, EstadoHost>) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.red {
        return Err("permiso denegado: operación de red requiere 'pide red'".to_string());
    }
    Ok(d.destinos_red.clone())
}

fn exigir_permiso_sistema(caller: &Caller<'_, EstadoHost>) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.sistema {
        return Err("permiso denegado: operación de sistema requiere 'pide sistema'".to_string());
    }
    Ok(d.comandos_sistema.clone())
}

fn exigir_permiso_entorno(caller: &Caller<'_, EstadoHost>) -> Result<Vec<String>, String> {
    let d = caller.data();
    if !d.caps.entorno {
        return Err("permiso denegado: lectura de entorno requiere 'pide entorno'".to_string());
    }
    Ok(d.vars_entorno.clone())
}

fn tiene_capacidad_por_nombre(caps: &Capacidades, nombre: &str) -> bool {
    match nombre {
        "consola" => caps.consola,
        "teclado" => caps.teclado,
        "tiempo" => caps.tiempo,
        "cronos" => caps.cronos,
        "cripto" => caps.cripto,
        "archivos" => caps.archivos,
        "base_datos" => caps.base_datos,
        "estado" => caps.estado,
        "kernel" => caps.kernel,
        "luxnet" => caps.luxnet,
        "puente" => caps.puente,
        "docker" => caps.docker,
        "sistema" => caps.sistema,
        "entorno" => caps.entorno,
        "red" => caps.red,
        _ => false,
    }
}

/// Mapeo canónico entre imports WASM `(modulo, nombre)` y las capacidades `pide` requeridas.
pub(crate) fn capacidades_requeridas_import(
    modulo: &str,
    nombre: &str,
) -> Result<&'static [&'static str], String> {
    match (modulo, nombre) {
        ("wasi_snapshot_preview1", "fd_write") => Ok(&["consola"]),
        ("wasi_snapshot_preview1", "fd_read") => Ok(&["teclado"]),
        (
            "lux",
            "leer_archivo" | "escribir_archivo" | "agregar_archivo" | "existe_archivo"
            | "borrar_archivo" | "crear_carpeta" | "listar_carpeta" | "leer_bytes"
            | "escribir_bytes" | "info_archivo",
        ) => Ok(&["archivos"]),
        ("lux", "ejecutar_comando" | "ejecutar_shell" | "argumentos") => Ok(&["sistema"]),
        ("lux", "var_entorno") => Ok(&["entorno"]),
        ("lux", "tarea_cada" | "tarea_detener" | "ahora_ms" | "dormir") => Ok(&["tiempo"]),
        ("lux", "cronos_elegir" | "cronos_exigir" | "cronos_puntuar" | "cronos_universo") => {
            Ok(&["cronos"])
        }
        (
            "lux",
            "estado_guardar"
            | "estado_leer"
            | "estado_existe"
            | "estado_borrar"
            | "kv_poner"
            | "kv_obtener"
            | "kv_incrementar"
            | "kv_cas"
            | "kv_borrar"
            | "kv_estadisticas"
            | "cola_crear"
            | "cola_enviar"
            | "cola_consumir_con"
            | "cola_dlq_leer"
            | "cola_estadisticas"
            | "metricas_prometheus"
            | "recarga_pendiente",
        ) => Ok(&["estado"]),
        ("lux", "enjambre_migrar") => Ok(&["estado", "red"]),
        (
            "lux",
            "kernel_mi_pid"
            | "kernel_lanzar"
            | "kernel_detener"
            | "kernel_recargar"
            | "kernel_montar"
            | "kernel_desmontar"
            | "kernel_enviar"
            | "kernel_recibir"
            | "kernel_llamar"
            | "kernel_responder"
            | "kernel_abrir"
            | "kernel_cerrar"
            | "kernel_enviar_id"
            | "kernel_llamar_id"
            | "kernel_mem_crear"
            | "kernel_mem_otorgar"
            | "kernel_mem_escribir"
            | "kernel_mem_leer"
            | "kernel_mem_liberar"
            | "kernel_mem_otorgar_modo"
            | "kernel_mem_presentar"
            | "kernel_mem_esperar"
            | "kernel_mem_delta"
            | "kernel_inspeccionar",
        ) => Ok(&["kernel"]),
        (
            "lux",
            "luxnet_mi_id"
            | "luxnet_escuchar"
            | "luxnet_puerto"
            | "luxnet_aceptar"
            | "luxnet_conectar"
            | "luxnet_enviar"
            | "luxnet_recibir"
            | "luxnet_responder"
            | "luxnet_emitir"
            | "luxnet_recibir_respuesta"
            | "luxnet_cuerpo_bytes"
            | "luxnet_cerrar"
            | "luxnet_sala_unir"
            | "luxnet_sala_salir"
            | "luxnet_sala_difundir"
            | "luxnet_sala_recibir"
            | "luxnet_sala_contar",
        ) => Ok(&["luxnet"]),
        (
            "lux",
            "puente_disponible"
            | "puente_ejecutar"
            | "puente_lanzar"
            | "puente_lanzar_politica"
            | "puente_llamar"
            | "puente_detener"
            | "puente_estado",
        ) => Ok(&["puente"]),
        (
            "lux",
            "docker_ping" | "docker_listar" | "docker_ejecutar" | "docker_logs" | "docker_detener",
        ) => Ok(&["docker"]),
        (
            "lux",
            "db_abrir" | "db_ejecutar" | "db_consultar" | "db_consultar_uno" | "db_ultimo_id"
            | "db_iniciar" | "db_confirmar" | "db_revertir" | "db_cerrar",
        ) => Ok(&["base_datos"]),
        (
            "lux",
            "sha256"
            | "sha256_bytes"
            | "hmac_sha256"
            | "hmac_sha256_bytes"
            | "hex_codificar"
            | "hex_decodificar"
            | "base64_codificar"
            | "base64_decodificar"
            | "base64url_codificar"
            | "base64url_decodificar"
            | "aleatorio_bytes"
            | "uuid_v4"
            | "comparar_constante",
        ) => Ok(&["cripto"]),
        ("lux", "https_escuchar" | "tls_escuchar") => Ok(&["red", "archivos"]),
        (
            "lux",
            "ws_conectar"
            | "ws_escuchar"
            | "ws_puerto"
            | "ws_aceptar"
            | "ws_enviar"
            | "ws_recibir"
            | "ws_enviar_bytes"
            | "ws_recibir_bytes"
            | "ws_cerrar"
            | "tcp_escuchar"
            | "tcp_puerto"
            | "tcp_aceptar"
            | "tcp_conectar"
            | "tcp_leer"
            | "tcp_escribir"
            | "tcp_timeout"
            | "tcp_cerrar"
            | "tcp_puente"
            | "ws_puente_tcp"
            | "tls_conectar"
            | "tls_aceptar"
            | "http_obtener"
            | "http_enviar"
            | "http_enviar_timeout"
            | "http_peticion"
            | "http_peticion_timeout"
            | "http_peticion_bytes"
            | "http_peticion_bytes_timeout"
            | "http_escuchar"
            | "http_puerto"
            | "http_aceptar"
            | "http_responder"
            | "http_cerrar"
            | "red_filtrar_con"
            | "red_filtro_estadisticas"
            | "firewall_contar"
            | "firewall_banear"
            | "http_servir_con"
            | "http_servir_detener"
            | "http_workers_estadisticas"
            | "red_enrutar_con"
            | "red_enrutador_estadisticas"
            | "enrutador_balancear"
            | "enrutador_sni"
            | "enrutador_sano"
            | "enrutador_detener"
            | "http_cache_activar"
            | "http_responder_cache"
            | "cache_invalidar"
            | "cache_invalidar_prefijo"
            | "http_cache_estadisticas"
            | "traza_otlp_enviar"
            | "mqtt_conectar"
            | "mqtt_publicar"
            | "mqtt_publicar_opciones"
            | "mqtt_suscribir"
            | "mqtt_desuscribir"
            | "mqtt_recibir"
            | "mqtt_ping"
            | "mqtt_cerrar"
            | "mqtt_conectar_opciones"
            | "mqtt_reconectar",
        ) => Ok(&["red"]),
        _ => Err(format!(
            "import host '{}.{}' no reconocido o prohibido por la frontera WASM de Lux",
            modulo, nombre
        )),
    }
}

pub(crate) fn detectar_inconsistencias_imports_capacidades<'a>(
    imports: impl Iterator<Item = (&'a str, &'a str)>,
    caps: &Capacidades,
) -> Vec<String> {
    let mut errores = Vec::new();
    for (modulo, nombre) in imports {
        match capacidades_requeridas_import(modulo, nombre) {
            Err(msg) => errores.push(msg),
            Ok(req_caps) => {
                for &req in req_caps {
                    if !tiene_capacidad_por_nombre(caps, req) {
                        errores.push(format!(
                            "inconsistencia de capacidades: import real '{}.{}' requiere '{}' pero no está declarado en 'lux.permisos'",
                            modulo, nombre, req
                        ));
                    }
                }
            }
        }
    }
    errores
}

pub(crate) fn validar_imports_modulo_wasm(
    module: &Module,
    caps: &Capacidades,
) -> Result<(), String> {
    let incons = detectar_inconsistencias_imports_capacidades(
        module.imports().map(|imp| (imp.module(), imp.name())),
        caps,
    );
    if !incons.is_empty() {
        return Err(format!(
            "permiso denegado / manipulación detectada antes de instanciar WASM: {}",
            incons.join("; ")
        ));
    }
    Ok(())
}

fn verificar_acceso_luxnet(caller: &Caller<'_, EstadoHost>, destino: &str) -> Result<(), String> {
    let caps = &caller.data().caps;
    if !caps.luxnet {
        return Err("Permiso 'pide luxnet' no concedido".to_string());
    }
    if caps.luxnet_libre {
        return Ok(());
    }
    let dn = destino.trim().to_ascii_lowercase();
    let ok = caps.destinos_luxnet.iter().any(|p| {
        let pn = p.trim().to_ascii_lowercase();
        if pn == "*" || pn == "lux://*" || pn == dn {
            true
        } else if let Some(pref) = pn.strip_suffix('*') {
            dn.starts_with(pref)
        } else {
            false
        }
    });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "Destino LuxNet '{}' no autorizado por los permisos 'pide luxnet'",
            destino
        ))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn crear_estado_worker(
    caps: &Capacidades,
    args: Vec<String>,
    wasm_actual: Vec<u8>,
    estado_persistente: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, String>>>,
    kv: KvCompartido,
    caches_http: CachesHttp,
    colas: ColasMapa,
    tareas_cron: TareasCronMapa,
    pools_workers: PoolsWorkers,
    enrutadores: EnrutadoresRed,
    senal_recarga: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    limites: LimitesEjecucion,
    entorno_proyecto: std::sync::Arc<std::collections::BTreeMap<String, String>>,
) -> EstadoHost {
    EstadoHost {
        caps: caps.clone(),
        args,
        rutas_archivos: caps.rutas_archivos.clone(),
        comandos_sistema: caps.comandos_sistema.clone(),
        vars_entorno: caps.vars_entorno.clone(),
        entorno_proyecto,
        destinos_red: caps.destinos_red.clone(),
        red: GestorRed::default(),
        mqtt: crate::mqtt::GestorMqtt::default(),
        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        estado_persistente,
        pools_workers,
        enrutadores,
        kv,
        caches_http,
        colas,
        tareas_cron,
        siguiente_tarea_id: 1,
        fondo_activos: Vec::new(),
        senal_recarga,
        detenido_por_recarga: false,
        wasm_actual,
        permisos_actuales: caps.serializar_permisos(),
        caja_negra: ModoCajaNegra::Inactivo,
        salida_capturada: None,
        entrada_simulada: None,
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
        nucleo: crate::kernel::NucleoLux::por_defecto(),
        kernel_pid: 0,
        luxnet: crate::lxp::GestorLuxNet::por_defecto(),
        puente: crate::puente::GestorPuente::nuevo(),
        hotswap_arranque: None,
        cronos: None,
    }
}

#[allow(dead_code)]
pub fn ejecutar_wasm(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
) -> Result<(), String> {
    ejecutar_wasm_con_limites(wasm_bytes, caps, args, LimitesEjecucion::desde_entorno())
}

pub fn ejecutar_wasm_con_limites(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    limites: LimitesEjecucion,
) -> Result<(), String> {
    ejecutar_wasm_con_config(
        wasm_bytes,
        caps,
        args,
        ConfigEjecucion {
            limites,
            entorno: std::collections::BTreeMap::new(),
        },
    )
}

fn construir_estado_host_ejecucion(
    caps: &Capacidades,
    args: Vec<String>,
    entrada_captura: Option<&str>,
    config: ConfigEjecucion,
) -> (EstadoHost, LimitesEjecucion) {
    let limites = config.limites;
    let estado = EstadoHost {
        args,
        rutas_archivos: caps.rutas_archivos.clone(),
        comandos_sistema: caps.comandos_sistema.clone(),
        vars_entorno: caps.vars_entorno.clone(),
        entorno_proyecto: std::sync::Arc::new(config.entorno),
        destinos_red: caps.destinos_red.clone(),
        red: GestorRed::default(),
        mqtt: crate::mqtt::GestorMqtt::default(),
        caps: caps.clone(),

        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        estado_persistente: std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
        pools_workers: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        enrutadores: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        kv: std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
        caches_http: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        colas: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        tareas_cron: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        siguiente_tarea_id: 1,
        fondo_activos: Vec::new(),
        senal_recarga: None,
        detenido_por_recarga: false,
        wasm_actual: Vec::new(),
        permisos_actuales: String::new(),
        caja_negra: ModoCajaNegra::Inactivo,
        salida_capturada: entrada_captura.map(|_| Vec::new()),
        entrada_simulada: entrada_captura.map(|s| (s.as_bytes().to_vec(), 0)),
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
        nucleo: crate::kernel::NucleoLux::por_defecto(),
        kernel_pid: 0,
        luxnet: crate::lxp::GestorLuxNet::por_defecto(),
        puente: crate::puente::GestorPuente::nuevo(),
        hotswap_arranque: None,
        cronos: None,
    };
    (estado, limites)
}

pub fn ejecutar_wasm_con_config(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    config: ConfigEjecucion,
) -> Result<(), String> {
    let (estado, limites) = construir_estado_host_ejecucion(caps, args, None, config);
    let _ = ejecutar_interno(wasm_bytes, caps, estado, limites)?;
    Ok(())
}

/// Ejecuta un módulo WASM bajo el motor de multiversos determinista de Lux Cronos.
/// Compila el módulo y enlaza las funciones host una sola vez y aísla efectos secundarios.
pub fn ejecutar_wasm_cronos(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    config_ejec: ConfigEjecucion,
    config_cronos: &crate::cronos::ConfigCronos,
) -> Result<crate::cronos::ReporteCronos, String> {
    config_cronos.validar()?;

    // Aislamiento transaccional: las ramas colapsadas no pueden mutar disco, red, BD ni procesos.
    let mut prohibidas = Vec::new();
    if caps.archivos {
        prohibidas.push("archivos");
    }
    if caps.sistema {
        prohibidas.push("sistema");
    }
    if caps.red {
        prohibidas.push("red");
    }
    if caps.base_datos {
        prohibidas.push("base_datos");
    }
    if caps.estado {
        prohibidas.push("estado");
    }
    if caps.kernel {
        prohibidas.push("kernel");
    }
    if caps.luxnet {
        prohibidas.push("luxnet");
    }
    if caps.puente {
        prohibidas.push("puente");
    }
    if caps.docker {
        prohibidas.push("docker");
    }
    if caps.teclado {
        prohibidas.push("teclado");
    }
    if !prohibidas.is_empty() {
        return Err(format!(
            "Lux Cronos exige ejecución pura para aislar universos colapsados; retira las capacidades con efectos secundarios: {}",
            prohibidas.join(", ")
        ));
    }

    let mut cfg_wasmi = Config::default();
    cfg_wasmi.consume_fuel(true);
    let engine = Engine::new(&cfg_wasmi);
    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| format!("Error al cargar módulo WASM en Cronos: {}", e))?;
    validar_imports_modulo_wasm(&module, caps)?;
    let linker = construir_linker(&engine, caps)?;

    let limites_rama = LimitesEjecucion {
        max_memoria_bytes: config_cronos.memoria_max_mb.saturating_mul(1024 * 1024),
        max_combustible: config_cronos.max_pasos_por_universo,
    };

    crate::cronos::explorar_multiverso(config_cronos, |cinta| {
        let mut cfg_rama = config_ejec.clone();
        cfg_rama.limites = limites_rama;
        let (mut estado, _) =
            construir_estado_host_ejecucion(caps, args.clone(), Some(""), cfg_rama);
        estado.permisos_actuales = caps.serializar_permisos();

        let cinta_dummy = crate::cronos::EstadoCintaCronos::nuevo(
            0,
            Vec::new(),
            config_cronos.max_profundidad,
            config_cronos.max_ramas_por_eleccion,
        );
        estado.cronos = Some(std::mem::replace(cinta, cinta_dummy));

        let mut store = Store::new(&engine, estado);
        store.limiter(|st| &mut st.limites);
        store
            .set_fuel(config_cronos.max_pasos_por_universo)
            .map_err(|e| format!("Error configurando fuel en Cronos: {}", e))?;

        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| format!("Error al instanciar WASM en Cronos: {}", e))?;
        let start = instance
            .get_typed_func::<(), ()>(&store, "_start")
            .map_err(|e| format!("El módulo WASM no exporta '_start': {}", e))?;

        let llamada = start.call(&mut store, ());
        let pasos_consumidos = config_cronos
            .max_pasos_por_universo
            .saturating_sub(store.get_fuel().unwrap_or(0));

        let err_lux_no_capturado = if llamada.is_err() {
            leer_error_no_capturado(&store, &instance)
        } else {
            None
        };

        let mut estado_final = store.into_data();
        if let Some(cinta_act) = estado_final.cronos.take() {
            *cinta = cinta_act;
        }

        if let Some(fatal) = cinta.error_fatal() {
            return Err(fatal.to_string());
        }

        match llamada {
            Ok(()) => {
                if let Some(motivo) = cinta.motivo_colapso().cloned() {
                    Ok(crate::cronos::ResultadoRama::Colapsada {
                        motivo,
                        pasos_consumidos,
                    })
                } else {
                    let salida = estado_final
                        .salida_capturada
                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                        .unwrap_or_default();
                    Ok(crate::cronos::ResultadoRama::Sobrevivio {
                        salida,
                        pasos_consumidos,
                    })
                }
            }
            Err(e) => {
                if let Some(motivo) = cinta.motivo_colapso().cloned() {
                    return Ok(crate::cronos::ResultadoRama::Colapsada {
                        motivo,
                        pasos_consumidos,
                    });
                }
                let detalle = e.to_string();
                if detalle.to_ascii_lowercase().contains("fuel") {
                    return Ok(crate::cronos::ResultadoRama::Colapsada {
                        motivo: crate::cronos::MotivoColapso::CombustibleAgotado,
                        pasos_consumidos,
                    });
                }
                if let Some(msg) = err_lux_no_capturado {
                    return Err(format!("Error no capturado en Cronos: {}", msg));
                }
                Err(crate::diagnostico::formatear_trap_wasm(&detalle))
            }
        }
    })
}

pub fn ejecutar_wasm_boveda_con_config(
    descifrado: crate::boveda::WasmDescifrado,
    caps: &Capacidades,
    args: Vec<String>,
    config: ConfigEjecucion,
) -> Result<(), String> {
    let (estado, limites) = construir_estado_host_ejecucion(caps, args, None, config);
    let (_, res) = ejecutar_interno_origen(OrigenWasm::Boveda(descifrado), caps, estado, limites)?;
    res?;
    Ok(())
}

pub fn ejecutar_wasm_capturado(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
) -> Result<String, String> {
    ejecutar_wasm_capturado_con_limites(
        wasm_bytes,
        caps,
        args,
        entrada,
        LimitesEjecucion::default(),
    )
}

pub fn ejecutar_wasm_capturado_con_limites(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
    limites: LimitesEjecucion,
) -> Result<String, String> {
    ejecutar_wasm_capturado_con_config(
        wasm_bytes,
        caps,
        args,
        entrada,
        ConfigEjecucion {
            limites,
            entorno: std::collections::BTreeMap::new(),
        },
    )
}

pub fn ejecutar_wasm_capturado_con_config(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
    config: ConfigEjecucion,
) -> Result<String, String> {
    let (estado, limites) = construir_estado_host_ejecucion(caps, args, Some(entrada), config);
    let out = ejecutar_interno(wasm_bytes, caps, estado, limites)?;
    Ok(String::from_utf8_lossy(&out).to_string())
}

pub fn ejecutar_wasm_boveda_capturado_con_config(
    descifrado: crate::boveda::WasmDescifrado,
    caps: &Capacidades,
    args: Vec<String>,
    entrada: &str,
    config: ConfigEjecucion,
) -> Result<String, String> {
    let (estado, limites) = construir_estado_host_ejecucion(caps, args, Some(entrada), config);
    let (estado_final, res) =
        ejecutar_interno_origen(OrigenWasm::Boveda(descifrado), caps, estado, limites)?;
    res?;
    Ok(String::from_utf8_lossy(&estado_final.salida_capturada.unwrap_or_default()).to_string())
}

#[derive(Debug, Clone)]
pub struct ResultadoRebobinado {
    #[allow(dead_code)]
    pub salida: String,
    pub pasos_ejecutados: usize,
    pub detenido_en_corte: bool,
    pub error_final: Option<String>,
}

#[allow(clippy::large_enum_variant)]
pub enum ResultadoCicloHotSwap {
    RecargaSolicitada,
    Terminado,
    Fallo {
        error: String,
        grabacion: Option<GrabacionCajaNegra>,
    },
}

pub struct SesionHotSwap {
    estado: Option<EstadoHost>,
    limites: LimitesEjecucion,
    senal: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl SesionHotSwap {
    pub fn nueva(
        caps: &Capacidades,
        args: Vec<String>,
        limites: LimitesEjecucion,
        capturar_salida: bool,
    ) -> Self {
        let senal = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut red = GestorRed::default();
        red.configurar_senal_recarga(Some(std::sync::Arc::clone(&senal)));
        let estado = EstadoHost {
            args,
            rutas_archivos: caps.rutas_archivos.clone(),
            comandos_sistema: caps.comandos_sistema.clone(),
            vars_entorno: caps.vars_entorno.clone(),
            entorno_proyecto: std::sync::Arc::new(std::collections::BTreeMap::new()),
            destinos_red: caps.destinos_red.clone(),
            red,
            mqtt: crate::mqtt::GestorMqtt::default(),
            caps: caps.clone(),

            rutas_base_datos: caps.rutas_base_datos.clone(),
            base_datos_libre: caps.base_datos_libre,
            bd: crate::bd::GestorBd::default(),
            estado_persistente: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            pools_workers: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            enrutadores: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            kv: std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
            caches_http: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            colas: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            tareas_cron: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            siguiente_tarea_id: 1,
            fondo_activos: Vec::new(),
            senal_recarga: Some(std::sync::Arc::clone(&senal)),
            detenido_por_recarga: false,
            wasm_actual: Vec::new(),
            permisos_actuales: String::new(),
            caja_negra: ModoCajaNegra::Inactivo,
            salida_capturada: if capturar_salida {
                Some(Vec::new())
            } else {
                None
            },
            entrada_simulada: None,
            limites: construir_limites_store(limites.max_memoria_bytes),
            max_combustible: limites.max_combustible,
            nucleo: crate::kernel::NucleoLux::por_defecto(),
            kernel_pid: 0,
            luxnet: crate::lxp::GestorLuxNet::por_defecto(),
            puente: crate::puente::GestorPuente::nuevo(),
            hotswap_arranque: None,
            cronos: None,
        };
        Self {
            estado: Some(estado),
            limites,
            senal,
        }
    }

    pub fn senal_recarga(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::clone(&self.senal)
    }

    #[allow(dead_code)]
    pub fn solicitar_recarga(&self) {
        self.senal.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    #[allow(dead_code)]
    pub fn ejecutar_ciclo(
        &mut self,
        wasm_bytes: &[u8],
        caps: &Capacidades,
    ) -> Result<bool, String> {
        let mut estado = self
            .estado
            .take()
            .ok_or("Sesión de Hot-Swap en estado inválido")?;
        estado.rutas_archivos = caps.rutas_archivos.clone();
        estado.comandos_sistema = caps.comandos_sistema.clone();
        estado.vars_entorno = caps.vars_entorno.clone();
        estado.destinos_red = caps.destinos_red.clone();
        estado.rutas_base_datos = caps.rutas_base_datos.clone();
        estado.base_datos_libre = caps.base_datos_libre;
        estado.detenido_por_recarga = false;
        self.senal.store(false, std::sync::atomic::Ordering::SeqCst);

        let (estado_final, res) =
            ejecutar_interno_con_estado(wasm_bytes, caps, estado, self.limites)?;
        let fue_recarga = estado_final.detenido_por_recarga
            || self.senal.load(std::sync::atomic::Ordering::SeqCst);
        self.estado = Some(estado_final);
        res.map(|()| fue_recarga)
    }

    pub fn ejecutar_ciclo_con_caja_negra(
        &mut self,
        programa: &str,
        wasm_bytes: &[u8],
        caps: &Capacidades,
        grabar: bool,
    ) -> Result<ResultadoCicloHotSwap, String> {
        let mut estado = self
            .estado
            .take()
            .ok_or("Sesión de Hot-Swap en estado inválido")?;
        estado.rutas_archivos = caps.rutas_archivos.clone();
        estado.comandos_sistema = caps.comandos_sistema.clone();
        estado.vars_entorno = caps.vars_entorno.clone();
        estado.destinos_red = caps.destinos_red.clone();
        estado.rutas_base_datos = caps.rutas_base_datos.clone();
        estado.base_datos_libre = caps.base_datos_libre;
        estado.detenido_por_recarga = false;
        self.senal.store(false, std::sync::atomic::Ordering::SeqCst);

        if grabar {
            let grab = GrabacionCajaNegra::nueva(
                programa,
                wasm_bytes.to_vec(),
                caps.clone(),
                estado.args.clone(),
            );
            estado.caja_negra = ModoCajaNegra::Grabar(grab);
        } else {
            estado.caja_negra = ModoCajaNegra::Inactivo;
        }

        let (mut estado_final, res) =
            ejecutar_interno_con_estado(wasm_bytes, caps, estado, self.limites)?;
        let fue_recarga = estado_final.detenido_por_recarga
            || self.senal.load(std::sync::atomic::Ordering::SeqCst);

        let grabacion =
            match std::mem::replace(&mut estado_final.caja_negra, ModoCajaNegra::Inactivo) {
                ModoCajaNegra::Grabar(mut g) => {
                    if let Err(ref e) = res {
                        g.error_final = Some(e.clone());
                    }
                    Some(g)
                }
                _ => None,
            };

        self.estado = Some(estado_final);

        match res {
            Ok(()) if fue_recarga => Ok(ResultadoCicloHotSwap::RecargaSolicitada),
            Ok(()) => Ok(ResultadoCicloHotSwap::Terminado),
            Err(error) => Ok(ResultadoCicloHotSwap::Fallo { error, grabacion }),
        }
    }

    #[allow(dead_code)]
    pub fn salida_capturada(&self) -> String {
        self.estado
            .as_ref()
            .and_then(|e| e.salida_capturada.as_ref())
            .map(|b| String::from_utf8_lossy(b).to_string())
            .unwrap_or_default()
    }
}

pub fn ejecutar_wasm_desde_paquete(
    paquete: &crate::enjambre::PaqueteMigracion,
    limites: LimitesEjecucion,
    capturar_salida: bool,
) -> Result<String, String> {
    let caps = paquete.capacidades();
    let mut estado_persistente = std::collections::HashMap::new();
    for (k, v) in &paquete.estado_persistente {
        estado_persistente.insert(k.clone(), v.clone());
    }
    let estado = EstadoHost {
        args: paquete.args.clone(),
        rutas_archivos: caps.rutas_archivos.clone(),
        comandos_sistema: caps.comandos_sistema.clone(),
        vars_entorno: caps.vars_entorno.clone(),
        entorno_proyecto: std::sync::Arc::new(std::collections::BTreeMap::new()),
        destinos_red: caps.destinos_red.clone(),
        red: GestorRed::default(),
        mqtt: crate::mqtt::GestorMqtt::default(),
        caps: caps.clone(),

        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        estado_persistente: std::sync::Arc::new(std::sync::Mutex::new(estado_persistente)),
        pools_workers: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        enrutadores: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        kv: std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
        caches_http: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        colas: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        tareas_cron: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        siguiente_tarea_id: 1,
        fondo_activos: Vec::new(),
        senal_recarga: None,
        detenido_por_recarga: false,
        wasm_actual: Vec::new(),
        permisos_actuales: String::new(),
        caja_negra: ModoCajaNegra::Inactivo,
        salida_capturada: if capturar_salida {
            Some(Vec::new())
        } else {
            None
        },
        entrada_simulada: None,
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
        nucleo: crate::kernel::NucleoLux::por_defecto(),
        kernel_pid: 0,
        luxnet: crate::lxp::GestorLuxNet::por_defecto(),
        puente: crate::puente::GestorPuente::nuevo(),
        hotswap_arranque: None,
        cronos: None,
    };
    let out = ejecutar_interno(&paquete.wasm_bytes, &caps, estado, limites)?;
    Ok(String::from_utf8_lossy(&out).to_string())
}

pub fn ejecutar_wasm_grabando(
    programa: &str,
    wasm_bytes: &[u8],
    caps: &Capacidades,
    args: Vec<String>,
    limites: LimitesEjecucion,
    capturar_salida: bool,
) -> Result<GrabacionCajaNegra, String> {
    let grabacion =
        GrabacionCajaNegra::nueva(programa, wasm_bytes.to_vec(), caps.clone(), args.clone());
    let estado = EstadoHost {
        args,
        rutas_archivos: caps.rutas_archivos.clone(),
        comandos_sistema: caps.comandos_sistema.clone(),
        vars_entorno: caps.vars_entorno.clone(),
        entorno_proyecto: std::sync::Arc::new(std::collections::BTreeMap::new()),
        destinos_red: caps.destinos_red.clone(),
        red: GestorRed::default(),
        mqtt: crate::mqtt::GestorMqtt::default(),
        caps: caps.clone(),

        rutas_base_datos: caps.rutas_base_datos.clone(),
        base_datos_libre: caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        estado_persistente: std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
        pools_workers: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        enrutadores: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        kv: std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
        caches_http: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        colas: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        tareas_cron: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        siguiente_tarea_id: 1,
        fondo_activos: Vec::new(),
        senal_recarga: None,
        detenido_por_recarga: false,
        wasm_actual: Vec::new(),
        permisos_actuales: String::new(),
        caja_negra: ModoCajaNegra::Grabar(grabacion),
        salida_capturada: if capturar_salida {
            Some(Vec::new())
        } else {
            None
        },
        entrada_simulada: None,
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
        nucleo: crate::kernel::NucleoLux::por_defecto(),
        kernel_pid: 0,
        luxnet: crate::lxp::GestorLuxNet::por_defecto(),
        puente: crate::puente::GestorPuente::nuevo(),
        hotswap_arranque: None,
        cronos: None,
    };
    let (estado_final, _res) = ejecutar_interno_con_estado(wasm_bytes, caps, estado, limites)?;
    match estado_final.caja_negra {
        ModoCajaNegra::Grabar(g) => Ok(g),
        _ => Err("Estado interno inesperado al finalizar grabación".to_string()),
    }
}

pub fn rebobinar_wasm(
    grabacion: &GrabacionCajaNegra,
    hasta_paso: Option<usize>,
    limites: LimitesEjecucion,
    capturar_salida: bool,
) -> Result<ResultadoRebobinado, String> {
    let estado = EstadoHost {
        args: grabacion.args.clone(),
        rutas_archivos: grabacion.caps.rutas_archivos.clone(),
        comandos_sistema: grabacion.caps.comandos_sistema.clone(),
        vars_entorno: grabacion.caps.vars_entorno.clone(),
        entorno_proyecto: std::sync::Arc::new(std::collections::BTreeMap::new()),
        destinos_red: grabacion.caps.destinos_red.clone(),
        red: GestorRed::default(),
        mqtt: crate::mqtt::GestorMqtt::default(),
        caps: grabacion.caps.clone(),

        rutas_base_datos: grabacion.caps.rutas_base_datos.clone(),
        base_datos_libre: grabacion.caps.base_datos_libre,
        bd: crate::bd::GestorBd::default(),
        estado_persistente: std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::new(),
        )),
        pools_workers: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        enrutadores: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        kv: std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
        caches_http: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        colas: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        tareas_cron: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        siguiente_tarea_id: 1,
        fondo_activos: Vec::new(),
        senal_recarga: None,
        detenido_por_recarga: false,
        wasm_actual: Vec::new(),
        permisos_actuales: String::new(),
        caja_negra: ModoCajaNegra::Reproducir(ReproductorCajaNegra::nuevo(
            grabacion.eventos.clone(),
            hasta_paso,
        )),
        salida_capturada: if capturar_salida {
            Some(Vec::new())
        } else {
            None
        },
        entrada_simulada: Some((Vec::new(), 0)),
        limites: construir_limites_store(limites.max_memoria_bytes),
        max_combustible: limites.max_combustible,
        nucleo: crate::kernel::NucleoLux::por_defecto(),
        kernel_pid: 0,
        luxnet: crate::lxp::GestorLuxNet::por_defecto(),
        puente: crate::puente::GestorPuente::nuevo(),
        hotswap_arranque: None,
        cronos: None,
    };
    let (estado_final, res) =
        ejecutar_interno_con_estado(&grabacion.wasm_bytes, &grabacion.caps, estado, limites)?;
    let salida =
        String::from_utf8_lossy(&estado_final.salida_capturada.unwrap_or_default()).to_string();
    match estado_final.caja_negra {
        ModoCajaNegra::Reproducir(rep) => Ok(ResultadoRebobinado {
            salida,
            pasos_ejecutados: rep.cursor,
            detenido_en_corte: rep.detenido_en_corte,
            error_final: if rep.detenido_en_corte {
                None
            } else {
                res.err()
            },
        }),
        _ => Err("Estado interno inesperado al finalizar rebobinado".to_string()),
    }
}

enum PasoReplay {
    NoActivo,
    Valor(ResultadoEvento),
    Detenido,
}

fn intentar_reproducir(caller: &mut Caller<'_, EstadoHost>, op: &str) -> PasoReplay {
    let res = match &mut caller.data_mut().caja_negra {
        ModoCajaNegra::Reproducir(rep) => rep.siguiente(op),
        _ => return PasoReplay::NoActivo,
    };
    match res {
        Ok(ev) => PasoReplay::Valor(ev),
        Err(e) if e == SENAL_DETENER_REBOBINADO => {
            let _ = wasmi::AsContextMut::as_context_mut(caller).set_fuel(0);
            PasoReplay::Detenido
        }
        Err(e) => {
            lanzar_error_host(caller, &e);
            let _ = wasmi::AsContextMut::as_context_mut(caller).set_fuel(0);
            PasoReplay::Detenido
        }
    }
}

fn leer_heap_ptr_wasm(caller: &Caller<'_, EstadoHost>) -> u32 {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return 0;
    };
    let data = mem.data(caller);
    let idx = ADDR_HEAP_PTR as usize;
    if idx + 4 > data.len() {
        return 0;
    }
    u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]])
}

fn registrar_evento_wasm(
    caller: &mut Caller<'_, EstadoHost>,
    op: &str,
    detalle: String,
    resultado: ResultadoEvento,
    con_snapshot: bool,
) {
    if !matches!(caller.data().caja_negra, ModoCajaNegra::Grabar(_)) {
        return;
    }
    let heap_ptr = leer_heap_ptr_wasm(caller);
    let mem_bytes = if con_snapshot {
        caller
            .get_export("memory")
            .and_then(|e| e.into_memory())
            .map(|m| m.data(&*caller).to_vec())
    } else {
        None
    };
    if let ModoCajaNegra::Grabar(ref mut g) = caller.data_mut().caja_negra {
        g.registrar(op, detalle, resultado, heap_ptr, mem_bytes.as_deref());
    }
}

fn recargar_combustible_espera(caller: &mut Caller<'_, EstadoHost>) {
    let data = caller.data();
    let fuel = data.max_combustible;
    if fuel > 0
        && !data.detenido_por_recarga
        && !matches!(data.caja_negra, ModoCajaNegra::Reproducir(_))
    {
        let _ = wasmi::AsContextMut::as_context_mut(caller).set_fuel(fuel);
    }
}

fn sincronizar_fuel_kernel(caller: &Caller<'_, EstadoHost>) {
    let pid = caller.data().kernel_pid;
    let max_fuel = caller.data().max_combustible;
    if pid > 0 && max_fuel > 0 {
        if let Ok(restante) = caller.get_fuel() {
            caller
                .data()
                .nucleo
                .registrar_fuel(pid, max_fuel.saturating_sub(restante));
        }
    }
}

fn aplicar_penalizacion_fuel_ipc(caller: &mut Caller<'_, EstadoHost>, penalizacion: u64) {
    if penalizacion == 0 {
        return;
    }
    if let Ok(actual) = caller.get_fuel() {
        let nuevo = actual.saturating_sub(penalizacion);
        let _ = caller.set_fuel(nuevo);
        sincronizar_fuel_kernel(caller);
    }
}

fn ejecutar_interno(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    estado: EstadoHost,
    limites: LimitesEjecucion,
) -> Result<Vec<u8>, String> {
    let (estado_final, res) = ejecutar_interno_con_estado(wasm_bytes, caps, estado, limites)?;
    res?;
    Ok(estado_final.salida_capturada.unwrap_or_default())
}

pub(crate) fn construir_linker(
    engine: &Engine,
    caps: &Capacidades,
) -> Result<Linker<EstadoHost>, String> {
    let mut linker = <Linker<EstadoHost>>::new(engine);

    host_base::registrar(&mut linker, caps)?;
    host_estado::registrar(&mut linker, caps)?;
    host_kernel::registrar(&mut linker, caps)?;
    host_integracion::registrar(&mut linker, caps)?;
    host_datos::registrar(&mut linker, caps)?;
    host_red::registrar(&mut linker, caps)?;

    Ok(linker)
}

enum OrigenWasm<'a> {
    Plano(&'a [u8]),
    Boveda(crate::boveda::WasmDescifrado),
}

fn ejecutar_interno_con_estado(
    wasm_bytes: &[u8],
    caps: &Capacidades,
    estado: EstadoHost,
    limites: LimitesEjecucion,
) -> Result<(EstadoHost, Result<(), String>), String> {
    ejecutar_interno_origen(OrigenWasm::Plano(wasm_bytes), caps, estado, limites)
}

fn ejecutar_interno_origen(
    origen: OrigenWasm<'_>,
    caps: &Capacidades,
    mut estado: EstadoHost,
    limites: LimitesEjecucion,
) -> Result<(EstadoHost, Result<(), String>), String> {
    estado.permisos_actuales = caps.serializar_permisos();
    struct GuardiaPuenteKernel(Option<std::sync::Arc<std::sync::atomic::AtomicBool>>);
    impl Drop for GuardiaPuenteKernel {
        fn drop(&mut self) {
            if let Some(ref detener) = self.0 {
                detener.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }
    let mut _guardia_puente_kernel = GuardiaPuenteKernel(None);
    let es_raiz_kernel = caps.kernel && estado.kernel_pid == 0;
    if es_raiz_kernel {
        if let Ok(pid) = estado.nucleo.registrar_proceso(
            None,
            "lux://proc/init",
            caps.clone(),
            limites.max_combustible,
            crate::kernel::PoliticaReinicio::Nunca,
        ) {
            let _ = estado
                .nucleo
                .actualizar_estado(pid, crate::kernel::EstadoProceso::Ejecutando);
            estado.kernel_pid = pid;
        }

        if let Ok(bind_addr) = std::env::var("LUX_KERNEL_PUENTE") {
            let bind_addr = bind_addr.trim().to_string();
            if !bind_addr.is_empty() {
                let clave = obtener_clave_puente_kernel()?;
                let (addr_local, detener) = crate::enjambre::iniciar_puente_kernel_remoto(
                    &bind_addr,
                    clave,
                    std::sync::Arc::clone(&estado.nucleo),
                )?;
                eprintln!("[lux-kernel] Puente LUXKIPC01 activo en {}", addr_local);
                _guardia_puente_kernel.0 = Some(detener);
            }
        }
    }
    let es_replay = matches!(estado.caja_negra, ModoCajaNegra::Reproducir(_));
    let es_hot_swap = estado.senal_recarga.is_some();
    let mut config = Config::default();
    if limites.max_combustible > 0 || es_replay || es_hot_swap {
        config.consume_fuel(true);
    }
    let engine = Engine::new(&config);
    let module = match origen {
        OrigenWasm::Plano(wasm_bytes) => {
            estado.wasm_actual = wasm_bytes.to_vec();
            Module::new(&engine, wasm_bytes)
                .map_err(|e| format!("Error al cargar módulo WASM: {}", e))?
        }
        OrigenWasm::Boveda(desc) => {
            // Minimizar permanencia en RAM: compilar a wasmi::Module y soltar BufferSecreto al instante.
            let res = Module::new(&engine, desc.wasm.como_slice())
                .map_err(|e| format!("Error al cargar módulo WASM de bóveda: {}", e));
            drop(desc);
            res?
        }
    };
    let mut store = Store::new(&engine, estado);
    store.limiter(|estado| &mut estado.limites);
    if limites.max_combustible > 0 || es_replay || es_hot_swap {
        let fuel_inicial = if limites.max_combustible > 0 {
            limites.max_combustible
        } else {
            u64::MAX / 2
        };
        store
            .set_fuel(fuel_inicial)
            .map_err(|e| format!("Error configurando combustible WASM: {}", e))?;
    }
    validar_imports_modulo_wasm(&module, caps)?;
    let linker = construir_linker(&engine, caps)?;

    let instance = linker
        .instantiate_and_start(&mut store, &module)
        .map_err(|e| {
            format!(
                "Error al instanciar/iniciar WASM (¿permiso faltante?): {}",
                e
            )
        })?;

    let start = instance
        .get_typed_func::<(), ()>(&store, "_start")
        .map_err(|e| format!("El módulo WASM no exporta '_start': {}", e))?;

    if let Err(e) = start.call(&mut store, ()) {
        if store.data().detenido_por_recarga
            || matches!(&store.data().caja_negra, ModoCajaNegra::Reproducir(r) if r.detenido_en_corte)
        {
            return Ok((store.into_data(), Ok(())));
        }
        let err_msg = if let Some(msg) = leer_error_no_capturado(&store, &instance) {
            format!("Error no capturado: {}", msg)
        } else {
            let detalle = e.to_string();
            let formateado = crate::diagnostico::formatear_trap_wasm(&detalle);
            if limites.max_combustible > 0 && detalle.to_ascii_lowercase().contains("fuel") {
                format!(
                    "{} (límite actual: {} pasos WASM)",
                    formateado, limites.max_combustible
                )
            } else {
                formateado
            }
        };
        if matches!(store.data().caja_negra, ModoCajaNegra::Grabar(_)) {
            let mem_snap = instance.get_memory(&store, "memory").map(|m| {
                let data = m.data(&store);
                let idx = ADDR_HEAP_PTR as usize;
                let hp = if idx + 4 <= data.len() {
                    u32::from_le_bytes([data[idx], data[idx + 1], data[idx + 2], data[idx + 3]])
                } else {
                    0
                };
                (hp, data.to_vec())
            });
            if let ModoCajaNegra::Grabar(ref mut g) = store.data_mut().caja_negra {
                g.error_final = Some(err_msg.clone());
                if let Some((hp, bytes)) = mem_snap {
                    g.registrar(
                        "crash",
                        "estado al fallar".to_string(),
                        ResultadoEvento::Error(err_msg.clone()),
                        hp,
                        Some(&bytes),
                    );
                }
            }
        }
        let pid_actual = store.data().kernel_pid;
        if pid_actual > 0 && limites.max_combustible > 0 {
            if let Ok(restante) = store.get_fuel() {
                store
                    .data()
                    .nucleo
                    .registrar_fuel(pid_actual, limites.max_combustible.saturating_sub(restante));
            }
        }
        let mut estado_final = store.into_data();
        estado_final.mqtt.cerrar_todos();
        if es_raiz_kernel && estado_final.kernel_pid > 0 {
            estado_final
                .nucleo
                .detener_todos_activos_excepto(estado_final.kernel_pid);
            let _ = estado_final.nucleo.finalizar_proceso(
                estado_final.kernel_pid,
                crate::kernel::EstadoProceso::Fallido(err_msg.clone()),
            );
        }
        return Ok((estado_final, Err(err_msg)));
    }

    let pid_actual = store.data().kernel_pid;
    if pid_actual > 0 && limites.max_combustible > 0 {
        if let Ok(restante) = store.get_fuel() {
            store
                .data()
                .nucleo
                .registrar_fuel(pid_actual, limites.max_combustible.saturating_sub(restante));
        }
    }
    let mut estado_final = store.into_data();
    estado_final.mqtt.cerrar_todos();
    if es_raiz_kernel && estado_final.kernel_pid > 0 {
        estado_final
            .nucleo
            .detener_todos_activos_excepto(estado_final.kernel_pid);
        let _ = estado_final.nucleo.finalizar_proceso(
            estado_final.kernel_pid,
            crate::kernel::EstadoProceso::Terminado,
        );
    }
    Ok((estado_final, Ok(())))
}

// ======================== MICROKERNEL: SUPERVISOR Y PERMISOS ========================

#[allow(clippy::too_many_arguments)]
fn despachar_ipc_remoto_kernel(
    caller: &mut Caller<'_, EstadoHost>,
    nucleo: &std::sync::Arc<crate::kernel::NucleoLux>,
    pid: u64,
    nodo: &str,
    destino_remoto: &str,
    asunto: &str,
    carga: &str,
    esperar_respuesta: bool,
    timeout_ms: u64,
) -> Result<String, String> {
    verificar_acceso_red_kernel(caller, nodo)?;
    let clave = obtener_clave_puente_kernel()?;
    let origen_uri = nucleo
        .obtener_proceso(pid)
        .map(|p| p.direccion.clone())
        .unwrap_or_else(|| format!("@{}", pid));
    crate::enjambre::enviar_ipc_remoto(
        nodo,
        &clave,
        &origen_uri,
        destino_remoto,
        asunto,
        carga,
        esperar_respuesta,
        timeout_ms,
    )
}

fn manejar_error_rpc_kernel(
    caller: &mut Caller<'_, EstadoHost>,
    nucleo: &std::sync::Arc<crate::kernel::NucleoLux>,
    err: &crate::kernel::ErrorRpc,
) {
    if matches!(
        err.motivo,
        crate::kernel::MotivoFalloRpc::CicloDetectado
            | crate::kernel::MotivoFalloRpc::CircuitoAbierto
    ) {
        let penalizacion = nucleo.config().penalizacion_fuel_ciclo_ipc;
        aplicar_penalizacion_fuel_ipc(caller, penalizacion);
    }
    lanzar_error_host(caller, &err.mensaje);
}

fn verificar_acceso_kernel(caller: &Caller<'_, EstadoHost>, direccion: &str) -> Result<(), String> {
    let d = caller.data();
    if !d.caps.kernel {
        return Err("Permiso de kernel denegado: requiere 'pide kernel'".to_string());
    }
    if d.caps.kernel_libre {
        return Ok(());
    }
    if crate::kernel::direccion_autorizada(direccion, &d.caps.rutas_kernel, false) {
        return Ok(());
    }
    if let Ok(crate::kernel::DireccionKernel::Pid(pid)) =
        crate::kernel::DireccionKernel::parsear(direccion)
    {
        if let Some(proc) = d.nucleo.obtener_proceso(pid) {
            if crate::kernel::direccion_autorizada(&proc.direccion, &d.caps.rutas_kernel, false) {
                return Ok(());
            }
        }
    }
    Err(format!(
        "Permiso de kernel denegado para '{}' (autorizado: {:?})",
        direccion, d.caps.rutas_kernel
    ))
}

fn verificar_acceso_red_kernel(caller: &Caller<'_, EstadoHost>, nodo: &str) -> Result<(), String> {
    let d = caller.data();
    if !d.caps.red {
        return Err(format!(
            "Acceder al nodo remoto '{}' vía 'lux://red/*' requiere permiso 'pide red'",
            nodo
        ));
    }
    if d.caps.red_libre || d.caps.red_vpn() {
        return Ok(());
    }
    let nodo_norm = nodo.trim().to_ascii_lowercase();
    let host_solo = nodo_norm.split(':').next().unwrap_or("");
    let autorizado = d.destinos_red.iter().any(|p| {
        let pn = p.trim().to_ascii_lowercase();
        pn == "*" || pn == nodo_norm || pn == host_solo
    });
    if autorizado {
        Ok(())
    } else {
        Err(format!(
            "Permiso de red denegado para nodo remoto '{}' (autorizado en 'pide red': {:?})",
            nodo, d.destinos_red
        ))
    }
}

fn obtener_clave_puente_kernel() -> Result<String, String> {
    std::env::var("LUX_KERNEL_CLAVE")
        .or_else(|_| std::env::var("LUX_ENJAMBRE_CLAVE"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            "Falta clave del puente remoto del kernel (define LUX_KERNEL_CLAVE o LUX_ENJAMBRE_CLAVE)".to_string()
        })
}

struct EstadoArranqueHotswap {
    resultado: Option<Result<(), String>>,
    resuelto: bool,
    confirmado: bool,
}

pub(crate) struct SenalArranqueHotswap {
    estado: std::sync::Mutex<EstadoArranqueHotswap>,
    cv: std::sync::Condvar,
}

impl SenalArranqueHotswap {
    fn nueva() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            estado: std::sync::Mutex::new(EstadoArranqueHotswap {
                resultado: None,
                resuelto: false,
                confirmado: false,
            }),
            cv: std::sync::Condvar::new(),
        })
    }

    fn marcar_listo(&self) {
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if st.resultado.is_none() {
            st.resultado = Some(Ok(()));
            self.cv.notify_all();
        }
    }

    fn esperar_confirmacion_si_aplica(&self) -> bool {
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if st.resultado.is_none() {
            st.resultado = Some(Ok(()));
            self.cv.notify_all();
        }
        while !st.resuelto {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.confirmado
    }

    fn reportar_error_o_continuar(&self, err: &str) -> bool {
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if st.resuelto {
            return st.confirmado;
        }
        if st.resultado.is_none() {
            st.resultado = Some(Err(err.to_string()));
            self.cv.notify_all();
        }
        while !st.resuelto {
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
        st.confirmado
    }

    fn esperar_arranque(&self, timeout: std::time::Duration) -> Result<(), String> {
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref res) = st.resultado {
            return res.clone();
        }
        let limite = std::time::Instant::now() + timeout;
        while st.resultado.is_none() {
            let ahora = std::time::Instant::now();
            if ahora >= limite {
                st.resultado = Some(Ok(()));
                self.cv.notify_all();
                return Ok(());
            }
            let (nuevo, _) = self
                .cv
                .wait_timeout(st, limite - ahora)
                .unwrap_or_else(|e| e.into_inner());
            st = nuevo;
        }
        st.resultado.clone().unwrap_or(Ok(()))
    }

    fn resolver_transaccion(&self, confirmado: bool, motivo_err: Option<&str>) {
        let mut st = self.estado.lock().unwrap_or_else(|e| e.into_inner());
        st.confirmado = confirmado;
        st.resuelto = true;
        if let Some(m) = motivo_err {
            st.resultado = Some(Err(m.to_string()));
        }
        self.cv.notify_all();
    }
}

fn resolver_codigo_o_archivo_kernel(
    caller: &Caller<'_, EstadoHost>,
    fuente_o_ruta: &str,
    operacion: &str,
) -> Result<String, String> {
    if !fuente_o_ruta.contains('\n') && fuente_o_ruta.trim().ends_with(".lux") {
        let caps_padre = &caller.data().caps;
        if !caps_padre.archivos {
            return Err(format!(
                "Cargar un archivo .lux con {}() requiere 'pide archivos' (o pasa código Lux inline)",
                operacion
            ));
        }
        let ruta_segura = if caps_padre.archivos_libre {
            resolver_ruta_segura(Path::new(fuente_o_ruta.trim()))?
        } else {
            validar_ruta_archivo(fuente_o_ruta.trim(), &caller.data().rutas_archivos)?
        };
        std::fs::read_to_string(&ruta_segura)
            .map_err(|e| format!("No se pudo leer '{}': {}", fuente_o_ruta, e))
    } else {
        Ok(fuente_o_ruta.to_string())
    }
}

fn validar_wasm_kernel(wasm_bytes: &[u8], caps: &Capacidades) -> Result<(), String> {
    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, wasm_bytes)
        .map_err(|e| format!("Error al cargar módulo WASM: {}", e))?;
    validar_imports_modulo_wasm(&module, caps)?;
    let _ = construir_linker(&engine, caps)?;
    let tiene_start = module.exports().any(|e| {
        e.name() == "_start"
            && e.ty()
                .func()
                .is_some_and(|ft| ft.params().is_empty() && ft.results().is_empty())
    });
    if !tiene_start {
        return Err("El módulo WASM no exporta '_start() -> ()'".to_string());
    }
    Ok(())
}

fn lanzar_hilo_proceso_kernel(
    nucleo: std::sync::Arc<crate::kernel::NucleoLux>,
    pid: u64,
    wasm_hijo: Vec<u8>,
    caps_hijo: Capacidades,
    max_fuel: u64,
    entorno_proyecto: std::sync::Arc<std::collections::BTreeMap<String, String>>,
) {
    lanzar_hilo_proceso_kernel_con_senal(
        nucleo,
        pid,
        wasm_hijo,
        caps_hijo,
        max_fuel,
        entorno_proyecto,
        None,
    );
}

fn lanzar_hilo_proceso_kernel_con_senal(
    nucleo: std::sync::Arc<crate::kernel::NucleoLux>,
    pid: u64,
    wasm_hijo: Vec<u8>,
    caps_hijo: Capacidades,
    max_fuel: u64,
    entorno_proyecto: std::sync::Arc<std::collections::BTreeMap<String, String>>,
    senal_hotswap: Option<std::sync::Arc<SenalArranqueHotswap>>,
) {
    let _ = std::thread::Builder::new()
        .name(format!("lux-proc-{}", pid))
        .spawn(move || {
            let limites = LimitesEjecucion {
                max_memoria_bytes: LimitesEjecucion::default().max_memoria_bytes,
                max_combustible: max_fuel,
            };
            let mut senal_pendiente = senal_hotswap;
            while let Some(proc) = nucleo.obtener_proceso(pid) {
                // Si el proceso fue detenido externamente antes de arrancar, salir sin reiniciar
                if !proc.estado().esta_activo() {
                    break;
                }
                drop(proc);

                let _ = nucleo.actualizar_estado(pid, crate::kernel::EstadoProceso::Ejecutando);

                let mut estado_hijo = crear_estado_worker(
                    &caps_hijo,
                    Vec::new(),
                    wasm_hijo.clone(),
                    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                    std::sync::Arc::new(std::sync::Mutex::new(crate::cache::MotorKv::default())),
                    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                    std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
                    None,
                    limites,
                    std::sync::Arc::clone(&entorno_proyecto),
                );
                estado_hijo.nucleo = std::sync::Arc::clone(&nucleo);
                estado_hijo.kernel_pid = pid;
                estado_hijo.hotswap_arranque = senal_pendiente.clone();

                let resultado =
                    match ejecutar_interno_con_estado(&wasm_hijo, &caps_hijo, estado_hijo, limites)
                    {
                        Ok((_, res_exec)) => res_exec,
                        Err(e) => Err(e),
                    };
                let senal_actual = senal_pendiente.take();

                // Si fue detenido explícitamente durante su ejecución, no reiniciar
                if let Some(proc) = nucleo.obtener_proceso(pid) {
                    if proc.estado() == crate::kernel::EstadoProceso::Detenido {
                        break;
                    }
                } else {
                    break;
                }

                match resultado {
                    Ok(()) => {
                        if let Some(ref senal) = senal_actual {
                            if !senal.esperar_confirmacion_si_aplica() {
                                break;
                            }
                        }
                        if nucleo.evaluar_reinicio(pid, false) {
                            nucleo.registrar_reinicio(pid, "reinicio por política 'siempre'");
                            std::thread::sleep(std::time::Duration::from_millis(10));
                            continue;
                        }
                        let _ =
                            nucleo.finalizar_proceso(pid, crate::kernel::EstadoProceso::Terminado);
                        break;
                    }
                    Err(err_msg) => {
                        if let Some(ref senal) = senal_actual {
                            if !senal.reportar_error_o_continuar(&err_msg) {
                                break;
                            }
                        }
                        if nucleo.evaluar_reinicio(pid, true) {
                            nucleo.registrar_reinicio(pid, &err_msg);
                            std::thread::sleep(std::time::Duration::from_millis(10));
                            continue;
                        }
                        let _ = nucleo
                            .finalizar_proceso(pid, crate::kernel::EstadoProceso::Fallido(err_msg));
                        break;
                    }
                }
            }
        });
}

// ======================== SANDBOX DE RUTAS Y ERRORES ========================

fn resolver_ruta_segura(p: &Path) -> Result<PathBuf, String> {
    let cwd = env::current_dir()
        .and_then(fs::canonicalize)
        .map_err(|e| format!("no se pudo resolver el directorio actual: {}", e))?;
    let mut cur = if p.is_absolute() { PathBuf::new() } else { cwd };

    for comp in p.components() {
        match comp {
            Component::Prefix(pre) => cur.push(pre.as_os_str()),
            Component::RootDir => cur.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(canon) = fs::canonicalize(&cur) {
                    cur = canon;
                }
                cur.pop();
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if let Ok(meta) = fs::symlink_metadata(&cur) {
                    if meta.file_type().is_symlink() {
                        cur = fs::canonicalize(&cur).map_err(|_| {
                            format!(
                                "permiso denegado: enlace simbólico roto o inaccesible '{}'",
                                p.display()
                            )
                        })?;
                    } else if let Ok(canon) = fs::canonicalize(&cur) {
                        cur = canon;
                    }
                }
            }
        }
    }
    Ok(cur)
}

fn validar_ruta_archivo(ruta: &str, permitidas: &[String]) -> Result<PathBuf, String> {
    if ruta.trim().is_empty() {
        return Err("ruta de archivo vacía".to_string());
    }
    if permitidas.is_empty() {
        return Ok(PathBuf::from(ruta));
    }
    let objetivo = resolver_ruta_segura(Path::new(ruta))?;
    for base in permitidas {
        let (_, base_limpia) = crate::sandbox_fs::analizar_regla_archivo(base);
        if base_limpia.trim().is_empty() {
            continue;
        }
        let base_resuelta = resolver_ruta_segura(Path::new(base_limpia))?;
        if objetivo.starts_with(&base_resuelta) {
            return Ok(objetivo);
        }
    }
    Err(format!(
        "permiso denegado: '{}' está fuera de los directorios autorizados ({})",
        ruta,
        permitidas.join(", ")
    ))
}

fn lanzar_error_host(caller: &mut Caller<'_, EstadoHost>, msg: &str) {
    let msg_ptr = escribir_texto_wasm(caller, msg);
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = mem.write(
            &mut *caller,
            ADDR_ERR_MSG as usize,
            &(msg_ptr as u32).to_le_bytes(),
        );
        let _ = mem.write(&mut *caller, ADDR_ERR_FLAG as usize, &1u32.to_le_bytes());
    }
}

fn leer_error_no_capturado(store: &Store<EstadoHost>, instance: &Instance) -> Option<String> {
    let mem = instance.get_memory(store, "memory")?;
    let data = mem.data(store);
    let f = ADDR_ERR_FLAG as usize;
    let m = ADDR_ERR_MSG as usize;
    if m + 4 > data.len() {
        return None;
    }
    let flag = u32::from_le_bytes([data[f], data[f + 1], data[f + 2], data[f + 3]]);
    if flag == 0 {
        return None;
    }
    let ptr = u32::from_le_bytes([data[m], data[m + 1], data[m + 2], data[m + 3]]) as usize;
    if ptr + 4 > data.len() {
        return None;
    }
    let len = u32::from_le_bytes([data[ptr], data[ptr + 1], data[ptr + 2], data[ptr + 3]]) as usize;
    if ptr + 4 + len > data.len() {
        return None;
    }
    Some(String::from_utf8_lossy(&data[ptr + 4..ptr + 4 + len]).to_string())
}

// ======================== PUENTE DE MEMORIA LUX <-> RUST ========================

fn leer_texto_wasm(caller: &Caller<'_, EstadoHost>, ptr: i32) -> String {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return String::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return String::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return String::new();
    }
    String::from_utf8_lossy(&data[p + 4..p + 4 + len]).to_string()
}

fn escribir_texto_wasm(caller: &mut Caller<'_, EstadoHost>, s: &str) -> i32 {
    escribir_bytes_wasm(caller, s.as_bytes())
}

fn leer_bytes_wasm(caller: &Caller<'_, EstadoHost>, ptr: i32) -> Vec<u8> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(caller);
    let p = ptr as usize;
    if p + 4 > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[p], data[p + 1], data[p + 2], data[p + 3]]) as usize;
    if p + 4 + len > data.len() {
        return Vec::new();
    }
    data[p + 4..p + 4 + len].to_vec()
}

fn escribir_bytes_wasm(caller: &mut Caller<'_, EstadoHost>, bytes: &[u8]) -> i32 {
    let total = 4 + bytes.len() as i32;
    let Ok(alloc) = caller
        .get_export("__lux_alloc")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return ADDR_EMPTY_STR;
    };
    let Ok(ptr) = alloc.call(&mut *caller, total) else {
        return ADDR_EMPTY_STR;
    };
    if let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) {
        let _ = mem.write(
            &mut *caller,
            ptr as usize,
            &(bytes.len() as u32).to_le_bytes(),
        );
        let _ = mem.write(&mut *caller, (ptr + 4) as usize, bytes);
    }
    ptr
}

fn leer_lista_textos_wasm(caller: &Caller<'_, EstadoHost>, hdr: i32) -> Vec<String> {
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return Vec::new();
    };
    let data = mem.data(caller);
    let h = hdr as usize;
    if h + 12 > data.len() {
        return Vec::new();
    }
    let len = u32::from_le_bytes([data[h], data[h + 1], data[h + 2], data[h + 3]]) as usize;
    let data_ptr =
        u32::from_le_bytes([data[h + 8], data[h + 9], data[h + 10], data[h + 11]]) as usize;
    let mut ptrs = Vec::with_capacity(len);
    for i in 0..len {
        let off = data_ptr + i * 8;
        if off + 8 > data.len() {
            break;
        }
        let val = u64::from_le_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]);
        ptrs.push(val as i32);
    }
    ptrs.into_iter()
        .map(|p| leer_texto_wasm(caller, p))
        .collect()
}

fn escribir_lista_textos_wasm(caller: &mut Caller<'_, EstadoHost>, items: &[String]) -> i32 {
    let init_cap = std::cmp::max(4, items.len() as i32);
    let Ok(list_new) = caller
        .get_export("__lux_list_new")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(list_push) = caller
        .get_export("__lux_list_push")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<(i32, i64), ()>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(hdr) = list_new.call(&mut *caller, init_cap) else {
        return 0;
    };
    for item in items {
        let s_ptr = escribir_texto_wasm(caller, item);
        let _ = list_push.call(&mut *caller, (hdr, (s_ptr as u32) as i64));
    }
    hdr
}

fn leer_mapa_textos_wasm(caller: &Caller<'_, EstadoHost>, hdr_ptr: i32) -> Vec<(String, String)> {
    let mut pares = Vec::new();
    if hdr_ptr <= 0 {
        return pares;
    }
    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return pares;
    };
    let data = mem.data(caller);
    let p = hdr_ptr as usize;
    if p + 20 > data.len() {
        return pares;
    }
    let cap = u32::from_le_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]]) as usize;
    let keys_ptr =
        u32::from_le_bytes([data[p + 8], data[p + 9], data[p + 10], data[p + 11]]) as usize;
    let vals_ptr =
        u32::from_le_bytes([data[p + 12], data[p + 13], data[p + 14], data[p + 15]]) as usize;

    if cap == 0 || cap > 65_536 {
        return pares;
    }
    if keys_ptr.saturating_add(cap * 4) > data.len()
        || vals_ptr.saturating_add(cap * 8) > data.len()
    {
        return pares;
    }

    let mut ptrs = Vec::new();
    for i in 0..cap {
        let kp = keys_ptr + i * 4;
        let k_ptr = i32::from_le_bytes([data[kp], data[kp + 1], data[kp + 2], data[kp + 3]]);
        if k_ptr != 0 && k_ptr != 1 {
            let vp = vals_ptr + i * 8;
            let v_raw = i64::from_le_bytes([
                data[vp],
                data[vp + 1],
                data[vp + 2],
                data[vp + 3],
                data[vp + 4],
                data[vp + 5],
                data[vp + 6],
                data[vp + 7],
            ]);
            ptrs.push((k_ptr, (v_raw as u32) as i32));
        }
    }

    for (k_ptr, v_ptr) in ptrs {
        let k = leer_texto_wasm(caller, k_ptr);
        let v = leer_texto_wasm(caller, v_ptr);
        pares.push((k, v));
    }
    pares
}

fn escribir_mapa_textos_wasm(caller: &mut Caller<'_, EstadoHost>, pares: &[(&str, &str)]) -> i32 {
    let init_cap = std::cmp::max(8, (pares.len() * 2) as i32);
    let Ok(map_new) = caller
        .get_export("__lux_map_new")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<i32, i32>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(map_set) = caller
        .get_export("__lux_map_set")
        .and_then(|e| e.into_func())
        .ok_or(())
        .and_then(|f| f.typed::<(i32, i32, i64), ()>(&*caller).map_err(|_| ()))
    else {
        return 0;
    };
    let Ok(hdr) = map_new.call(&mut *caller, init_cap) else {
        return 0;
    };
    for (k, v) in pares {
        let k_ptr = escribir_texto_wasm(caller, k);
        let v_ptr = escribir_texto_wasm(caller, v);
        let _ = map_set.call(&mut *caller, (hdr, k_ptr, (v_ptr as u32) as i64));
    }
    hdr
}

const MAX_COLAS: usize = 64;
const MAX_TAREAS_CRON: usize = 32;

fn reservas_cron_mapa() -> &'static std::sync::Mutex<std::collections::HashMap<usize, usize>> {
    static RESERVAS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, usize>>,
    > = std::sync::OnceLock::new();
    RESERVAS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

struct GuardiaReservaCron {
    clave: usize,
}

impl Drop for GuardiaReservaCron {
    fn drop(&mut self) {
        if let Ok(mut reservas) = reservas_cron_mapa().lock() {
            if let Some(n) = reservas.get_mut(&self.clave) {
                if *n <= 1 {
                    reservas.remove(&self.clave);
                } else {
                    *n -= 1;
                }
            }
        }
    }
}

fn reservar_cupo_cron(tareas_cron: &TareasCronMapa) -> Result<GuardiaReservaCron, String> {
    let clave = std::sync::Arc::as_ptr(tareas_cron) as usize;
    let mapa = tareas_cron
        .lock()
        .map_err(|_| "error interno accediendo al registro de tareas Cron".to_string())?;
    let mut reservas = reservas_cron_mapa()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let en_vuelo = *reservas.get(&clave).unwrap_or(&0);
    if mapa.len().saturating_add(en_vuelo) >= MAX_TAREAS_CRON {
        return Err(format!(
            "límite de seguridad alcanzado: máximo {} tareas Cron simultáneas",
            MAX_TAREAS_CRON
        ));
    }
    *reservas.entry(clave).or_insert(0) += 1;
    Ok(GuardiaReservaCron { clave })
}

#[cfg(all(test, unix))]
mod tests_v31_seguridad {
    use super::*;

    #[test]
    fn test_v31_o_nofollow_bloquea_symlink_toctou() {
        let dir = std::env::temp_dir().join(format!("lux_v31_sym_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let real = dir.join("objetivo.txt");
        let link = dir.join("enlace.txt");
        fs::write(&real, "secreto").unwrap();
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&real, &link).unwrap();

        assert!(crate::sandbox_fs::leer_texto(&link.to_string_lossy(), &[]).is_err());
        assert!(crate::sandbox_fs::escribir_bytes(&link.to_string_lossy(), b"pwn", &[]).is_err());
        assert_eq!(fs::read_to_string(&real).unwrap(), "secreto");

        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&real);
        let _ = fs::remove_dir(&dir);
    }

    #[test]
    fn test_v31_limites_concurrencia_definidos() {
        assert_eq!(MAX_COLAS, 64);
        assert_eq!(MAX_TAREAS_CRON, 32);
    }

    #[test]
    fn test_v32_reserva_atomica_cron_sin_condicion_carrera() {
        use std::sync::{Arc, Barrier, Mutex};
        let tareas: TareasCronMapa = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let inicio = Arc::new(Barrier::new(64));
        let fin_intentos = Arc::new(Barrier::new(64));
        let exitos = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let mut hilos = Vec::new();
        for _ in 0..64 {
            let t = Arc::clone(&tareas);
            let b_ini = Arc::clone(&inicio);
            let b_fin = Arc::clone(&fin_intentos);
            let ex = Arc::clone(&exitos);
            hilos.push(std::thread::spawn(move || {
                b_ini.wait();
                let res = reservar_cupo_cron(&t);
                if res.is_ok() {
                    ex.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                b_fin.wait();
                drop(res);
            }));
        }
        for h in hilos {
            h.join().unwrap();
        }
        assert_eq!(
            exitos.load(std::sync::atomic::Ordering::SeqCst),
            MAX_TAREAS_CRON
        );
        // Al soltar todas las guardias, el cupo vuelve a estar completamente disponible
        assert!(reservar_cupo_cron(&tareas).is_ok());
    }
}

#[cfg(test)]
mod tests_v471_blindaje {
    use super::*;
    use std::borrow::Cow;
    use wasm_encoder::{
        CodeSection, CustomSection, EntityType, ExportKind, ExportSection, Function,
        FunctionSection, ImportSection, Instruction, MemorySection, MemoryType, Module as WasmEnc,
        TypeSection, ValType,
    };

    fn construir_wasm_sintetico(
        paginas_min: u32,
        imports: &[(&str, &str, &[ValType], &[ValType])],
        permisos_custom: Option<&str>,
    ) -> Vec<u8> {
        let mut modulo = WasmEnc::new();
        let mut tipos = TypeSection::new();
        for (_, _, params, results) in imports {
            tipos
                .ty()
                .function(params.iter().copied(), results.iter().copied());
        }
        let tipo_inicio = imports.len() as u32;
        tipos.ty().function([], []);
        modulo.section(&tipos);

        if !imports.is_empty() {
            let mut secc_imp = ImportSection::new();
            for (idx, (m, n, _, _)) in imports.iter().enumerate() {
                secc_imp.import(m, n, EntityType::Function(idx as u32));
            }
            modulo.section(&secc_imp);
        }

        let mut funcs = FunctionSection::new();
        funcs.function(tipo_inicio);
        modulo.section(&funcs);

        let mut mem = MemorySection::new();
        mem.memory(MemoryType {
            minimum: paginas_min as u64,
            maximum: None,
            memory64: false,
            shared: false,
            page_size_log2: None,
        });
        modulo.section(&mem);

        let mut exports = ExportSection::new();
        exports.export("_start", ExportKind::Func, tipo_inicio);
        exports.export("memory", ExportKind::Memory, 0);
        modulo.section(&exports);

        let mut codigo = CodeSection::new();
        let mut f = Function::new([]);
        f.instruction(&Instruction::End);
        codigo.function(&f);
        modulo.section(&codigo);

        if let Some(perms) = permisos_custom {
            modulo.section(&CustomSection {
                name: Cow::Borrowed("lux.permisos"),
                data: Cow::Borrowed(perms.as_bytes()),
            });
        }

        modulo.finish()
    }

    #[test]
    fn test_v471_limites_fail_closed_memoria_y_combustible() {
        // 1. LUX_MAX_MEMORIA_MB=0 o inválido NO debe desactivar el límite de 64 MiB.
        let lim_mem_cero = LimitesEjecucion::desde_vars(Some("0"), None, None);
        assert_eq!(lim_mem_cero.max_memoria_bytes, 64 * 1024 * 1024);

        let lim_mem_inv = LimitesEjecucion::desde_vars(Some("abc"), None, None);
        assert_eq!(lim_mem_inv.max_memoria_bytes, 64 * 1024 * 1024);

        // 2. LUX_MAX_PASOS=0 NO otorga combustible ilimitado sin LUX_PERMITIR_SIN_LIMITES=1.
        let lim_pasos_cero = LimitesEjecucion::desde_vars(None, Some("0"), None);
        assert_eq!(lim_pasos_cero.max_combustible, 500_000_000);

        let lim_pasos_explicitos = LimitesEjecucion::desde_vars(None, Some("0"), Some("1"));
        assert_eq!(lim_pasos_explicitos.max_combustible, 0);

        // 3. Parsers CLI rechazan "0" explícitamente.
        assert!(parsear_max_memoria_mb("0", "--max-memoria").is_err());
        assert!(parsear_max_pasos("0", "--max-pasos").is_err());

        // 4. construir_limites_store(0) aplica el límite por defecto (fail-closed)
        // y bloquea un módulo WASM que intenta reservar >64 MiB (1100 páginas = ~68.75 MiB).
        let mut store_lim = construir_limites_store(0);
        assert!(!wasmi::ResourceLimiter::memory_growing(
            &mut store_lim,
            65_536,
            70 * 1024 * 1024,
            None
        )
        .unwrap());
        let wasm_grande = construir_wasm_sintetico(1100, &[], None);
        let err = ejecutar_wasm_con_limites(
            &wasm_grande,
            &Capacidades::default(),
            Vec::new(),
            LimitesEjecucion {
                max_memoria_bytes: 0,
                max_combustible: 1_000_000,
            },
        )
        .expect_err("construir_limites_store(0) no debe permitir >64 MiB");
        assert!(
            err.contains("instanciar") || err.contains("memory") || err.contains("memoria"),
            "error inesperado al exceder límite fail-closed: {}",
            err
        );
    }

    #[test]
    fn test_v471_ejecutor_rechaza_imports_sinteticos_sin_capacidad() {
        let wasm_arch = construir_wasm_sintetico(
            1,
            &[("lux", "leer_archivo", &[ValType::I32], &[ValType::I32])],
            Some("consola"),
        );
        let err_arch = ejecutar_wasm_con_limites(
            &wasm_arch,
            &Capacidades::default(),
            Vec::new(),
            LimitesEjecucion::default(),
        )
        .expect_err("debe rechazar import lux.leer_archivo sin capacidad archivos");
        assert!(
            err_arch.contains("leer_archivo") && err_arch.contains("archivos"),
            "{}",
            err_arch
        );

        let wasm_sis = construir_wasm_sintetico(
            1,
            &[(
                "lux",
                "ejecutar_comando",
                &[ValType::I32, ValType::I32],
                &[ValType::I32],
            )],
            None,
        );
        let err_sis = ejecutar_wasm_con_limites(
            &wasm_sis,
            &Capacidades {
                consola: true,
                ..Default::default()
            },
            Vec::new(),
            LimitesEjecucion::default(),
        )
        .expect_err("debe rechazar lux.ejecutar_comando sin capacidad sistema");
        assert!(
            err_sis.contains("ejecutar_comando") && err_sis.contains("sistema"),
            "{}",
            err_sis
        );

        let wasm_env = construir_wasm_sintetico(
            1,
            &[("env", "http_get", &[ValType::I32], &[ValType::I32])],
            Some("red"),
        );
        let err_env = ejecutar_wasm_con_limites(
            &wasm_env,
            &Capacidades {
                red: true,
                ..Default::default()
            },
            Vec::new(),
            LimitesEjecucion::default(),
        )
        .expect_err("debe rechazar imports de módulo extranjero env.*");
        assert!(err_env.contains("env.http_get"), "{}", err_env);
    }
}
