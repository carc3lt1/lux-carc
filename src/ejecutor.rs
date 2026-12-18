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
        (
            "lux",
            "cronos_elegir" | "cronos_exigir" | "cronos_puntuar" | "cronos_universo",
        ) => Ok(&["cronos"]),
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

    // ---- WASI: consola (fd_write) ----
    if caps.consola {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_write",
                |mut caller: Caller<'_, EstadoHost>,
                 _fd: i32,
                 iovs: i32,
                 iovs_len: i32,
                 nwritten: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let mut buf = Vec::new();
                    {
                        let data = mem.data(&caller);
                        for i in 0..iovs_len.max(0) as usize {
                            let base = iovs as usize + i * 8;
                            if base + 8 > data.len() {
                                break;
                            }
                            let ptr = u32::from_le_bytes([
                                data[base],
                                data[base + 1],
                                data[base + 2],
                                data[base + 3],
                            ]) as usize;
                            let len = u32::from_le_bytes([
                                data[base + 4],
                                data[base + 5],
                                data[base + 6],
                                data[base + 7],
                            ]) as usize;
                            if ptr + len <= data.len() {
                                buf.extend_from_slice(&data[ptr..ptr + len]);
                            }
                        }
                    }
                    let escrito = buf.len() as u32;
                    if let ModoCajaNegra::Grabar(ref mut g) = caller.data_mut().caja_negra {
                        g.salida_consola.extend_from_slice(&buf);
                    }
                    if let Some(ref mut cap) = caller.data_mut().salida_capturada {
                        cap.extend_from_slice(&buf);
                    } else {
                        let _ = io::stdout().write_all(&buf);
                        let _ = io::stdout().flush();
                    }
                    let _ = mem.write(&mut caller, nwritten as usize, &escrito.to_le_bytes());
                    0
                },
            )
            .map_err(|e| format!("Error enlazando consola: {}", e))?;
    }

    // ---- WASI: teclado (fd_read) ----
    if caps.teclado {
        linker
            .func_wrap(
                "wasi_snapshot_preview1",
                "fd_read",
                |mut caller: Caller<'_, EstadoHost>,
                 _fd: i32,
                 iovs: i32,
                 iovs_len: i32,
                 nread: i32|
                 -> i32 {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 1;
                    };
                    let mut destinos = Vec::new();
                    {
                        let data = mem.data(&caller);
                        for i in 0..iovs_len.max(0) as usize {
                            let base = iovs as usize + i * 8;
                            if base + 8 > data.len() {
                                break;
                            }
                            let ptr = u32::from_le_bytes([
                                data[base],
                                data[base + 1],
                                data[base + 2],
                                data[base + 3],
                            ]) as usize;
                            let len = u32::from_le_bytes([
                                data[base + 4],
                                data[base + 5],
                                data[base + 6],
                                data[base + 7],
                            ]) as usize;
                            destinos.push((ptr, len));
                        }
                    }

                    let mut total = 0usize;
                    for (ptr, len) in destinos {
                        if len == 0 {
                            continue;
                        }
                        let mut temp = vec![0u8; len];
                        let leidos = if let Some((ref datos, ref mut pos)) =
                            caller.data_mut().entrada_simulada
                        {
                            let disp = datos.len().saturating_sub(*pos);
                            let n = disp.min(len);
                            temp[..n].copy_from_slice(&datos[*pos..*pos + n]);
                            *pos += n;
                            n
                        } else {
                            io::stdin().read(&mut temp).unwrap_or(0)
                        };
                        if leidos > 0 {
                            let _ = mem.write(&mut caller, ptr, &temp[..leidos]);
                            total += leidos;
                        }
                        if leidos < len {
                            break;
                        }
                    }

                    let _ = mem.write(&mut caller, nread as usize, &(total as u32).to_le_bytes());
                    0
                },
            )
            .map_err(|e| format!("Error enlazando teclado: {}", e))?;
    }

    // ---- LUX HOST: archivos ----
    if caps.archivos {
        linker
            .func_wrap(
                "lux",
                "leer_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    match crate::sandbox_fs::leer_texto(&ruta, &permitidas) {
                        Ok(contenido) => escribir_texto_wasm(&mut caller, &contenido),
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al leer archivo '{}': {}", ruta, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando leer_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::escribir_bytes(&ruta, cont.as_bytes(), &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "agregar_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, cont_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cont = leer_texto_wasm(&caller, cont_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::agregar_bytes(&ruta, cont.as_bytes(), &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando agregar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "existe_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::existe(&ruta, &permitidas) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando existe_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "borrar_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::borrar(&ruta, &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando borrar_archivo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "crear_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::crear_carpeta(&ruta, &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando crear_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "listar_carpeta",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::listar_carpeta(&ruta, &permitidas) {
                        Ok(nombres) => escribir_lista_textos_wasm(&mut caller, &nombres),
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al listar carpeta '{}': {}", ruta, e),
                            );
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando listar_carpeta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "leer_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    match crate::sandbox_fs::leer_bytes(&ruta, &permitidas) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al leer bytes de '{}': {}", ruta, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando leer_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "escribir_bytes",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32, datos_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match crate::sandbox_fs::escribir_bytes(&ruta, &datos, &permitidas) {
                        Ok(()) => 1,
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(_)) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando escribir_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "info_archivo",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i32 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let permitidas = match exigir_permiso_archivos(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return escribir_mapa_textos_wasm(&mut caller, &[]);
                        }
                    };
                    match crate::sandbox_fs::info_archivo(&ruta, &permitidas) {
                        Ok(info) => {
                            let existe_s = if info.existe { "verdadero" } else { "falso" };
                            let tamano_s = info.tamano.to_string();
                            let mod_s = info.modificado_ms.to_string();
                            let solo_lectura_s = if info.solo_lectura {
                                "verdadero"
                            } else {
                                "falso"
                            };
                            let pares = [
                                ("existe", existe_s),
                                ("tipo", info.tipo),
                                ("tamano", tamano_s.as_str()),
                                ("modificado_ms", mod_s.as_str()),
                                ("solo_lectura", solo_lectura_s),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::PermisoDenegado(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                        Err(crate::sandbox_fs::ErrorSandbox::Io(e)) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al inspeccionar '{}': {}", ruta, e),
                            );
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando info_archivo: {}", e))?;
    }

    // ---- LUX HOST: sistema ----
    if caps.sistema {
        linker
            .func_wrap(
                "lux",
                "ejecutar_comando",
                |mut caller: Caller<'_, EstadoHost>, prog_ptr: i32, args_ptr: i32| -> i32 {
                    let prog = leer_texto_wasm(&caller, prog_ptr);
                    let permitidos = match exigir_permiso_sistema(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !permitidos.is_empty() && !permitidos.iter().any(|c| c == &prog) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: comando '{}' no autorizado por 'pide sistema'",
                                prog
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    match Command::new(&prog).args(&args).output() {
                        Ok(out) => {
                            let salida = if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            };
                            escribir_texto_wasm(&mut caller, &salida)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al ejecutar comando '{}': {}", prog, e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_comando: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ejecutar_shell",
                |mut caller: Caller<'_, EstadoHost>, cmd_ptr: i32| -> i32 {
                    let permitidos = match exigir_permiso_sistema(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !permitidos.is_empty() {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'ejecutar_shell' no está permitido con 'pide sistema' restringido",
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let cmd = leer_texto_wasm(&caller, cmd_ptr);
                    let res = if cfg!(target_os = "windows") {
                        Command::new("cmd").args(["/C", &cmd]).output()
                    } else {
                        Command::new("sh").args(["-c", &cmd]).output()
                    };
                    match res {
                        Ok(out) => {
                            let salida = if !out.stdout.is_empty() {
                                String::from_utf8_lossy(&out.stdout).to_string()
                            } else {
                                String::from_utf8_lossy(&out.stderr).to_string()
                            };
                            escribir_texto_wasm(&mut caller, &salida)
                        }
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("error al ejecutar shell: {}", e),
                            );
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ejecutar_shell: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "argumentos",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    if let Err(e) = exigir_permiso_sistema(&caller) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let args = caller.data().args.clone();
                    escribir_lista_textos_wasm(&mut caller, &args)
                },
            )
            .map_err(|e| format!("Error enlazando argumentos: {}", e))?;
    }

    // ---- LUX HOST: entorno ----
    if caps.entorno {
        linker
            .func_wrap(
                "lux",
                "var_entorno",
                |mut caller: Caller<'_, EstadoHost>, nombre_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let permitidas = match exigir_permiso_entorno(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                    };
                    if !permitidas.is_empty() && !permitidas.iter().any(|v| v == &nombre) {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "permiso denegado: variable de entorno '{}' no autorizada por 'pide entorno'",
                                nombre
                            ),
                        );
                        return ADDR_EMPTY_STR;
                    }
                    let val = caller
                        .data()
                        .entorno_proyecto
                        .get(&nombre)
                        .cloned()
                        .or_else(|| env::var(&nombre).ok())
                        .unwrap_or_default();
                    escribir_texto_wasm(&mut caller, &val)
                },
            )
            .map_err(|e| format!("Error enlazando var_entorno: {}", e))?;
    }

    // ---- LUX HOST: tiempo ----
    if caps.tiempo {
        linker
            .func_wrap(
                "lux",
                "tarea_cada",
                |mut caller: Caller<'_, EstadoHost>,
                 nombre_ptr: i32,
                 intervalo_ms: i64,
                 fn_ptr: i32|
                 -> i64 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return 0;
                    }
                    let guardia_cron = match reservar_cupo_cron(&caller.data().tareas_cron) {
                        Ok(g) => g,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let hb = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            data[..hb.min(data.len())].to_vec()
                        })
                        .unwrap_or_default();

                    let res = {
                        let d = caller.data();
                        crate::colas::arrancar_tarea_cron(
                            nombre,
                            intervalo_ms,
                            nombre_fn,
                            d.wasm_actual.clone(),
                            memoria_estatica,
                            d.caps.clone(),
                            d.args.clone(),
                            std::sync::Arc::clone(&d.estado_persistente),
                            std::sync::Arc::clone(&d.kv),
                            std::sync::Arc::clone(&d.caches_http),
                            std::sync::Arc::clone(&d.colas),
                            std::sync::Arc::clone(&d.pools_workers),
                            std::sync::Arc::clone(&d.enrutadores),
                            std::sync::Arc::clone(&d.tareas_cron),
                            LimitesEjecucion {
                                max_memoria_bytes: LimitesEjecucion::default().max_memoria_bytes,
                                max_combustible: d.max_combustible,
                            },
                            std::sync::Arc::clone(&d.entorno_proyecto),
                        )
                    };

                    match res {
                        Ok(ctrl) => {
                            let id = caller.data().siguiente_tarea_id;
                            caller.data_mut().siguiente_tarea_id = id.saturating_add(1);
                            if let Ok(mut mapa) = caller.data().tareas_cron.lock() {
                                mapa.insert(id, ctrl);
                                drop(guardia_cron);
                            }
                            id
                        }
                        Err(e) => {
                            drop(guardia_cron);
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tarea_cada: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tarea_detener",
                |caller: Caller<'_, EstadoHost>, id: i64| {
                    let ctrl_opt = caller
                        .data()
                        .tareas_cron
                        .lock()
                        .ok()
                        .and_then(|mut m| m.remove(&id));
                    if let Some(ctrl_arc) = ctrl_opt {
                        if let Ok(mut ctrl) = ctrl_arc.lock() {
                            ctrl.detener_y_esperar();
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tarea_detener: {}", e))?;
        linker
            .func_wrap(
                "lux",
                "ahora_ms",
                |mut caller: Caller<'_, EstadoHost>| -> i64 {
                    match intentar_reproducir(&mut caller, "ahora_ms") {
                        PasoReplay::Valor(ResultadoEvento::Entero(ms)) => return ms,
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    let ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as i64)
                        .unwrap_or(0);
                    registrar_evento_wasm(
                        &mut caller,
                        "ahora_ms",
                        String::new(),
                        ResultadoEvento::Entero(ms),
                        false,
                    );
                    ms
                },
            )
            .map_err(|e| format!("Error enlazando ahora_ms: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "dormir",
                |mut caller: Caller<'_, EstadoHost>, ms: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    if ms > 0 {
                        thread::sleep(Duration::from_millis(ms as u64));
                        recargar_combustible_espera(&mut caller);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando dormir: {}", e))?;
    }

    // ---- LUX HOST: cronos (Multiversos / backtracking determinista) ----
    if caps.cronos {
        linker
            .func_wrap(
                "lux",
                "cronos_elegir",
                |mut caller: Caller<'_, EstadoHost>, min: i64, max: i64| -> Result<i64, wasmi::Error> {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        match cinta.elegir(min, max) {
                            Ok(valor) => Ok(valor),
                            Err(_) => Err(wasmi::Error::new("cronos:colapso")),
                        }
                    } else if min > max {
                        Err(wasmi::Error::new(format!(
                            "cronos_elegir({}, {}): dominio vacío",
                            min, max
                        )))
                    } else {
                        Ok(min)
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_elegir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_exigir",
                |mut caller: Caller<'_, EstadoHost>, condicion: i32| -> Result<(), wasmi::Error> {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        match cinta.exigir(condicion != 0) {
                            Ok(()) => Ok(()),
                            Err(_) => Err(wasmi::Error::new("cronos:colapso")),
                        }
                    } else if condicion != 0 {
                        Ok(())
                    } else {
                        Err(wasmi::Error::new(
                            "cronos_exigir falló en ejecución lineal (usa 'lux cronos' para explorar multiversos)",
                        ))
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_exigir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_puntuar",
                |mut caller: Caller<'_, EstadoHost>, puntos: i64| {
                    if let Some(cinta) = caller.data_mut().cronos.as_mut() {
                        cinta.puntuar(puntos);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cronos_puntuar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cronos_universo",
                |caller: Caller<'_, EstadoHost>| -> i64 {
                    caller
                        .data()
                        .cronos
                        .as_ref()
                        .map(|c| c.id_universo() as i64)
                        .unwrap_or(1)
                },
            )
            .map_err(|e| format!("Error enlazando cronos_universo: {}", e))?;
    }

    // ---- LUX HOST: estado (Hot-Swapping / Enjambre) ----
    if caps.estado {
        linker
            .func_wrap(
                "lux",
                "estado_guardar",
                |caller: Caller<'_, EstadoHost>, clave_ptr: i32, valor_ptr: i32| {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    let valor = leer_texto_wasm(&caller, valor_ptr);
                    if let Ok(mut est) = caller.data().estado_persistente.lock() {
                        est.insert(clave, valor);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando estado_guardar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "estado_leer",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32| -> i32 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    let val = caller
                        .data()
                        .estado_persistente
                        .lock()
                        .ok()
                        .and_then(|est| est.get(&clave).cloned());
                    match val {
                        Some(v) => escribir_texto_wasm(&mut caller, &v),
                        None => ADDR_EMPTY_STR,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando estado_leer: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "estado_existe",
                |caller: Caller<'_, EstadoHost>, clave_ptr: i32| -> i32 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    if caller
                        .data()
                        .estado_persistente
                        .lock()
                        .map(|est| est.contains_key(&clave))
                        .unwrap_or(false)
                    {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando estado_existe: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "estado_borrar",
                |caller: Caller<'_, EstadoHost>, clave_ptr: i32| -> i32 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    if caller
                        .data()
                        .estado_persistente
                        .lock()
                        .map(|mut est| est.remove(&clave).is_some())
                        .unwrap_or(false)
                    {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando estado_borrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kv_poner",
                |caller: Caller<'_, EstadoHost>, clave_ptr: i32, valor_ptr: i32, ttl_ms: i64| {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    let valor = leer_texto_wasm(&caller, valor_ptr);
                    if let Ok(mut kv) = caller.data().kv.lock() {
                        kv.poner(&clave, &valor, ttl_ms);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kv_poner: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kv_obtener",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32| -> i32 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    let val = caller
                        .data()
                        .kv
                        .lock()
                        .ok()
                        .and_then(|mut kv| kv.obtener(&clave));
                    match val {
                        Some(v) => escribir_texto_wasm(&mut caller, &v),
                        None => ADDR_EMPTY_STR,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kv_obtener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kv_incrementar",
                |caller: Caller<'_, EstadoHost>, clave_ptr: i32, delta: i64, ttl_ms: i64| -> i64 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    caller
                        .data()
                        .kv
                        .lock()
                        .map(|mut kv| kv.incrementar(&clave, delta, ttl_ms))
                        .unwrap_or(0)
                },
            )
            .map_err(|e| format!("Error enlazando kv_incrementar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kv_cas",
                |caller: Caller<'_, EstadoHost>,
                 clave_ptr: i32,
                 esp_ptr: i32,
                 nuevo_ptr: i32,
                 ttl_ms: i64|
                 -> i32 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    let esperado = leer_texto_wasm(&caller, esp_ptr);
                    let nuevo = leer_texto_wasm(&caller, nuevo_ptr);
                    if caller
                        .data()
                        .kv
                        .lock()
                        .map(|mut kv| kv.cas(&clave, &esperado, &nuevo, ttl_ms))
                        .unwrap_or(false)
                    {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kv_cas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kv_borrar",
                |caller: Caller<'_, EstadoHost>, clave_ptr: i32| -> i32 {
                    let clave = leer_texto_wasm(&caller, clave_ptr);
                    if caller
                        .data()
                        .kv
                        .lock()
                        .map(|mut kv| kv.borrar(&clave))
                        .unwrap_or(false)
                    {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kv_borrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kv_estadisticas",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    let pares = caller
                        .data()
                        .kv
                        .lock()
                        .map(|kv| kv.estadisticas())
                        .unwrap_or_default();
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando kv_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cola_crear",
                |mut caller: Caller<'_, EstadoHost>,
                 nombre_ptr: i32,
                 max_msg: i64,
                 max_ret: i64| {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    if nombre.is_empty() {
                        return;
                    }
                    let cap = max_msg.max(1) as usize;
                    let ret = max_ret.max(0) as u32;
                    let excedido = if let Ok(mut mapa) = caller.data().colas.lock() {
                        if !mapa.contains_key(&nombre) && mapa.len() >= MAX_COLAS {
                            true
                        } else {
                            mapa.insert(
                                nombre,
                                std::sync::Arc::new(crate::colas::ColaInterna::nueva(cap, ret)),
                            );
                            false
                        }
                    } else {
                        false
                    };
                    if excedido {
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "límite de seguridad alcanzado: máximo {} colas simultáneas",
                                MAX_COLAS
                            ),
                        );
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cola_crear: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cola_enviar",
                |caller: Caller<'_, EstadoHost>, nombre_ptr: i32, carga_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    let cola_opt = caller
                        .data()
                        .colas
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&nombre).cloned());
                    if let Some(c) = cola_opt {
                        if c.enviar(carga) {
                            return 1;
                        }
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando cola_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cola_consumir_con",
                |mut caller: Caller<'_, EstadoHost>,
                 nombre_ptr: i32,
                 fn_ptr: i32,
                 num_workers: i64| {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let cola_opt = caller
                        .data()
                        .colas
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&nombre).cloned());
                    let Some(cola) = cola_opt else {
                        lanzar_error_host(
                            &mut caller,
                            &format!("cola_consumir_con(): la cola '{}' no existe", nombre),
                        );
                        return;
                    };
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let hb = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            data[..hb.min(data.len())].to_vec()
                        })
                        .unwrap_or_default();

                    let res = {
                        let d = caller.data();
                        crate::colas::arrancar_consumidores_cola(
                            cola,
                            std::sync::Arc::clone(&d.colas),
                            nombre,
                            nombre_fn,
                            num_workers,
                            d.wasm_actual.clone(),
                            memoria_estatica,
                            d.caps.clone(),
                            d.args.clone(),
                            std::sync::Arc::clone(&d.estado_persistente),
                            std::sync::Arc::clone(&d.kv),
                            std::sync::Arc::clone(&d.caches_http),
                            std::sync::Arc::clone(&d.pools_workers),
                            std::sync::Arc::clone(&d.enrutadores),
                            std::sync::Arc::clone(&d.tareas_cron),
                            LimitesEjecucion {
                                max_memoria_bytes: LimitesEjecucion::default().max_memoria_bytes,
                                max_combustible: d.max_combustible,
                            },
                            std::sync::Arc::clone(&d.entorno_proyecto),
                        )
                    };

                    match res {
                        Ok(manejador) => caller.data_mut().fondo_activos.push(manejador),
                        Err(e) => lanzar_error_host(&mut caller, &e),
                    }
                },
            )
            .map_err(|e| format!("Error enlazando cola_consumir_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cola_dlq_leer",
                |mut caller: Caller<'_, EstadoHost>, nombre_ptr: i32, limite: i64| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let lim = limite.max(0) as usize;
                    let json = caller
                        .data()
                        .colas
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&nombre).cloned())
                        .map(|c| c.dlq_json(lim))
                        .unwrap_or_else(|| "[]".to_string());
                    escribir_texto_wasm(&mut caller, &json)
                },
            )
            .map_err(|e| format!("Error enlazando cola_dlq_leer: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cola_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, nombre_ptr: i32| -> i32 {
                    let nombre = leer_texto_wasm(&caller, nombre_ptr);
                    let pares = caller
                        .data()
                        .colas
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&nombre).cloned())
                        .map(|c| c.estadisticas())
                        .unwrap_or_else(|| {
                            vec![
                                ("pendientes".to_string(), "0".to_string()),
                                ("procesados".to_string(), "0".to_string()),
                                ("reintentos".to_string(), "0".to_string()),
                                ("dlq".to_string(), "0".to_string()),
                                ("rechazados".to_string(), "0".to_string()),
                                ("workers".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando cola_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "metricas_prometheus",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let texto = {
                        let d = caller.data();
                        let workers_pares = d
                            .pools_workers
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&srv_id).cloned())
                            .map(|ctrl| ctrl.estadisticas());
                        let fw_pares = Some(d.red.filtro_estadisticas(srv_id));
                        crate::observabilidad::generar_prometheus(
                            srv_id,
                            &d.kv,
                            &d.caches_http,
                            workers_pares,
                            fw_pares,
                            &d.enrutadores,
                            &d.colas,
                            &d.tareas_cron,
                        )
                    };
                    escribir_texto_wasm(&mut caller, &texto)
                },
            )
            .map_err(|e| format!("Error enlazando metricas_prometheus: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "recarga_pendiente",
                |caller: Caller<'_, EstadoHost>| -> i32 {
                    let pendiente = caller
                        .data()
                        .senal_recarga
                        .as_ref()
                        .map(|s| s.load(std::sync::atomic::Ordering::SeqCst))
                        .unwrap_or(false);
                    if pendiente {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando recarga_pendiente: {}", e))?;
        if caps.red {
            linker
                .func_wrap(
                    "lux",
                    "enjambre_migrar",
                    |mut caller: Caller<'_, EstadoHost>, dest_ptr: i32, clave_ptr: i32| -> i32 {
                        let destino = leer_texto_wasm(&caller, dest_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        if !caller.data().caps.estado {
                            lanzar_error_host(
                                &mut caller,
                                "permiso denegado: 'enjambre_migrar' requiere 'pide estado'",
                            );
                            return ADDR_EMPTY_STR;
                        }
                        let permitidos = match exigir_permiso_red(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return ADDR_EMPTY_STR;
                            }
                        };
                        if let Err(e) = crate::red::validar_destino_cadena(&destino, &permitidos) {
                            lanzar_error_host(&mut caller, &e);
                            return ADDR_EMPTY_STR;
                        }
                        let heap_ptr = leer_heap_ptr_wasm(&caller);
                        let snapshot = caller
                            .get_export("memory")
                            .and_then(|e| e.into_memory())
                            .map(|m| {
                                crate::caja_negra::SnapshotMemoria::capturar(
                                    0,
                                    m.data(&caller),
                                    heap_ptr,
                                )
                            });
                        let (wasm_bytes, permisos, args, estado_persistente) = {
                            let d = caller.data();
                            let est: Vec<(String, String)> = d
                                .estado_persistente
                                .lock()
                                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                                .unwrap_or_default();
                            (
                                d.wasm_actual.clone(),
                                d.permisos_actuales.clone(),
                                d.args.clone(),
                                est,
                            )
                        };
                        let caps_paq = Capacidades::desde_permisos(Some(&permisos));
                        let paquete = crate::enjambre::PaqueteMigracion::nuevo(
                            "instancia-viva.lux",
                            "nodo-origen",
                            wasm_bytes,
                            &caps_paq,
                            args,
                            estado_persistente,
                            snapshot,
                        );
                        match crate::enjambre::enviar_migracion(&destino, &clave, &paquete) {
                            Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                ADDR_EMPTY_STR
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando enjambre_migrar: {}", e))?;
        }
    }

    // ---- LUX HOST: kernel (microkernel incrustado lux://) ----
    if caps.kernel {
        linker
            .func_wrap(
                "lux",
                "kernel_mi_pid",
                |caller: Caller<'_, EstadoHost>| -> i64 { caller.data().kernel_pid as i64 },
            )
            .map_err(|e| format!("Error enlazando kernel_mi_pid: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_lanzar",
                |mut caller: Caller<'_, EstadoHost>,
                 dir_ptr: i32,
                 fuente_ptr: i32,
                 max_fuel: i64,
                 politica_ptr: i32|
                 -> i64 {
                    let direccion = leer_texto_wasm(&caller, dir_ptr);
                    let fuente_o_ruta = leer_texto_wasm(&caller, fuente_ptr);
                    let politica_str = leer_texto_wasm(&caller, politica_ptr);

                    if let Err(e) = verificar_acceso_kernel(&caller, &direccion) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }

                    let politica = match crate::kernel::PoliticaReinicio::desde_str(&politica_str) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };

                    // Si parece archivo .lux (una línea), requiere permiso 'pide archivos'
                    let fuente = match resolver_codigo_o_archivo_kernel(
                        &caller,
                        &fuente_o_ruta,
                        "kernel_lanzar",
                    ) {
                        Ok(s) => s,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };

                    let (wasm_hijo, caps_hijo) = match crate::compilar_fuente(&fuente) {
                        Ok(res) => res,
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("Error compilando proceso hijo '{}': {}", direccion, e),
                            );
                            return -1;
                        }
                    };

                    let fuel_hijo = if max_fuel > 0 {
                        max_fuel as u64
                    } else {
                        LimitesEjecucion::default().max_combustible
                    };
                    let padre_pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let entorno_hijo = std::sync::Arc::clone(&caller.data().entorno_proyecto);

                    let pid_hijo = match nucleo.registrar_proceso(
                        if padre_pid > 0 { Some(padre_pid) } else { None },
                        &direccion,
                        caps_hijo.clone(),
                        fuel_hijo,
                        politica,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };

                    lanzar_hilo_proceso_kernel(
                        nucleo,
                        pid_hijo,
                        wasm_hijo,
                        caps_hijo,
                        fuel_hijo,
                        entorno_hijo,
                    );
                    pid_hijo as i64
                },
            )
            .map_err(|e| format!("Error enlazando kernel_lanzar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_detener",
                |mut caller: Caller<'_, EstadoHost>, dest_ptr: i32| -> i32 {
                    let dest = leer_texto_wasm(&caller, dest_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let Ok(pid) = nucleo.resolver_pid(&dest) else {
                        return 0;
                    };
                    let Some(proc) = nucleo.obtener_proceso(pid) else {
                        return 0;
                    };
                    if !proc.estado().esta_activo() {
                        return 0;
                    }
                    match nucleo.finalizar_proceso(pid, crate::kernel::EstadoProceso::Detenido) {
                        Ok(()) => 1,
                        Err(_) => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_recargar",
                |mut caller: Caller<'_, EstadoHost>,
                 dest_ptr: i32,
                 codigo_ptr: i32,
                 max_fuel: i64|
                 -> i64 {
                    let destino = leer_texto_wasm(&caller, dest_ptr);
                    let fuente_o_ruta = leer_texto_wasm(&caller, codigo_ptr);

                    if let Err(e) = verificar_acceso_kernel(&caller, &destino) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }

                    let fuente = match resolver_codigo_o_archivo_kernel(
                        &caller,
                        &fuente_o_ruta,
                        "kernel_recargar",
                    ) {
                        Ok(s) => s,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };

                    // 1. Compilar y validar módulo WASM ANTES de tocar o pausar el proceso vivo
                    let (wasm_nuevo, caps_nuevo) = match crate::compilar_fuente(&fuente) {
                        Ok(res) => res,
                        Err(e) => {
                            lanzar_error_host(
                                &mut caller,
                                &format!("Error compilando hot-swap para '{}': {}", destino, e),
                            );
                            return -1;
                        }
                    };
                    if let Err(e) = validar_wasm_kernel(&wasm_nuevo, &caps_nuevo) {
                        lanzar_error_host(
                            &mut caller,
                            &format!("Módulo WASM inválido en hot-swap para '{}': {}", destino, e),
                        );
                        return -1;
                    }

                    let fuel_nuevo = if max_fuel > 0 {
                        max_fuel as u64
                    } else {
                        LimitesEjecucion::default().max_combustible
                    };
                    let padre_pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let entorno_hijo = std::sync::Arc::clone(&caller.data().entorno_proyecto);

                    // 2. Preparar relevo atómico (pausa buzón previo, reserva ruta y transfiere segmentos)
                    let prep = match nucleo.preparar_hotswap(
                        if padre_pid > 0 { Some(padre_pid) } else { None },
                        &destino,
                        caps_nuevo.clone(),
                        fuel_nuevo,
                        None,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };

                    // 3. Arrancar el proceso nuevo supervisando su inicio
                    let senal = SenalArranqueHotswap::nueva();
                    lanzar_hilo_proceso_kernel_con_senal(
                        std::sync::Arc::clone(&nucleo),
                        prep.pid_nuevo,
                        wasm_nuevo,
                        caps_nuevo,
                        fuel_nuevo,
                        entorno_hijo,
                        Some(std::sync::Arc::clone(&senal)),
                    );

                    // 4. Confirmar arranque o revertir automáticamente sin derribar el servicio
                    if let Err(err_arr) =
                        senal.esperar_arranque(std::time::Duration::from_millis(35))
                    {
                        let _ = nucleo.revertir_hotswap(&prep, &err_arr);
                        senal.resolver_transaccion(false, Some(&err_arr));
                        lanzar_error_host(
                            &mut caller,
                            &format!(
                                "Hot-swap revertido para '{}': el nuevo proceso @{} falló al iniciar ({})",
                                prep.direccion, prep.pid_nuevo, err_arr
                            ),
                        );
                        return -1;
                    }

                    match nucleo.confirmar_hotswap(&prep) {
                        Ok(_) => {
                            senal.resolver_transaccion(true, None);
                            prep.pid_nuevo as i64
                        }
                        Err(e) => {
                            let _ = nucleo.revertir_hotswap(&prep, &e);
                            senal.resolver_transaccion(false, Some(&e));
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_recargar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_montar",
                |mut caller: Caller<'_, EstadoHost>, alias_ptr: i32, dest_ptr: i32| {
                    let alias = leer_texto_wasm(&caller, alias_ptr);
                    let dest = leer_texto_wasm(&caller, dest_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &alias) {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }
                    if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }
                    if let Err(e) = caller.data().nucleo.montar(&alias, &dest) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_montar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_desmontar",
                |mut caller: Caller<'_, EstadoHost>, alias_ptr: i32| -> i32 {
                    let alias = leer_texto_wasm(&caller, alias_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &alias) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    match caller.data().nucleo.desmontar(&alias) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_desmontar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 dest_ptr: i32,
                 asunto_ptr: i32,
                 carga_ptr: i32|
                 -> i32 {
                    let dest = leer_texto_wasm(&caller, dest_ptr);
                    let asunto = leer_texto_wasm(&caller, asunto_ptr);
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    match nucleo
                        .resolver_direccion(&dest)
                        .and_then(|d| d.extraer_destino_remoto())
                    {
                        Ok(Some((nodo, destino_remoto))) => {
                            match despachar_ipc_remoto_kernel(
                                &mut caller,
                                &nucleo,
                                pid,
                                &nodo,
                                &destino_remoto,
                                &asunto,
                                &carga,
                                false,
                                5000,
                            ) {
                                Ok(resp) => {
                                    if resp == "1" {
                                        1
                                    } else {
                                        0
                                    }
                                }
                                Err(e) => {
                                    lanzar_error_host(&mut caller, &e);
                                    0
                                }
                            }
                        }
                        Ok(None) => match nucleo.enviar(pid, &dest, &asunto, &carga) {
                            Ok(true) => 1,
                            Ok(false) => 0,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                0
                            }
                        },
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_recibir",
                |mut caller: Caller<'_, EstadoHost>, timeout_ms: i64| -> i32 {
                    if let Some(ref senal) = caller.data().hotswap_arranque {
                        senal.marcar_listo();
                    }
                    let pid = caller.data().kernel_pid;
                    let t_ms = timeout_ms.max(0) as u64;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    match nucleo.recibir(pid, t_ms) {
                        Ok(Some(msg)) => {
                            let id_s = msg.id.to_string();
                            let corr_s = msg.corr_id.map(|c| c.to_string()).unwrap_or_default();
                            let origen_pid_s = msg.origen_pid.to_string();
                            let marca_s = msg.marca_ms.to_string();
                            let pares: Vec<(&str, &str)> = vec![
                                ("ok", "verdadero"),
                                ("id", id_s.as_str()),
                                ("corr_id", corr_s.as_str()),
                                ("origen_pid", origen_pid_s.as_str()),
                                ("origen", msg.origen_uri.as_str()),
                                ("destino", msg.destino.as_str()),
                                ("asunto", msg.asunto.as_str()),
                                ("carga", msg.carga.as_str()),
                                ("marca_ms", marca_s.as_str()),
                            ];
                            let ptr = escribir_mapa_textos_wasm(&mut caller, &pares);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Ok(None) => {
                            if t_ms > 0 {
                                recargar_combustible_espera(&mut caller);
                            }
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_llamar",
                |mut caller: Caller<'_, EstadoHost>,
                 dest_ptr: i32,
                 asunto_ptr: i32,
                 carga_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let dest = leer_texto_wasm(&caller, dest_ptr);
                    let asunto = leer_texto_wasm(&caller, asunto_ptr);
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                        lanzar_error_host(&mut caller, &e);
                        return ADDR_EMPTY_STR;
                    }
                    let pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let t_ms = timeout_ms.max(1) as u64;
                    match nucleo
                        .resolver_direccion(&dest)
                        .and_then(|d| d.extraer_destino_remoto())
                    {
                        Ok(Some((nodo, destino_remoto))) => {
                            match despachar_ipc_remoto_kernel(
                                &mut caller,
                                &nucleo,
                                pid,
                                &nodo,
                                &destino_remoto,
                                &asunto,
                                &carga,
                                true,
                                t_ms,
                            ) {
                                Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                                Err(e) => {
                                    lanzar_error_host(&mut caller, &e);
                                    ADDR_EMPTY_STR
                                }
                            }
                        }
                        Ok(None) => {
                            match nucleo.llamar_detallado(pid, &dest, &asunto, &carga, t_ms) {
                                Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                                Err(err) => {
                                    manejar_error_rpc_kernel(&mut caller, &nucleo, &err);
                                    ADDR_EMPTY_STR
                                }
                            }
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_llamar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_abrir",
                |mut caller: Caller<'_, EstadoHost>, dest_ptr: i32| -> i64 {
                    let dest = leer_texto_wasm(&caller, dest_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dest) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    if let Ok(Some((nodo, _))) = nucleo
                        .resolver_direccion(&dest)
                        .and_then(|d| d.extraer_destino_remoto())
                    {
                        if let Err(e) = verificar_acceso_red_kernel(&caller, &nodo) {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    }
                    match nucleo.abrir_handle(pid, &dest) {
                        Ok(h) => h as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_abrir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_cerrar",
                |mut caller: Caller<'_, EstadoHost>, handle: i64| -> i32 {
                    let Ok(h) = u32::try_from(handle) else {
                        return 0;
                    };
                    let pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    match nucleo.cerrar_handle(pid, h) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_enviar_id",
                |mut caller: Caller<'_, EstadoHost>,
                 handle: i64,
                 op_id: i64,
                 carga_ptr: i32|
                 -> i32 {
                    let Some(h) = u32::try_from(handle).ok().filter(|&v| v > 0) else {
                        lanzar_error_host(&mut caller, &format!("Handle IPC inválido: {}", handle));
                        return 0;
                    };
                    let Ok(op) = u32::try_from(op_id) else {
                        lanzar_error_host(
                            &mut caller,
                            &format!("op_id IPC fuera de rango: {}", op_id),
                        );
                        return 0;
                    };
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    let pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    match nucleo.resolver_handle(pid, h) {
                        Ok((_, crate::kernel::DestinoHandle::Local { .. })) => {
                            match nucleo.enviar_por_handle(pid, h, op, &carga) {
                                Ok(true) => 1,
                                Ok(false) => 0,
                                Err(e) => {
                                    lanzar_error_host(&mut caller, &e);
                                    0
                                }
                            }
                        }
                        Ok((
                            _,
                            crate::kernel::DestinoHandle::Remoto {
                                nodo,
                                destino_remoto,
                            },
                        )) => {
                            let asunto = format!("op:{}", op);
                            match despachar_ipc_remoto_kernel(
                                &mut caller,
                                &nucleo,
                                pid,
                                &nodo,
                                &destino_remoto,
                                &asunto,
                                &carga,
                                false,
                                5000,
                            ) {
                                Ok(resp) => {
                                    if resp == "1" {
                                        1
                                    } else {
                                        0
                                    }
                                }
                                Err(e) => {
                                    lanzar_error_host(&mut caller, &e);
                                    0
                                }
                            }
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_enviar_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_llamar_id",
                |mut caller: Caller<'_, EstadoHost>,
                 handle: i64,
                 op_id: i64,
                 carga_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let Some(h) = u32::try_from(handle).ok().filter(|&v| v > 0) else {
                        lanzar_error_host(&mut caller, &format!("Handle IPC inválido: {}", handle));
                        return ADDR_EMPTY_STR;
                    };
                    let Ok(op) = u32::try_from(op_id) else {
                        lanzar_error_host(
                            &mut caller,
                            &format!("op_id IPC fuera de rango: {}", op_id),
                        );
                        return ADDR_EMPTY_STR;
                    };
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    let pid = caller.data().kernel_pid;
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let t_ms = timeout_ms.max(1) as u64;
                    match nucleo.resolver_handle(pid, h) {
                        Ok((_, crate::kernel::DestinoHandle::Local { .. })) => {
                            match nucleo.llamar_por_handle_detallado(pid, h, op, &carga, t_ms) {
                                Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                                Err(err) => {
                                    manejar_error_rpc_kernel(&mut caller, &nucleo, &err);
                                    ADDR_EMPTY_STR
                                }
                            }
                        }
                        Ok((
                            _,
                            crate::kernel::DestinoHandle::Remoto {
                                nodo,
                                destino_remoto,
                            },
                        )) => {
                            let asunto = format!("op:{}", op);
                            match despachar_ipc_remoto_kernel(
                                &mut caller,
                                &nucleo,
                                pid,
                                &nodo,
                                &destino_remoto,
                                &asunto,
                                &carga,
                                true,
                                t_ms,
                            ) {
                                Ok(resp) => escribir_texto_wasm(&mut caller, &resp),
                                Err(e) => {
                                    lanzar_error_host(&mut caller, &e);
                                    ADDR_EMPTY_STR
                                }
                            }
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_llamar_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_responder",
                |mut caller: Caller<'_, EstadoHost>, corr_id: i64, carga_ptr: i32| -> i32 {
                    let pid = caller.data().kernel_pid;
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    match caller
                        .data()
                        .nucleo
                        .responder_como(pid, corr_id.max(0) as u64, &carga)
                    {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_responder: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_crear",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32, tamano: i64| {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }
                    let pid = caller.data().kernel_pid;
                    if let Err(e) =
                        caller
                            .data()
                            .nucleo
                            .mem_crear(pid, &dir, tamano.max(0) as usize)
                    {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_crear: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_otorgar",
                |mut caller: Caller<'_, EstadoHost>,
                 dir_ptr: i32,
                 destino_pid: i64,
                 escritura: i32| {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }
                    let pid = caller.data().kernel_pid;
                    let perm = if escritura != 0 {
                        crate::kernel::PermisoMem::LecturaEscritura
                    } else {
                        crate::kernel::PermisoMem::Lectura
                    };
                    if let Err(e) =
                        caller
                            .data()
                            .nucleo
                            .mem_otorgar(pid, &dir, destino_pid.max(0) as u64, perm)
                    {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_otorgar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_escribir",
                |mut caller: Caller<'_, EstadoHost>,
                 dir_ptr: i32,
                 offset: i64,
                 datos_ptr: i32|
                 -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let pid = caller.data().kernel_pid;
                    match caller.data().nucleo.mem_escribir(
                        pid,
                        &dir,
                        offset.max(0) as usize,
                        &datos,
                    ) {
                        Ok(ver) => ver as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_escribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_leer",
                |mut caller: Caller<'_, EstadoHost>,
                 dir_ptr: i32,
                 offset: i64,
                 longitud: i64|
                 -> i32 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return ADDR_EMPTY_STR;
                    }
                    let pid = caller.data().kernel_pid;
                    match caller.data().nucleo.mem_leer(
                        pid,
                        &dir,
                        offset.max(0) as usize,
                        longitud.max(0) as usize,
                    ) {
                        Ok((bytes, _ver)) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_leer: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_liberar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i32 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return 0;
                    }
                    let pid = caller.data().kernel_pid;
                    match caller.data().nucleo.mem_liberar(pid, &dir) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_liberar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_otorgar_modo",
                |mut caller: Caller<'_, EstadoHost>,
                 dir_ptr: i32,
                 destino_pid: i64,
                 modo_ptr: i32| {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }
                    let modo = leer_texto_wasm(&caller, modo_ptr);
                    let pid = caller.data().kernel_pid;
                    if let Err(e) = caller.data().nucleo.mem_otorgar_modo(
                        pid,
                        &dir,
                        destino_pid.max(0) as u64,
                        &modo,
                    ) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_otorgar_modo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_presentar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                    let pid = caller.data().kernel_pid;
                    match caller.data().nucleo.mem_presentar(pid, &dir) {
                        Ok(ver) => ver as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_presentar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_esperar",
                |mut caller: Caller<'_, EstadoHost>,
                 dir_ptr: i32,
                 version_conocida: i64,
                 timeout_ms: i64|
                 -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                    if let Some(ref senal) = caller.data().hotswap_arranque {
                        senal.marcar_listo();
                    }
                    let pid = caller.data().kernel_pid;
                    let ver_conocida = version_conocida.max(0) as u64;
                    let t_ms = timeout_ms.max(0) as u64;
                    match caller
                        .data()
                        .nucleo
                        .mem_esperar(pid, &dir, ver_conocida, t_ms)
                    {
                        Ok(ver) => {
                            if ver > ver_conocida || t_ms > 0 {
                                recargar_combustible_espera(&mut caller);
                            }
                            ver as i64
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_esperar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_mem_delta",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32, desde_version: i64| -> i32 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return ADDR_EMPTY_STR;
                    }
                    let pid = caller.data().kernel_pid;
                    match caller
                        .data()
                        .nucleo
                        .mem_delta(pid, &dir, desde_version.max(0) as u64)
                    {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_mem_delta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "kernel_inspeccionar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i32 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_kernel(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return ADDR_EMPTY_STR;
                    }
                    sincronizar_fuel_kernel(&caller);
                    match caller.data().nucleo.inspeccionar(&dir) {
                        Ok(json) => escribir_texto_wasm(&mut caller, &json),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando kernel_inspeccionar: {}", e))?;
    }

    // ---- LUX HOST: luxnet (LXP/1 full-duplex cifrado + relay NAT) ----
    if caps.luxnet {
        linker
            .func_wrap(
                "lux",
                "luxnet_mi_id",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    let id = caller.data().luxnet.mi_id();
                    escribir_texto_wasm(&mut caller, &id)
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_mi_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    if let Err(e) = verificar_acceso_luxnet(&caller, &dir) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                    match caller.data().luxnet.escuchar(&dir) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().luxnet.puerto(srv_id) {
                        Ok(p) => p as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64, timeout_ms: i64| -> i64 {
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.aceptar(srv_id, timeout_ms.max(0) as u64) {
                        Ok(conn_id) => conn_id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_conectar",
                |mut caller: Caller<'_, EstadoHost>, dest_ptr: i32| -> i64 {
                    let dest = leer_texto_wasm(&caller, dest_ptr);
                    if let Err(e) = verificar_acceso_luxnet(&caller, &dest) {
                        lanzar_error_host(&mut caller, &e);
                        return -1;
                    }
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.conectar(&dest, 10_000) {
                        Ok(conn_id) => conn_id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 conn_id: i64,
                 verbo_ptr: i32,
                 id_flujo: i64,
                 ruta_ptr: i32,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i32 {
                    let verbo = leer_texto_wasm(&caller, verbo_ptr);
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.enviar_peticion(
                        conn_id,
                        &verbo,
                        id_flujo.max(0) as u32,
                        &ruta,
                        &tipo,
                        datos,
                    ) {
                        Ok(()) => 1,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_recibir",
                |mut caller: Caller<'_, EstadoHost>, conn_id: i64, timeout_ms: i64| -> i32 {
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.recibir_peticion(conn_id, timeout_ms.max(0) as u64) {
                        Ok(Some((par, pet))) => {
                            let flujo_s = pet.id_flujo.to_string();
                            let bytes_s = pet.cuerpo.len().to_string();
                            let cuerpo_s = String::from_utf8_lossy(&pet.cuerpo).to_string();
                            let pares: Vec<(&str, &str)> = vec![
                                ("ok", "verdadero"),
                                ("verbo", pet.verbo.nombre()),
                                ("id_flujo", flujo_s.as_str()),
                                ("ruta", pet.ruta.as_str()),
                                ("tipo", pet.tipo_contenido.as_str()),
                                ("par", par.as_str()),
                                ("cuerpo", cuerpo_s.as_str()),
                                ("bytes", bytes_s.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Ok(None) => escribir_mapa_textos_wasm(&mut caller, &[]),
                        Err(e) => {
                            let pares = vec![
                                ("ok", "falso"),
                                ("cerrado", "verdadero"),
                                ("error", e.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_responder",
                |mut caller: Caller<'_, EstadoHost>,
                 conn_id: i64,
                 id_flujo: i64,
                 codigo: i64,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i32 {
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.responder(
                        conn_id,
                        id_flujo.max(0) as u32,
                        codigo.clamp(0, 255) as u8,
                        &tipo,
                        datos,
                    ) {
                        Ok(()) => 1,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_responder: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_emitir",
                |mut caller: Caller<'_, EstadoHost>,
                 conn_id: i64,
                 id_flujo: i64,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i32 {
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.responder(
                        conn_id,
                        id_flujo.max(0) as u32,
                        crate::lxp::EstadoLxp::Evento as u8,
                        &tipo,
                        datos,
                    ) {
                        Ok(()) => 1,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_emitir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_recibir_respuesta",
                |mut caller: Caller<'_, EstadoHost>, conn_id: i64, timeout_ms: i64| -> i32 {
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.recibir_respuesta(conn_id, timeout_ms.max(0) as u64) {
                        Ok(Some((par, resp))) => {
                            let est_s = (resp.estado as u8).to_string();
                            let flujo_s = resp.id_flujo.to_string();
                            let bytes_s = resp.cuerpo.len().to_string();
                            let cuerpo_s = String::from_utf8_lossy(&resp.cuerpo).to_string();
                            let pares: Vec<(&str, &str)> = vec![
                                ("ok", "verdadero"),
                                ("estado", est_s.as_str()),
                                ("id_flujo", flujo_s.as_str()),
                                ("tipo", resp.tipo_contenido.as_str()),
                                ("par", par.as_str()),
                                ("cuerpo", cuerpo_s.as_str()),
                                ("bytes", bytes_s.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Ok(None) => escribir_mapa_textos_wasm(&mut caller, &[]),
                        Err(e) => {
                            let pares = vec![
                                ("ok", "falso"),
                                ("cerrado", "verdadero"),
                                ("error", e.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_recibir_respuesta: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_cuerpo_bytes",
                |mut caller: Caller<'_, EstadoHost>, conn_id: i64| -> i32 {
                    match caller.data().luxnet.ultimo_cuerpo_bytes(conn_id) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_cuerpo_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_cerrar",
                |caller: Caller<'_, EstadoHost>, handle_id: i64| -> i32 {
                    if caller.data().luxnet.cerrar(handle_id) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_unir",
                |mut caller: Caller<'_, EstadoHost>,
                 sala_ptr: i32,
                 conn_id: i64,
                 id_flujo: i64|
                 -> i32 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.sala_unir(&sala, conn_id, id_flujo.max(0) as u32) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_unir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_salir",
                |caller: Caller<'_, EstadoHost>, sala_ptr: i32, conn_id: i64| -> i32 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    if caller.data().luxnet.sala_salir(&sala, conn_id) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_salir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_difundir",
                |caller: Caller<'_, EstadoHost>,
                 sala_ptr: i32,
                 tipo_ptr: i32,
                 datos_ptr: i32|
                 -> i64 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    let tipo = leer_texto_wasm(&caller, tipo_ptr);
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    caller.data().luxnet.sala_difundir(&sala, &tipo, datos) as i64
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_difundir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_recibir",
                |mut caller: Caller<'_, EstadoHost>, sala_ptr: i32, timeout_ms: i64| -> i32 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().luxnet);
                    match gestor.sala_recibir(&sala, timeout_ms.max(0) as u64) {
                        Some(ev) if ev.desconectado => {
                            let cid_s = ev.conn_id.to_string();
                            let pares = vec![
                                ("ok", "falso"),
                                ("desconectado", "verdadero"),
                                ("conn_id", cid_s.as_str()),
                                ("error", ev.error.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Some(ev) => {
                            if let Some(pet) = ev.peticion {
                                let cid_s = ev.conn_id.to_string();
                                let flujo_s = pet.id_flujo.to_string();
                                let bytes_s = pet.cuerpo.len().to_string();
                                let cuerpo_s = String::from_utf8_lossy(&pet.cuerpo).to_string();
                                let pares: Vec<(&str, &str)> = vec![
                                    ("ok", "verdadero"),
                                    ("conn_id", cid_s.as_str()),
                                    ("verbo", pet.verbo.nombre()),
                                    ("id_flujo", flujo_s.as_str()),
                                    ("ruta", pet.ruta.as_str()),
                                    ("tipo", pet.tipo_contenido.as_str()),
                                    ("par", ev.par.as_str()),
                                    ("cuerpo", cuerpo_s.as_str()),
                                    ("bytes", bytes_s.as_str()),
                                ];
                                escribir_mapa_textos_wasm(&mut caller, &pares)
                            } else {
                                escribir_mapa_textos_wasm(&mut caller, &[])
                            }
                        }
                        None => escribir_mapa_textos_wasm(&mut caller, &[]),
                    }
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "luxnet_sala_contar",
                |caller: Caller<'_, EstadoHost>, sala_ptr: i32| -> i64 {
                    let sala = leer_texto_wasm(&caller, sala_ptr);
                    caller.data().luxnet.sala_contar(&sala) as i64
                },
            )
            .map_err(|e| format!("Error enlazando luxnet_sala_contar: {}", e))?;
    }

    if caps.puente {
        linker
            .func_wrap(
                "lux",
                "puente_disponible",
                |caller: Caller<'_, EstadoHost>, rt_ptr: i32| -> i32 {
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    match crate::puente::verificar_runtime_autorizado(&caller.data().caps, &rt) {
                        Ok(limpio) if crate::puente::runtime_en_path(&limpio) => 1,
                        _ => 0,
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_disponible: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 rt_ptr: i32,
                 args_ptr: i32,
                 entrada_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let entrada = leer_texto_wasm(&caller, entrada_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::puente::ejecutar_puntual(
                        &caps_act,
                        &rt,
                        &args,
                        &entrada,
                        timeout_ms.max(0) as u64,
                    ) {
                        Ok(res) => {
                            let ok_s = if res.ok { "verdadero" } else { "falso" };
                            let to_s = if res.timeout { "verdadero" } else { "falso" };
                            let cod_s = res.codigo.to_string();
                            let pares = vec![
                                ("ok", ok_s),
                                ("codigo", cod_s.as_str()),
                                ("salida", res.salida.as_str()),
                                ("error", res.error.as_str()),
                                ("timeout", to_s),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_lanzar",
                |mut caller: Caller<'_, EstadoHost>,
                 uri_ptr: i32,
                 rt_ptr: i32,
                 args_ptr: i32|
                 -> i64 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let caps_act = caller.data().caps.clone();
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let padre_pid = caller.data().kernel_pid;
                    let gestor = std::sync::Arc::clone(&caller.data().puente);
                    match gestor.lanzar(&caps_act, &nucleo, padre_pid, &uri, &rt, &args) {
                        Ok(pid) => pid as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_lanzar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_lanzar_politica",
                |mut caller: Caller<'_, EstadoHost>,
                 uri_ptr: i32,
                 rt_ptr: i32,
                 args_ptr: i32,
                 politica_ptr: i32|
                 -> i64 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let rt = leer_texto_wasm(&caller, rt_ptr);
                    let args = leer_lista_textos_wasm(&caller, args_ptr);
                    let politica_str = leer_texto_wasm(&caller, politica_ptr);
                    let politica = match crate::kernel::PoliticaReinicio::desde_str(&politica_str) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let caps_act = caller.data().caps.clone();
                    let nucleo = std::sync::Arc::clone(&caller.data().nucleo);
                    let padre_pid = caller.data().kernel_pid;
                    let gestor = std::sync::Arc::clone(&caller.data().puente);
                    match gestor.lanzar_con_politica(
                        &caps_act, &nucleo, padre_pid, &uri, &rt, &args, politica,
                    ) {
                        Ok(pid) => pid as i64,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_lanzar_politica: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_llamar",
                |mut caller: Caller<'_, EstadoHost>,
                 uri_ptr: i32,
                 asunto_ptr: i32,
                 carga_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let asunto = leer_texto_wasm(&caller, asunto_ptr);
                    let carga = leer_texto_wasm(&caller, carga_ptr);
                    let gestor = std::sync::Arc::clone(&caller.data().puente);
                    match gestor.llamar(&uri, &asunto, &carga, timeout_ms.max(0) as u64) {
                        Ok(resp) => {
                            let ok_s = if resp.ok { "verdadero" } else { "falso" };
                            let pares = vec![
                                ("ok", ok_s),
                                ("carga", resp.carga.as_str()),
                                ("error", resp.error.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_llamar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_detener",
                |caller: Caller<'_, EstadoHost>, uri_ptr: i32| -> i32 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    if caller.data().puente.detener(&uri) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando puente_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "puente_estado",
                |mut caller: Caller<'_, EstadoHost>, uri_ptr: i32| -> i32 {
                    let uri = leer_texto_wasm(&caller, uri_ptr);
                    let est = caller.data().puente.estado(&uri);
                    let existe_s = if est.existe { "verdadero" } else { "falso" };
                    let activo_s = if est.activo { "verdadero" } else { "falso" };
                    let pid_s = est.pid.to_string();
                    let os_pid_s = est.os_pid.to_string();
                    let reinicios_s = est.reinicios.to_string();
                    let backoff_s = est.backoff_ms.to_string();
                    let pares = vec![
                        ("existe", existe_s),
                        ("uri", est.uri.as_str()),
                        ("estado", est.estado.as_str()),
                        ("activo", activo_s),
                        ("pid", pid_s.as_str()),
                        ("os_pid", os_pid_s.as_str()),
                        ("politica", est.politica.as_str()),
                        ("reinicios", reinicios_s.as_str()),
                        ("backoff_ms", backoff_s.as_str()),
                        ("ultimo_error", est.ultimo_error.as_str()),
                    ];
                    escribir_mapa_textos_wasm(&mut caller, &pares)
                },
            )
            .map_err(|e| format!("Error enlazando puente_estado: {}", e))?;
    }

    if caps.docker {
        linker
            .func_wrap(
                "lux",
                "docker_ping",
                |mut caller: Caller<'_, EstadoHost>, ep_ptr: i32| -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::ping(&caps_act, &ep) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_ping: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_listar",
                |mut caller: Caller<'_, EstadoHost>, ep_ptr: i32, todos: i32| -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::listar_contenedores(&caps_act, &ep, todos != 0) {
                        Ok(json) => escribir_texto_wasm(&mut caller, &json),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_texto_wasm(&mut caller, "[]")
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_listar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 ep_ptr: i32,
                 img_ptr: i32,
                 cmd_ptr: i32,
                 env_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let img = leer_texto_wasm(&caller, img_ptr);
                    let cmd = leer_lista_textos_wasm(&caller, cmd_ptr);
                    let env = leer_lista_textos_wasm(&caller, env_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::ejecutar_contenedor(
                        &caps_act,
                        &ep,
                        &img,
                        &cmd,
                        &env,
                        timeout_ms.max(0) as u64,
                    ) {
                        Ok(res) => {
                            let ok_s = if res.ok { "verdadero" } else { "falso" };
                            let cod_s = res.codigo.to_string();
                            let pares = vec![
                                ("ok", ok_s),
                                ("id", res.id.as_str()),
                                ("codigo", cod_s.as_str()),
                                ("salida", res.salida.as_str()),
                                ("error", res.error.as_str()),
                            ];
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_mapa_textos_wasm(&mut caller, &[])
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_logs",
                |mut caller: Caller<'_, EstadoHost>,
                 ep_ptr: i32,
                 id_ptr: i32,
                 ultimas: i64|
                 -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::obtener_logs(&caps_act, &ep, &id, ultimas.max(0) as u64) {
                        Ok(logs) => escribir_texto_wasm(&mut caller, &logs),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            escribir_texto_wasm(&mut caller, "")
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_logs: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "docker_detener",
                |mut caller: Caller<'_, EstadoHost>, ep_ptr: i32, id_ptr: i32| -> i32 {
                    let ep = leer_texto_wasm(&caller, ep_ptr);
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let caps_act = caller.data().caps.clone();
                    match crate::docker::detener_contenedor(&caps_act, &ep, &id) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando docker_detener: {}", e))?;
    }

    // ---- LUX HOST: base_datos (SQLite embebido) ----
    if caps.base_datos {
        linker
            .func_wrap(
                "lux",
                "db_abrir",
                |mut caller: Caller<'_, EstadoHost>, ruta_ptr: i32| -> i64 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    match intentar_reproducir(&mut caller, "db_abrir") {
                        PasoReplay::Valor(ResultadoEvento::Entero(id)) => return id,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    if !caller.data().caps.base_datos {
                        lanzar_error_host(
                            &mut caller,
                            "permiso denegado: 'db_abrir' requiere 'pide base_datos'",
                        );
                        return -1;
                    }
                    let permitidas = caller.data().rutas_base_datos.clone();
                    let libre = caller.data().base_datos_libre;
                    match caller.data_mut().bd.abrir(&ruta, &permitidas, libre) {
                        Ok(id) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_abrir",
                                ruta,
                                ResultadoEvento::Entero(id),
                                false,
                            );
                            id
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_abrir",
                                ruta,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_abrir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ejecutar",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i64 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    match intentar_reproducir(&mut caller, "db_ejecutar") {
                        PasoReplay::Valor(ResultadoEvento::Entero(n)) => return n,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.ejecutar(db_id, &sql, &params) {
                        Ok(n) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ejecutar",
                                sql,
                                ResultadoEvento::Entero(n),
                                false,
                            );
                            n
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ejecutar",
                                sql,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ejecutar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    match intentar_reproducir(&mut caller, "db_consultar") {
                        PasoReplay::Valor(ResultadoEvento::Texto(json)) => {
                            return escribir_texto_wasm(&mut caller, &json);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.consultar(db_id, &sql, &params) {
                        Ok(json) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar",
                                sql,
                                ResultadoEvento::Texto(json.clone()),
                                false,
                            );
                            escribir_texto_wasm(&mut caller, &json)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar",
                                sql,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_consultar_uno",
                |mut caller: Caller<'_, EstadoHost>,
                 db_id: i64,
                 sql_ptr: i32,
                 params_ptr: i32|
                 -> i32 {
                    let sql = leer_texto_wasm(&caller, sql_ptr);
                    match intentar_reproducir(&mut caller, "db_consultar_uno") {
                        PasoReplay::Valor(ResultadoEvento::Mapa(fila)) => {
                            let pares: Vec<(&str, &str)> =
                                fila.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            return escribir_mapa_textos_wasm(&mut caller, &pares);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    let params = leer_lista_textos_wasm(&caller, params_ptr);
                    match caller.data_mut().bd.consultar_uno(db_id, &sql, &params) {
                        Ok(fila) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar_uno",
                                sql,
                                ResultadoEvento::Mapa(fila.clone()),
                                false,
                            );
                            let pares: Vec<(&str, &str)> =
                                fila.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                            escribir_mapa_textos_wasm(&mut caller, &pares)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_consultar_uno",
                                sql,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_consultar_uno: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_ultimo_id",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| -> i64 {
                    match intentar_reproducir(&mut caller, "db_ultimo_id") {
                        PasoReplay::Valor(ResultadoEvento::Entero(id)) => return id,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data().bd.ultimo_id(db_id) {
                        Ok(id) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ultimo_id",
                                String::new(),
                                ResultadoEvento::Entero(id),
                                false,
                            );
                            id
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_ultimo_id",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_ultimo_id: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_iniciar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    match intentar_reproducir(&mut caller, "db_iniciar") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().bd.iniciar(db_id) {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "db_iniciar",
                            String::new(),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_iniciar",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_iniciar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_confirmar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    match intentar_reproducir(&mut caller, "db_confirmar") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().bd.confirmar(db_id) {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "db_confirmar",
                            String::new(),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_confirmar",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_confirmar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_revertir",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    match intentar_reproducir(&mut caller, "db_revertir") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().bd.revertir(db_id) {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "db_revertir",
                            String::new(),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "db_revertir",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando db_revertir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "db_cerrar",
                |mut caller: Caller<'_, EstadoHost>, db_id: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    caller.data_mut().bd.cerrar(db_id);
                },
            )
            .map_err(|e| format!("Error enlazando db_cerrar: {}", e))?;
    }

    // ---- LUX HOST: cripto (ring) ----
    if caps.cripto {
        linker
            .func_wrap(
                "lux",
                "sha256",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "sha256_bytes",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::sha256_hex(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando sha256_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&caller, clave_ptr);
                    let msg = leer_bytes_wasm(&caller, msg_ptr);
                    let hex = crate::cripto::hmac_sha256_hex(&clave, &msg);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hmac_sha256_bytes",
                |mut caller: Caller<'_, EstadoHost>, clave_ptr: i32, msg_ptr: i32| -> i32 {
                    let clave = leer_bytes_wasm(&caller, clave_ptr);
                    let msg = leer_bytes_wasm(&caller, msg_ptr);
                    let mac = crate::cripto::hmac_sha256_bytes(&clave, &msg);
                    escribir_bytes_wasm(&mut caller, &mac)
                },
            )
            .map_err(|e| format!("Error enlazando hmac_sha256_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let hex = crate::cripto::hex_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &hex)
                },
            )
            .map_err(|e| format!("Error enlazando hex_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "hex_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::hex_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando hex_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let b64 = crate::cripto::base64_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::base64_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_codificar",
                |mut caller: Caller<'_, EstadoHost>, datos_ptr: i32| -> i32 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    let b64 = crate::cripto::base64url_codificar(&datos);
                    escribir_texto_wasm(&mut caller, &b64)
                },
            )
            .map_err(|e| format!("Error enlazando base64url_codificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "base64url_decodificar",
                |mut caller: Caller<'_, EstadoHost>, txt_ptr: i32| -> i32 {
                    let txt = leer_texto_wasm(&caller, txt_ptr);
                    match crate::cripto::base64url_decodificar(&txt) {
                        Ok(bytes) => escribir_bytes_wasm(&mut caller, &bytes),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando base64url_decodificar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "aleatorio_bytes",
                |mut caller: Caller<'_, EstadoHost>, n: i64| -> i32 {
                    match intentar_reproducir(&mut caller, "aleatorio_bytes") {
                        PasoReplay::Valor(ResultadoEvento::Bytes(bytes)) => {
                            return escribir_bytes_wasm(&mut caller, &bytes);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    match crate::cripto::aleatorio_bytes(n) {
                        Ok(bytes) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "aleatorio_bytes",
                                format!("n={}", n),
                                ResultadoEvento::Bytes(bytes.clone()),
                                false,
                            );
                            escribir_bytes_wasm(&mut caller, &bytes)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "aleatorio_bytes",
                                format!("n={}", n),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando aleatorio_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "uuid_v4",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    match intentar_reproducir(&mut caller, "uuid_v4") {
                        PasoReplay::Valor(ResultadoEvento::Texto(u)) => {
                            return escribir_texto_wasm(&mut caller, &u);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    match crate::cripto::uuid_v4() {
                        Ok(u) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "uuid_v4",
                                String::new(),
                                ResultadoEvento::Texto(u.clone()),
                                false,
                            );
                            escribir_texto_wasm(&mut caller, &u)
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "uuid_v4",
                                String::new(),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando uuid_v4: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "comparar_constante",
                |caller: Caller<'_, EstadoHost>, a_ptr: i32, b_ptr: i32| -> i32 {
                    let a = leer_bytes_wasm(&caller, a_ptr);
                    let b = leer_bytes_wasm(&caller, b_ptr);
                    if crate::cripto::comparar_constante(&a, &b) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando comparar_constante: {}", e))?;
    }

    // ---- LUX HOST: red (WebSockets RFC 6455) ----
    if caps.red {
        linker
            .func_wrap(
                "lux",
                "ws_conectar",
                |mut caller: Caller<'_, EstadoHost>, url_ptr: i32| -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.conectar(&url, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return -1;
                            }
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_enviar",
                |mut caller: Caller<'_, EstadoHost>, id: i64, msg_ptr: i32| {
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    if let Err(e) = caller.data_mut().red.enviar_texto(id, &msg) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_recibir",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().red.recibir_texto(id) {
                        Ok(msg) => {
                            let ptr = escribir_texto_wasm(&mut caller, &msg);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return ADDR_EMPTY_STR;
                            }
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_enviar_bytes",
                |mut caller: Caller<'_, EstadoHost>, id: i64, datos_ptr: i32| {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    if let Err(e) = caller.data_mut().red.enviar_bytes(id, &datos) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_enviar_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_recibir_bytes",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().red.recibir_bytes(id) {
                        Ok(datos) => {
                            let ptr = escribir_bytes_wasm(&mut caller, &datos);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return ADDR_EMPTY_STR;
                            }
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_recibir_bytes: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando ws_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.tcp_escuchar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data().red.tcp_puerto(srv_id) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.tcp_aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_conectar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.tcp_conectar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_leer",
                |mut caller: Caller<'_, EstadoHost>, id: i64, max: i64| -> i32 {
                    match caller.data_mut().red.tcp_leer(id, max) {
                        Ok(datos) => escribir_bytes_wasm(&mut caller, &datos),
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_leer: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_escribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, datos_ptr: i32| -> i64 {
                    let datos = leer_bytes_wasm(&caller, datos_ptr);
                    match caller.data_mut().red.tcp_escribir(id, &datos) {
                        Ok(n) => n,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_escribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_timeout",
                |mut caller: Caller<'_, EstadoHost>, id: i64, seg: i64| {
                    if let Err(e) = caller.data_mut().red.tcp_timeout(id, seg) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    caller.data_mut().red.tcp_cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando tcp_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tcp_puente",
                |mut caller: Caller<'_, EstadoHost>, id_a: i64, id_b: i64| {
                    if let Err(e) = caller.data_mut().red.tcp_puente(id_a, id_b) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tcp_puente: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "ws_puente_tcp",
                |mut caller: Caller<'_, EstadoHost>, id_ws: i64, id_tcp: i64| {
                    if let Err(e) = caller.data_mut().red.ws_puente_tcp(id_ws, id_tcp) {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando ws_puente_tcp: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tls_conectar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.tls_conectar(&dir, &permitidos) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tls_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "tls_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match caller.data_mut().red.tls_aceptar(srv_id) {
                        Ok(id) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            id
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando tls_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_obtener",
                |mut caller: Caller<'_, EstadoHost>, url_ptr: i32| -> i32 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_obtener(&url, &permitidos) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_obtener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_enviar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_enviar_timeout",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        timeout_ms,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                ],
                            )
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_enviar_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_peticion",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        30_000,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("ok", "verdadero"),
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                    ("error", ""),
                                ],
                            )
                        }
                        Err(e) => {
                            if e.starts_with("permiso denegado:") || e.starts_with("bloqueo anti-")
                            {
                                lanzar_error_host(&mut caller, &e);
                                0
                            } else {
                                escribir_mapa_textos_wasm(
                                    &mut caller,
                                    &[
                                        ("ok", "falso"),
                                        ("estado", "0"),
                                        ("cuerpo", ""),
                                        ("cabeceras", "{}"),
                                        ("url_final", ""),
                                        ("error", &e),
                                    ],
                                )
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_peticion: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_peticion_timeout",
                |mut caller: Caller<'_, EstadoHost>,
                 metodo_ptr: i32,
                 url_ptr: i32,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 timeout_ms: i64|
                 -> i32 {
                    let metodo = leer_texto_wasm(&caller, metodo_ptr);
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().red.http_enviar_con_timeout(
                        &metodo,
                        &url,
                        &cabeceras,
                        &cuerpo,
                        &permitidos,
                        timeout_ms,
                    ) {
                        Ok(resp) => {
                            let estado = resp.estado.to_string();
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("ok", "verdadero"),
                                    ("estado", &estado),
                                    ("cuerpo", &resp.cuerpo),
                                    ("cabeceras", &resp.cabeceras_json),
                                    ("url_final", &resp.url_final),
                                    ("error", ""),
                                ],
                            )
                        }
                        Err(e) => {
                            if e.starts_with("permiso denegado:") || e.starts_with("bloqueo anti-")
                            {
                                lanzar_error_host(&mut caller, &e);
                                0
                            } else {
                                escribir_mapa_textos_wasm(
                                    &mut caller,
                                    &[
                                        ("ok", "falso"),
                                        ("estado", "0"),
                                        ("cuerpo", ""),
                                        ("cabeceras", "{}"),
                                        ("url_final", ""),
                                        ("error", &e),
                                    ],
                                )
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_peticion_timeout: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_escuchar",
                |mut caller: Caller<'_, EstadoHost>, dir_ptr: i32| -> i64 {
                    let dir = leer_texto_wasm(&caller, dir_ptr);
                    match intentar_reproducir(&mut caller, "http_escuchar") {
                        PasoReplay::Valor(ResultadoEvento::Entero(id)) => return id,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().red.http_escuchar(&dir, &permitidos) {
                        Ok(id) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_escuchar",
                                dir,
                                ResultadoEvento::Entero(id),
                                false,
                            );
                            id
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_escuchar",
                                dir,
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_escuchar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_puerto",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i64 {
                    match intentar_reproducir(&mut caller, "http_puerto") {
                        PasoReplay::Valor(ResultadoEvento::Entero(p)) => return p,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return -1,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data().red.http_puerto(srv_id) {
                        Ok(p) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_puerto",
                                format!("srv={}", srv_id),
                                ResultadoEvento::Entero(p),
                                false,
                            );
                            p
                        }
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_puerto",
                                format!("srv={}", srv_id),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_puerto: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_aceptar",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    match intentar_reproducir(&mut caller, "http_aceptar") {
                        PasoReplay::Valor(ResultadoEvento::Mapa(pares)) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            let refs: Vec<(&str, &str)> = pares
                                .iter()
                                .map(|(k, v)| (k.as_str(), v.as_str()))
                                .collect();
                            return escribir_mapa_textos_wasm(&mut caller, &refs);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return 0,
                        PasoReplay::NoActivo => {}
                    }
                    match caller.data_mut().red.http_aceptar(srv_id) {
                        Ok(req) => {
                            let fuel = caller.data().max_combustible;
                            if fuel > 0 {
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(fuel);
                            }
                            let pares = vec![
                                ("id".to_string(), req.id.clone()),
                                ("metodo".to_string(), req.metodo.clone()),
                                ("ruta".to_string(), req.ruta.clone()),
                                ("consulta".to_string(), req.consulta.clone()),
                                ("cabeceras".to_string(), req.cabeceras_json.clone()),
                                ("cuerpo".to_string(), req.cuerpo.clone()),
                                ("ip".to_string(), req.ip.clone()),
                            ];
                            registrar_evento_wasm(
                                &mut caller,
                                "http_aceptar",
                                format!("{} {}", req.metodo, req.ruta),
                                ResultadoEvento::Mapa(pares),
                                true,
                            );
                            escribir_mapa_textos_wasm(
                                &mut caller,
                                &[
                                    ("id", &req.id),
                                    ("metodo", &req.metodo),
                                    ("ruta", &req.ruta),
                                    ("consulta", &req.consulta),
                                    ("cabeceras", &req.cabeceras_json),
                                    ("cuerpo", &req.cuerpo),
                                    ("ip", &req.ip),
                                ],
                            )
                        }
                        Err(e) => {
                            if e == crate::red::SENAL_RECARGA_CALIENTE {
                                caller.data_mut().detenido_por_recarga = true;
                                let _ =
                                    wasmi::AsContextMut::as_context_mut(&mut caller).set_fuel(0);
                                return 0;
                            }
                            registrar_evento_wasm(
                                &mut caller,
                                "http_aceptar",
                                format!("srv={}", srv_id),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_aceptar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_responder",
                |mut caller: Caller<'_, EstadoHost>,
                 id_ptr: i32,
                 estado: i64,
                 cab_ptr: i32,
                 cuerpo_ptr: i32| {
                    match intentar_reproducir(&mut caller, "http_responder") {
                        PasoReplay::Valor(ResultadoEvento::Vacio) => return,
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => return,
                        PasoReplay::NoActivo => {}
                    }
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    match caller
                        .data_mut()
                        .red
                        .http_responder(&id, estado, &cabeceras, &cuerpo)
                    {
                        Ok(()) => registrar_evento_wasm(
                            &mut caller,
                            "http_responder",
                            format!("status={}", estado),
                            ResultadoEvento::Vacio,
                            false,
                        ),
                        Err(e) => {
                            registrar_evento_wasm(
                                &mut caller,
                                "http_responder",
                                format!("status={}", estado),
                                ResultadoEvento::Error(e.clone()),
                                false,
                            );
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_responder: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    caller.data_mut().red.http_cerrar(id);
                },
            )
            .map_err(|e| format!("Error enlazando http_cerrar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_filtrar_con",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64, fn_ptr: i32| {
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let wasm_bytes = caller.data().wasm_actual.clone();
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let heap_base = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            let limite = heap_base.min(data.len());
                            data[..limite].to_vec()
                        })
                        .unwrap_or_default();
                    let res = crate::firewall::FiltroFirewall::nuevo(
                        &wasm_bytes,
                        &nombre_fn,
                        &memoria_estatica,
                    )
                    .and_then(|filtro| caller.data_mut().red.registrar_filtro(srv_id, filtro));
                    if let Err(e) = res {
                        lanzar_error_host(&mut caller, &e);
                    }
                },
            )
            .map_err(|e| format!("Error enlazando red_filtrar_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_filtro_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    match intentar_reproducir(&mut caller, "red_filtro_estadisticas") {
                        PasoReplay::Valor(ResultadoEvento::Mapa(pares)) => {
                            let refs: Vec<(&str, &str)> = pares
                                .iter()
                                .map(|(k, v)| (k.as_str(), v.as_str()))
                                .collect();
                            return escribir_mapa_textos_wasm(&mut caller, &refs);
                        }
                        PasoReplay::Valor(ResultadoEvento::Error(e)) => {
                            lanzar_error_host(&mut caller, &e);
                            return escribir_mapa_textos_wasm(&mut caller, &[]);
                        }
                        PasoReplay::Detenido | PasoReplay::Valor(_) => {
                            return escribir_mapa_textos_wasm(&mut caller, &[]);
                        }
                        PasoReplay::NoActivo => {}
                    }
                    let pares = if caller.data().red.tiene_filtro(srv_id) {
                        caller.data().red.filtro_estadisticas(srv_id)
                    } else {
                        caller
                            .data()
                            .pools_workers
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&srv_id).cloned())
                            .and_then(|pool| pool.estadisticas_firewall())
                            .unwrap_or_else(|| caller.data().red.filtro_estadisticas(srv_id))
                    };
                    registrar_evento_wasm(
                        &mut caller,
                        "red_filtro_estadisticas",
                        srv_id.to_string(),
                        ResultadoEvento::Mapa(pares.clone()),
                        false,
                    );
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando red_filtro_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "firewall_contar",
                |mut caller: Caller<'_, EstadoHost>, _clave_ptr: i32, _ventana_ms: i64| -> i64 {
                    lanzar_error_host(
                        &mut caller,
                        "firewall_contar() solo puede usarse dentro de una función registrada con red_filtrar_con()",
                    );
                    0
                },
            )
            .map_err(|e| format!("Error enlazando firewall_contar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "firewall_banear",
                |mut caller: Caller<'_, EstadoHost>, _ip_ptr: i32, _duracion_ms: i64| {
                    lanzar_error_host(
                        &mut caller,
                        "firewall_banear() solo puede usarse dentro de una función registrada con red_filtrar_con()",
                    );
                },
            )
            .map_err(|e| format!("Error enlazando firewall_banear: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_servir_con",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64, fn_ptr: i32, num_workers: i64| {
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let heap_base = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            let limite = heap_base.min(data.len());
                            data[..limite].to_vec()
                        })
                        .unwrap_or_default();

                    let extraido = match caller.data_mut().red.extraer_servidor_http(srv_id) {
                        Ok(e) => e,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                    };

                    let cfg = {
                        let d = caller.data();
                        crate::workers::ConfigPoolWorkers {
                            srv_id,
                            nombre_fn,
                            num_workers,
                            wasm_bytes: d.wasm_actual.clone(),
                            memoria_estatica,
                            caps: d.caps.clone(),
                            args: d.args.clone(),
                            estado_persistente: std::sync::Arc::clone(&d.estado_persistente),
                            kv: std::sync::Arc::clone(&d.kv),
                            caches_http: std::sync::Arc::clone(&d.caches_http),
                            colas: std::sync::Arc::clone(&d.colas),
                            tareas_cron: std::sync::Arc::clone(&d.tareas_cron),
                            pools_workers: std::sync::Arc::clone(&d.pools_workers),
                            enrutadores: std::sync::Arc::clone(&d.enrutadores),
                            senal_recarga: d.senal_recarga.clone(),
                            limites: LimitesEjecucion {
                                max_memoria_bytes: LimitesEjecucion::default().max_memoria_bytes,
                                max_combustible: d.max_combustible,
                            },
                            entorno_proyecto: std::sync::Arc::clone(&d.entorno_proyecto),
                        }
                    };

                    let (extraido_devuelto, res) =
                        crate::workers::ejecutar_pool_http(cfg, extraido);
                    caller
                        .data_mut()
                        .red
                        .restaurar_servidor_http(srv_id, extraido_devuelto);

                    match res {
                        Ok(true) => {
                            caller.data_mut().detenido_por_recarga = true;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_servir_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_servir_detener",
                |caller: Caller<'_, EstadoHost>, srv_id: i64| {
                    if let Ok(mapa) = caller.data().pools_workers.lock() {
                        if let Some(ctrl) = mapa.get(&srv_id) {
                            ctrl.detener
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_servir_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_workers_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let pares = caller
                        .data()
                        .pools_workers
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .map(|ctrl| ctrl.estadisticas())
                        .unwrap_or_else(|| {
                            vec![
                                ("activo".to_string(), "falso".to_string()),
                                ("workers".to_string(), "0".to_string()),
                                ("procesadas".to_string(), "0".to_string()),
                                ("en_vuelo".to_string(), "0".to_string()),
                                ("errores".to_string(), "0".to_string()),
                                ("cola_rechazadas".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando http_workers_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_enrutar_con",
                |mut caller: Caller<'_, EstadoHost>,
                 srv_id: i64,
                 fn_ptr: i32,
                 max_conexiones: i64| {
                    let nombre_fn = leer_texto_wasm(&caller, fn_ptr);
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let memoria_estatica: Vec<u8> = caller
                        .get_export("memory")
                        .and_then(|e| e.into_memory())
                        .map(|mem| {
                            let data = mem.data(&caller);
                            let off = ADDR_HEAP_BASE as usize;
                            let heap_base = if off + 4 <= data.len() {
                                u32::from_le_bytes([
                                    data[off],
                                    data[off + 1],
                                    data[off + 2],
                                    data[off + 3],
                                ]) as usize
                            } else {
                                0
                            };
                            let limite = heap_base.min(data.len());
                            data[..limite].to_vec()
                        })
                        .unwrap_or_default();

                    let extraido = match caller.data_mut().red.extraer_servidor_enrutador(srv_id) {
                        Ok(e) => e,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return;
                        }
                    };

                    let cfg = {
                        let d = caller.data();
                        crate::enrutador::ConfigEnrutador {
                            srv_id,
                            nombre_fn,
                            max_conexiones,
                            wasm_bytes: d.wasm_actual.clone(),
                            memoria_estatica,
                            destinos_red: d.destinos_red.clone(),
                            enrutadores: std::sync::Arc::clone(&d.enrutadores),
                            senal_recarga: d.senal_recarga.clone(),
                        }
                    };

                    let (extraido_devuelto, res) =
                        crate::enrutador::ejecutar_enrutador(cfg, extraido);
                    caller
                        .data_mut()
                        .red
                        .restaurar_servidor_enrutador(srv_id, extraido_devuelto);

                    match res {
                        Ok(true) => {
                            caller.data_mut().detenido_por_recarga = true;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando red_enrutar_con: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "red_enrutador_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let pares = caller
                        .data()
                        .enrutadores
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .map(|ctrl| ctrl.estadisticas())
                        .unwrap_or_else(|| {
                            vec![
                                ("activo".to_string(), "falso".to_string()),
                                ("funcion".to_string(), String::new()),
                                ("enrutadas".to_string(), "0".to_string()),
                                ("bloqueadas".to_string(), "0".to_string()),
                                ("errores_backend".to_string(), "0".to_string()),
                                ("rechazadas_limite".to_string(), "0".to_string()),
                                ("activas".to_string(), "0".to_string()),
                                ("bytes_enviados".to_string(), "0".to_string()),
                                ("bytes_recibidos".to_string(), "0".to_string()),
                                ("ultimo_us".to_string(), "0".to_string()),
                                ("promedio_us".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando red_enrutador_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_balancear",
                |mut caller: Caller<'_, EstadoHost>, _g: i32, _c: i32| -> i32 {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_balancear() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                    ADDR_EMPTY_STR
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_balancear: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_sni",
                |mut caller: Caller<'_, EstadoHost>| -> i32 {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_sni() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                    ADDR_EMPTY_STR
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_sni: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_sano",
                |mut caller: Caller<'_, EstadoHost>, _d: i32| -> i32 {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_sano() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                    0
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_sano: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "enrutador_detener",
                |mut caller: Caller<'_, EstadoHost>| {
                    lanzar_error_host(
                        &mut caller,
                        "enrutador_detener() solo puede usarse dentro de una función registrada con red_enrutar_con()",
                    );
                },
            )
            .map_err(|e| format!("Error enlazando enrutador_detener: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cache_activar",
                |caller: Caller<'_, EstadoHost>, srv_id: i64, max_entradas: i64, max_mb: i64| {
                    if let Ok(mut mapa) = caller.data().caches_http.lock() {
                        mapa.insert(
                            srv_id,
                            std::sync::Arc::new(std::sync::Mutex::new(
                                crate::cache::CacheHttp::nueva(max_entradas, max_mb),
                            )),
                        );
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_cache_activar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_responder_cache",
                |mut caller: Caller<'_, EstadoHost>,
                 srv_id: i64,
                 id_ptr: i32,
                 estado: i64,
                 cab_ptr: i32,
                 cuerpo_ptr: i32,
                 ttl_ms: i64| {
                    if matches!(caller.data().caja_negra, ModoCajaNegra::Reproducir(_)) {
                        return;
                    }
                    let id = leer_texto_wasm(&caller, id_ptr);
                    let cabeceras = leer_mapa_textos_wasm(&caller, cab_ptr);
                    let cuerpo = leer_texto_wasm(&caller, cuerpo_ptr);
                    let clave_opt = caller.data_mut().red.tomar_clave_cache_http(&id);

                    let mut cab_miss: Vec<(String, String)> = cabeceras
                        .iter()
                        .filter(|(k, _)| !k.eq_ignore_ascii_case("x-lux-cache"))
                        .cloned()
                        .collect();
                    cab_miss.push(("X-Lux-Cache".to_string(), "MISS".to_string()));

                    if let Err(e) = caller
                        .data_mut()
                        .red
                        .http_responder(&id, estado, &cab_miss, &cuerpo)
                    {
                        lanzar_error_host(&mut caller, &e);
                        return;
                    }

                    if ttl_ms > 0 {
                        if let Some(clave) = clave_opt {
                            let cache_opt = caller
                                .data()
                                .caches_http
                                .lock()
                                .ok()
                                .and_then(|m| m.get(&srv_id).cloned());
                            if let Some(cache_arc) = cache_opt {
                                let es_head = clave.starts_with("HEAD ");
                                let bytes_hit = crate::cache::serializar_respuesta_http_cache(
                                    estado, &cabeceras, &cuerpo, es_head,
                                );
                                if let Ok(mut cache) = cache_arc.lock() {
                                    cache.guardar(clave, bytes_hit, ttl_ms);
                                }
                            }
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando http_responder_cache: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cache_invalidar",
                |caller: Caller<'_, EstadoHost>, srv_id: i64, ruta_ptr: i32| -> i64 {
                    let ruta = leer_texto_wasm(&caller, ruta_ptr);
                    let cache_opt = caller
                        .data()
                        .caches_http
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned());
                    if let Some(cache_arc) = cache_opt {
                        if let Ok(mut cache) = cache_arc.lock() {
                            return cache.invalidar_exacta(&ruta);
                        }
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando cache_invalidar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "cache_invalidar_prefijo",
                |caller: Caller<'_, EstadoHost>, srv_id: i64, pref_ptr: i32| -> i64 {
                    let prefijo = leer_texto_wasm(&caller, pref_ptr);
                    let cache_opt = caller
                        .data()
                        .caches_http
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned());
                    if let Some(cache_arc) = cache_opt {
                        if let Ok(mut cache) = cache_arc.lock() {
                            return cache.invalidar_prefijo(&prefijo);
                        }
                    }
                    0
                },
            )
            .map_err(|e| format!("Error enlazando cache_invalidar_prefijo: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "http_cache_estadisticas",
                |mut caller: Caller<'_, EstadoHost>, srv_id: i64| -> i32 {
                    let pares = caller
                        .data()
                        .caches_http
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&srv_id).cloned())
                        .and_then(|c| c.lock().ok().map(|guard| guard.estadisticas()))
                        .unwrap_or_else(|| {
                            vec![
                                ("activo".to_string(), "falso".to_string()),
                                ("entradas".to_string(), "0".to_string()),
                                ("bytes_usados".to_string(), "0".to_string()),
                                ("hits".to_string(), "0".to_string()),
                                ("misses".to_string(), "0".to_string()),
                                ("evicciones".to_string(), "0".to_string()),
                                ("invalidaciones".to_string(), "0".to_string()),
                            ]
                        });
                    let refs: Vec<(&str, &str)> = pares
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    escribir_mapa_textos_wasm(&mut caller, &refs)
                },
            )
            .map_err(|e| format!("Error enlazando http_cache_estadisticas: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "traza_otlp_enviar",
                |mut caller: Caller<'_, EstadoHost>,
                 url_ptr: i32,
                 srv_ptr: i32,
                 op_ptr: i32,
                 dur_ms: i64,
                 attrs_ptr: i32|
                 -> i32 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let servicio = leer_texto_wasm(&caller, srv_ptr);
                    let operacion = leer_texto_wasm(&caller, op_ptr);
                    let attrs = leer_mapa_textos_wasm(&caller, attrs_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    let payload = crate::observabilidad::construir_payload_otlp_json(
                        &servicio, &operacion, dur_ms, &attrs,
                    );
                    let cabeceras =
                        vec![("Content-Type".to_string(), "application/json".to_string())];
                    let ok = caller
                        .data_mut()
                        .red
                        .http_enviar("POST", &url, &cabeceras, &payload, &permitidos)
                        .is_ok();
                    if ok {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando traza_otlp_enviar: {}", e))?;

        if caps.archivos {
            linker
                .func_wrap(
                    "lux",
                    "https_escuchar",
                    |mut caller: Caller<'_, EstadoHost>,
                     dir_ptr: i32,
                     cert_ptr: i32,
                     clave_ptr: i32|
                     -> i64 {
                        let dir = leer_texto_wasm(&caller, dir_ptr);
                        let cert = leer_texto_wasm(&caller, cert_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        let permitidos = match exigir_permiso_red(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let rutas = match exigir_permiso_archivos(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        let cert_path = match validar_ruta_archivo(&cert, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let clave_path = match validar_ruta_archivo(&clave, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        match caller.data_mut().red.https_escuchar(
                            &dir,
                            &cert_path,
                            &clave_path,
                            &permitidos,
                        ) {
                            Ok(id) => id,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                -1
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando https_escuchar: {}", e))?;
            linker
                .func_wrap(
                    "lux",
                    "tls_escuchar",
                    |mut caller: Caller<'_, EstadoHost>,
                     dir_ptr: i32,
                     cert_ptr: i32,
                     clave_ptr: i32|
                     -> i64 {
                        let dir = leer_texto_wasm(&caller, dir_ptr);
                        let cert = leer_texto_wasm(&caller, cert_ptr);
                        let clave = leer_texto_wasm(&caller, clave_ptr);
                        let permitidos = match exigir_permiso_red(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let rutas = match exigir_permiso_archivos(&caller) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        let cert_path = match validar_ruta_archivo(&cert, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };
                        let clave_path = match validar_ruta_archivo(&clave, &rutas) {
                            Ok(p) => p,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                return -1;
                            }
                        };

                        match caller.data_mut().red.tls_escuchar(
                            &dir,
                            &cert_path,
                            &clave_path,
                            &permitidos,
                        ) {
                            Ok(id) => id,
                            Err(e) => {
                                lanzar_error_host(&mut caller, &e);
                                -1
                            }
                        }
                    },
                )
                .map_err(|e| format!("Error enlazando tls_escuchar: {}", e))?;
        }

        linker
            .func_wrap(
                "lux",
                "mqtt_conectar",
                |mut caller: Caller<'_, EstadoHost>,
                 url_ptr: i32,
                 cid_ptr: i32,
                 user_ptr: i32,
                 pass_ptr: i32|
                 -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cid = leer_texto_wasm(&caller, cid_ptr);
                    let user = leer_texto_wasm(&caller, user_ptr);
                    let pass = leer_texto_wasm(&caller, pass_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller
                        .data_mut()
                        .mqtt
                        .conectar(&url, &cid, &user, &pass, &permitidos)
                    {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_conectar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_publicar",
                |mut caller: Caller<'_, EstadoHost>, id: i64, tema_ptr: i32, msg_ptr: i32| -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    match caller.data_mut().mqtt.publicar(id, &tema, &msg) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_publicar: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_publicar_opciones",
                |mut caller: Caller<'_, EstadoHost>,
                 id: i64,
                 tema_ptr: i32,
                 msg_ptr: i32,
                 qos: i64,
                 retenido: i32|
                 -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    let msg = leer_texto_wasm(&caller, msg_ptr);
                    match caller.data_mut().mqtt.publicar_opciones(
                        id,
                        &tema,
                        &msg,
                        qos,
                        retenido != 0,
                    ) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_publicar_opciones: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_suscribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, tema_ptr: i32, qos: i64| -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    match caller.data_mut().mqtt.suscribir(id, &tema, qos) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_suscribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_desuscribir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, tema_ptr: i32| -> i32 {
                    let tema = leer_texto_wasm(&caller, tema_ptr);
                    match caller.data_mut().mqtt.desuscribir(id, &tema) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_desuscribir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_recibir",
                |mut caller: Caller<'_, EstadoHost>, id: i64, timeout_ms: i64| -> i32 {
                    match caller.data_mut().mqtt.recibir(id, timeout_ms) {
                        Ok(Some(json)) => {
                            let ptr = escribir_texto_wasm(&mut caller, &json);
                            recargar_combustible_espera(&mut caller);
                            ptr
                        }
                        Ok(None) => {
                            recargar_combustible_espera(&mut caller);
                            ADDR_EMPTY_STR
                        }
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            ADDR_EMPTY_STR
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_recibir: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_ping",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    match caller.data_mut().mqtt.ping(id) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_ping: {}", e))?;

        linker
            .func_wrap(
                "lux",
                "mqtt_cerrar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    if caller.data_mut().mqtt.cerrar(id) {
                        1
                    } else {
                        0
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_cerrar: {}", e))?;
        linker
            .func_wrap(
                "lux",
                "mqtt_conectar_opciones",
                |mut caller: Caller<'_, EstadoHost>,
                 url_ptr: i32,
                 cid_ptr: i32,
                 user_ptr: i32,
                 pass_ptr: i32,
                 opts_ptr: i32|
                 -> i64 {
                    let url = leer_texto_wasm(&caller, url_ptr);
                    let cid = leer_texto_wasm(&caller, cid_ptr);
                    let user = leer_texto_wasm(&caller, user_ptr);
                    let pass = leer_texto_wasm(&caller, pass_ptr);
                    let opts = leer_texto_wasm(&caller, opts_ptr);
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return -1;
                        }
                    };
                    match caller.data_mut().mqtt.conectar_opciones(
                        &url,
                        &cid,
                        &user,
                        &pass,
                        &opts,
                        &permitidos,
                    ) {
                        Ok(id) => id,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            -1
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_conectar_opciones: {}", e))?;
        linker
            .func_wrap(
                "lux",
                "mqtt_reconectar",
                |mut caller: Caller<'_, EstadoHost>, id: i64| -> i32 {
                    let permitidos = match exigir_permiso_red(&caller) {
                        Ok(p) => p,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            return 0;
                        }
                    };
                    match caller.data_mut().mqtt.reconectar(id, &permitidos) {
                        Ok(true) => 1,
                        Ok(false) => 0,
                        Err(e) => {
                            lanzar_error_host(&mut caller, &e);
                            0
                        }
                    }
                },
            )
            .map_err(|e| format!("Error enlazando mqtt_reconectar: {}", e))?;
    }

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
