use crate::ast::{
    Acceso, Capacidades, Expr, OpBinario, OpUnario, Programa, SegmentoTexto, Sentencia, Tipo,
};
use crate::diagnostico;
use std::collections::{HashMap, HashSet};

const CAPACIDADES_DISPONIBLES: &[&str] = &[
    "consola",
    "teclado",
    "estado",
    "kernel",
    "luxnet",
    "puente",
    "docker",
    "base_datos",
    "archivos",
    "sistema",
    "entorno",
    "cripto",
    "tiempo",
    "cronos",
    "red",
];

const FUNCIONES_ESPECIALES: &[&str] = &[
    "longitud",
    "agregar",
    "sacar",
    "leer",
    "leer_entero",
    "leer_decimal",
    "a_entero",
    "a_decimal",
    "a_texto",
    "contiene",
    "eliminar",
    "claves",
    "a_bytes",
    "afirmar",
    "afirmar_igual",
    "red_filtrar_con",
    "http_servir_con",
    "red_enrutar_con",
    "cola_consumir_con",
    "tarea_cada",
];

const TIPOS_PRIMITIVOS: &[&str] = &["entero", "decimal", "booleano", "texto", "bytes", "vacio"];

#[derive(Clone)]
struct FirmaFuncion {
    parametros: Vec<Tipo>,
    retorno: Tipo,
}

pub fn verificar(programa: &Programa) -> Result<Capacidades, String> {
    verificar_interno(programa).map(|v| v.capacidades)
}

/// Infiere el tipo estático real de una expresión en el contexto de un programa ya verificado.
pub fn inferir_tipo_expresion(programa: &Programa, expr: &Expr) -> Result<Tipo, String> {
    let v = verificar_interno(programa)?;
    v.verificar_expr(expr)
}

fn verificar_interno(programa: &Programa) -> Result<Verificador, String> {
    let mut v = Verificador {
        capacidades: Capacidades::default(),
        funciones: HashMap::new(),
        estructuras: HashMap::new(),
        metodos_estructura: HashMap::new(),
        ambitos: vec![HashMap::new()],
        inmutables: vec![std::collections::HashSet::new()],
        retorno_actual: None,
        profundidad_bucle: 0,
    };

    // Funciones nativas por capacidad
    let nativas: Vec<(&str, Vec<Tipo>, Tipo)> = vec![
        ("leer_todo", vec![], Tipo::Texto),
        // archivos
        ("leer_archivo", vec![Tipo::Texto], Tipo::Texto),
        (
            "escribir_archivo",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "agregar_archivo",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        ("existe_archivo", vec![Tipo::Texto], Tipo::Booleano),
        ("borrar_archivo", vec![Tipo::Texto], Tipo::Booleano),
        ("crear_carpeta", vec![Tipo::Texto], Tipo::Booleano),
        (
            "listar_carpeta",
            vec![Tipo::Texto],
            Tipo::Lista(Box::new(Tipo::Texto)),
        ),
        ("leer_bytes", vec![Tipo::Texto], Tipo::Bytes),
        (
            "escribir_bytes",
            vec![Tipo::Texto, Tipo::Bytes],
            Tipo::Booleano,
        ),
        ("crear_bytes", vec![Tipo::Entero], Tipo::Bytes),
        (
            "info_archivo",
            vec![Tipo::Texto],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        // texto (WASM puro, sin permisos)
        (
            "contiene_texto",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "empieza_con",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "termina_con",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        ("recortar", vec![Tipo::Texto], Tipo::Texto),
        ("a_mayusculas", vec![Tipo::Texto], Tipo::Texto),
        ("a_minusculas", vec![Tipo::Texto], Tipo::Texto),
        (
            "subcadena",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Entero],
            Tipo::Texto,
        ),
        (
            "reemplazar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto],
            Tipo::Texto,
        ),
        (
            "dividir",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Lista(Box::new(Tipo::Texto)),
        ),
        (
            "unir",
            vec![Tipo::Lista(Box::new(Tipo::Texto)), Tipo::Texto],
            Tipo::Texto,
        ),
        // JSON (WASM puro, sin permisos)
        (
            "json_a_mapa",
            vec![Tipo::Texto],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "json_a_lista",
            vec![Tipo::Texto],
            Tipo::Lista(Box::new(Tipo::Texto)),
        ),
        ("json_ruta", vec![Tipo::Texto, Tipo::Texto], Tipo::Texto),
        (
            "mapa_a_json",
            vec![Tipo::Mapa(Box::new(Tipo::Texto))],
            Tipo::Texto,
        ),
        (
            "lista_a_json",
            vec![Tipo::Lista(Box::new(Tipo::Texto))],
            Tipo::Texto,
        ),
        // memoria determinística (WASM puro, sin permisos)
        ("memoria_marca", vec![], Tipo::Entero),
        ("memoria_usada", vec![], Tipo::Entero),
        ("memoria_restaurar", vec![Tipo::Entero], Tipo::Vacio),
        // red / WebSockets
        ("ws_conectar", vec![Tipo::Texto], Tipo::Entero),
        ("ws_escuchar", vec![Tipo::Texto], Tipo::Entero),
        ("ws_puerto", vec![Tipo::Entero], Tipo::Entero),
        ("ws_aceptar", vec![Tipo::Entero], Tipo::Entero),
        ("ws_enviar", vec![Tipo::Entero, Tipo::Texto], Tipo::Vacio),
        ("ws_recibir", vec![Tipo::Entero], Tipo::Texto),
        (
            "ws_enviar_bytes",
            vec![Tipo::Entero, Tipo::Bytes],
            Tipo::Vacio,
        ),
        ("ws_recibir_bytes", vec![Tipo::Entero], Tipo::Bytes),
        ("ws_cerrar", vec![Tipo::Entero], Tipo::Vacio),
        ("tcp_escuchar", vec![Tipo::Texto], Tipo::Entero),
        ("tcp_puerto", vec![Tipo::Entero], Tipo::Entero),
        ("tcp_aceptar", vec![Tipo::Entero], Tipo::Entero),
        ("tcp_conectar", vec![Tipo::Texto], Tipo::Entero),
        ("tcp_leer", vec![Tipo::Entero, Tipo::Entero], Tipo::Bytes),
        (
            "tcp_escribir",
            vec![Tipo::Entero, Tipo::Bytes],
            Tipo::Entero,
        ),
        ("tcp_timeout", vec![Tipo::Entero, Tipo::Entero], Tipo::Vacio),
        ("tcp_cerrar", vec![Tipo::Entero], Tipo::Vacio),
        ("tcp_puente", vec![Tipo::Entero, Tipo::Entero], Tipo::Vacio),
        (
            "ws_puente_tcp",
            vec![Tipo::Entero, Tipo::Entero],
            Tipo::Vacio,
        ),
        ("tls_conectar", vec![Tipo::Texto], Tipo::Entero),
        (
            "tls_escuchar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto],
            Tipo::Entero,
        ),
        ("tls_aceptar", vec![Tipo::Entero], Tipo::Entero),
        (
            "http_obtener",
            vec![Tipo::Texto],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "mqtt_conectar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto, Tipo::Texto],
            Tipo::Entero,
        ),
        (
            "mqtt_conectar_opciones",
            vec![
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Texto,
            ],
            Tipo::Entero,
        ),
        (
            "mqtt_publicar",
            vec![Tipo::Entero, Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "mqtt_publicar_opciones",
            vec![
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Entero,
                Tipo::Booleano,
            ],
            Tipo::Booleano,
        ),
        (
            "mqtt_suscribir",
            vec![Tipo::Entero, Tipo::Texto, Tipo::Entero],
            Tipo::Booleano,
        ),
        (
            "mqtt_desuscribir",
            vec![Tipo::Entero, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "mqtt_recibir",
            vec![Tipo::Entero, Tipo::Entero],
            Tipo::Texto,
        ),
        ("mqtt_ping", vec![Tipo::Entero], Tipo::Booleano),
        ("mqtt_reconectar", vec![Tipo::Entero], Tipo::Booleano),
        ("mqtt_cerrar", vec![Tipo::Entero], Tipo::Booleano),
        ("db_abrir", vec![Tipo::Texto], Tipo::Entero),
        (
            "db_ejecutar",
            vec![
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Lista(Box::new(Tipo::Texto)),
            ],
            Tipo::Entero,
        ),
        (
            "db_consultar",
            vec![
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Lista(Box::new(Tipo::Texto)),
            ],
            Tipo::Texto,
        ),
        (
            "db_consultar_uno",
            vec![
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Lista(Box::new(Tipo::Texto)),
            ],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        ("db_ultimo_id", vec![Tipo::Entero], Tipo::Entero),
        ("db_iniciar", vec![Tipo::Entero], Tipo::Vacio),
        ("db_confirmar", vec![Tipo::Entero], Tipo::Vacio),
        ("db_revertir", vec![Tipo::Entero], Tipo::Vacio),
        ("db_cerrar", vec![Tipo::Entero], Tipo::Vacio),
        (
            "estado_guardar",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Vacio,
        ),
        ("estado_leer", vec![Tipo::Texto], Tipo::Texto),
        ("estado_existe", vec![Tipo::Texto], Tipo::Booleano),
        ("estado_borrar", vec![Tipo::Texto], Tipo::Booleano),
        (
            "kv_poner",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Entero],
            Tipo::Vacio,
        ),
        ("kv_obtener", vec![Tipo::Texto], Tipo::Texto),
        (
            "kv_incrementar",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Entero],
            Tipo::Entero,
        ),
        (
            "kv_cas",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto, Tipo::Entero],
            Tipo::Booleano,
        ),
        ("kv_borrar", vec![Tipo::Texto], Tipo::Booleano),
        ("kv_estadisticas", vec![], Tipo::Mapa(Box::new(Tipo::Texto))),
        (
            "cola_crear",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Entero],
            Tipo::Vacio,
        ),
        (
            "cola_enviar",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "cola_dlq_leer",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Texto,
        ),
        (
            "cola_estadisticas",
            vec![Tipo::Texto],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        ("tarea_detener", vec![Tipo::Entero], Tipo::Vacio),
        ("metricas_prometheus", vec![Tipo::Entero], Tipo::Texto),
        ("recarga_pendiente", vec![], Tipo::Booleano),
        (
            "enjambre_migrar",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Texto,
        ),
        ("kernel_mi_pid", vec![], Tipo::Entero),
        (
            "kernel_lanzar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Entero, Tipo::Texto],
            Tipo::Entero,
        ),
        ("kernel_detener", vec![Tipo::Texto], Tipo::Booleano),
        (
            "kernel_recargar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Entero],
            Tipo::Entero,
        ),
        ("kernel_montar", vec![Tipo::Texto, Tipo::Texto], Tipo::Vacio),
        ("kernel_desmontar", vec![Tipo::Texto], Tipo::Booleano),
        (
            "kernel_enviar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "kernel_recibir",
            vec![Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "kernel_llamar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto, Tipo::Entero],
            Tipo::Texto,
        ),
        (
            "kernel_responder",
            vec![Tipo::Entero, Tipo::Texto],
            Tipo::Booleano,
        ),
        ("kernel_abrir", vec![Tipo::Texto], Tipo::Entero),
        ("kernel_cerrar", vec![Tipo::Entero], Tipo::Booleano),
        (
            "kernel_enviar_id",
            vec![Tipo::Entero, Tipo::Entero, Tipo::Texto],
            Tipo::Booleano,
        ),
        (
            "kernel_llamar_id",
            vec![Tipo::Entero, Tipo::Entero, Tipo::Texto, Tipo::Entero],
            Tipo::Texto,
        ),
        (
            "kernel_mem_crear",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Vacio,
        ),
        (
            "kernel_mem_otorgar",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Booleano],
            Tipo::Vacio,
        ),
        (
            "kernel_mem_escribir",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Bytes],
            Tipo::Entero,
        ),
        (
            "kernel_mem_leer",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Entero],
            Tipo::Bytes,
        ),
        ("kernel_mem_liberar", vec![Tipo::Texto], Tipo::Booleano),
        (
            "kernel_mem_otorgar_modo",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Texto],
            Tipo::Vacio,
        ),
        ("kernel_mem_presentar", vec![Tipo::Texto], Tipo::Entero),
        (
            "kernel_mem_esperar",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Entero],
            Tipo::Entero,
        ),
        (
            "kernel_mem_delta",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Bytes,
        ),
        ("luxnet_mi_id", vec![], Tipo::Texto),
        ("luxnet_escuchar", vec![Tipo::Texto], Tipo::Entero),
        ("luxnet_puerto", vec![Tipo::Entero], Tipo::Entero),
        (
            "luxnet_aceptar",
            vec![Tipo::Entero, Tipo::Entero],
            Tipo::Entero,
        ),
        ("luxnet_conectar", vec![Tipo::Texto], Tipo::Entero),
        (
            "luxnet_enviar",
            vec![
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Bytes,
            ],
            Tipo::Booleano,
        ),
        (
            "luxnet_recibir",
            vec![Tipo::Entero, Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "luxnet_responder",
            vec![
                Tipo::Entero,
                Tipo::Entero,
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Bytes,
            ],
            Tipo::Booleano,
        ),
        (
            "luxnet_emitir",
            vec![Tipo::Entero, Tipo::Entero, Tipo::Texto, Tipo::Bytes],
            Tipo::Booleano,
        ),
        (
            "luxnet_recibir_respuesta",
            vec![Tipo::Entero, Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        ("luxnet_cuerpo_bytes", vec![Tipo::Entero], Tipo::Bytes),
        ("luxnet_cerrar", vec![Tipo::Entero], Tipo::Booleano),
        (
            "luxnet_sala_unir",
            vec![Tipo::Texto, Tipo::Entero, Tipo::Entero],
            Tipo::Booleano,
        ),
        (
            "luxnet_sala_salir",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Booleano,
        ),
        (
            "luxnet_sala_difundir",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Bytes],
            Tipo::Entero,
        ),
        (
            "luxnet_sala_recibir",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        ("luxnet_sala_contar", vec![Tipo::Texto], Tipo::Entero),
        ("puente_disponible", vec![Tipo::Texto], Tipo::Booleano),
        (
            "puente_ejecutar",
            vec![
                Tipo::Texto,
                Tipo::Lista(Box::new(Tipo::Texto)),
                Tipo::Texto,
                Tipo::Entero,
            ],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "puente_lanzar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Lista(Box::new(Tipo::Texto))],
            Tipo::Entero,
        ),
        (
            "puente_llamar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto, Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        ("puente_detener", vec![Tipo::Texto], Tipo::Booleano),
        (
            "puente_estado",
            vec![Tipo::Texto],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        ("docker_ping", vec![Tipo::Texto], Tipo::Booleano),
        (
            "docker_listar",
            vec![Tipo::Texto, Tipo::Booleano],
            Tipo::Texto,
        ),
        (
            "docker_ejecutar",
            vec![
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Lista(Box::new(Tipo::Texto)),
                Tipo::Lista(Box::new(Tipo::Texto)),
                Tipo::Entero,
            ],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "docker_logs",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Entero],
            Tipo::Texto,
        ),
        (
            "docker_detener",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
        ("kernel_inspeccionar", vec![Tipo::Texto], Tipo::Texto),
        ("http_escuchar", vec![Tipo::Texto], Tipo::Entero),
        (
            "https_escuchar",
            vec![Tipo::Texto, Tipo::Texto, Tipo::Texto],
            Tipo::Entero,
        ),
        ("http_puerto", vec![Tipo::Entero], Tipo::Entero),
        (
            "http_aceptar",
            vec![Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "http_responder",
            vec![
                Tipo::Texto,
                Tipo::Entero,
                Tipo::Mapa(Box::new(Tipo::Texto)),
                Tipo::Texto,
            ],
            Tipo::Vacio,
        ),
        ("http_cerrar", vec![Tipo::Entero], Tipo::Vacio),
        (
            "red_filtro_estadisticas",
            vec![Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "firewall_contar",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Entero,
        ),
        (
            "firewall_banear",
            vec![Tipo::Texto, Tipo::Entero],
            Tipo::Vacio,
        ),
        ("http_servir_detener", vec![Tipo::Entero], Tipo::Vacio),
        (
            "http_workers_estadisticas",
            vec![Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "enrutador_balancear",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Texto,
        ),
        ("enrutador_sni", vec![], Tipo::Texto),
        ("enrutador_sano", vec![Tipo::Texto], Tipo::Booleano),
        ("enrutador_detener", vec![], Tipo::Vacio),
        (
            "red_enrutador_estadisticas",
            vec![Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "http_cache_activar",
            vec![Tipo::Entero, Tipo::Entero, Tipo::Entero],
            Tipo::Vacio,
        ),
        (
            "http_responder_cache",
            vec![
                Tipo::Entero,
                Tipo::Texto,
                Tipo::Entero,
                Tipo::Mapa(Box::new(Tipo::Texto)),
                Tipo::Texto,
                Tipo::Entero,
            ],
            Tipo::Vacio,
        ),
        (
            "cache_invalidar",
            vec![Tipo::Entero, Tipo::Texto],
            Tipo::Entero,
        ),
        (
            "cache_invalidar_prefijo",
            vec![Tipo::Entero, Tipo::Texto],
            Tipo::Entero,
        ),
        (
            "http_cache_estadisticas",
            vec![Tipo::Entero],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "traza_otlp_enviar",
            vec![
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Entero,
                Tipo::Mapa(Box::new(Tipo::Texto)),
            ],
            Tipo::Booleano,
        ),
        (
            "http_enviar",
            vec![
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Mapa(Box::new(Tipo::Texto)),
                Tipo::Texto,
            ],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "http_peticion",
            vec![
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Mapa(Box::new(Tipo::Texto)),
                Tipo::Texto,
            ],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        (
            "http_peticion_bytes",
            vec![
                Tipo::Texto,
                Tipo::Texto,
                Tipo::Mapa(Box::new(Tipo::Texto)),
                Tipo::Bytes,
            ],
            Tipo::Mapa(Box::new(Tipo::Texto)),
        ),
        // sistema
        (
            "ejecutar_comando",
            vec![Tipo::Texto, Tipo::Lista(Box::new(Tipo::Texto))],
            Tipo::Texto,
        ),
        ("ejecutar_shell", vec![Tipo::Texto], Tipo::Texto),
        ("var_entorno", vec![Tipo::Texto], Tipo::Texto),
        ("argumentos", vec![], Tipo::Lista(Box::new(Tipo::Texto))),
        // tiempo
        ("ahora_ms", vec![], Tipo::Entero),
        ("dormir", vec![Tipo::Entero], Tipo::Vacio),
        // cronos (multiversos / backtracking determinista)
        (
            "cronos_elegir",
            vec![Tipo::Entero, Tipo::Entero],
            Tipo::Entero,
        ),
        ("cronos_exigir", vec![Tipo::Booleano], Tipo::Vacio),
        ("cronos_puntuar", vec![Tipo::Entero], Tipo::Vacio),
        ("cronos_universo", vec![], Tipo::Entero),
        // cripto (ring)
        ("sha256", vec![Tipo::Texto], Tipo::Texto),
        ("sha256_bytes", vec![Tipo::Bytes], Tipo::Texto),
        ("hmac_sha256", vec![Tipo::Texto, Tipo::Texto], Tipo::Texto),
        (
            "hmac_sha256_bytes",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Bytes,
        ),
        ("hex_codificar", vec![Tipo::Bytes], Tipo::Texto),
        ("hex_decodificar", vec![Tipo::Texto], Tipo::Bytes),
        ("base64_codificar", vec![Tipo::Bytes], Tipo::Texto),
        ("base64_decodificar", vec![Tipo::Texto], Tipo::Bytes),
        ("base64url_codificar", vec![Tipo::Bytes], Tipo::Texto),
        ("base64url_decodificar", vec![Tipo::Texto], Tipo::Bytes),
        ("aleatorio_bytes", vec![Tipo::Entero], Tipo::Bytes),
        ("uuid_v4", vec![], Tipo::Texto),
        (
            "comparar_constante",
            vec![Tipo::Texto, Tipo::Texto],
            Tipo::Booleano,
        ),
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
                capacidad,
                recurso,
                linea,
            } => match capacidad.as_str() {
                "consola" => {
                    if recurso.is_some() {
                        return Err(format!(
                            "Línea {}: 'pide consola' no acepta un recurso específico",
                            linea
                        ));
                    }
                    v.capacidades.consola = true;
                }
                "teclado" => {
                    if recurso.is_some() {
                        return Err(format!(
                            "Línea {}: 'pide teclado' no acepta un recurso específico",
                            linea
                        ));
                    }
                    v.capacidades.teclado = true;
                }
                "estado" => {
                    if recurso.is_some() {
                        return Err(format!(
                            "Línea {}: 'pide estado' no acepta argumentos adicionales",
                            linea
                        ));
                    }
                    v.capacidades.estado = true;
                }
                "kernel" => {
                    if let Some(r) = recurso {
                        let rt = r.trim();
                        if rt.is_empty()
                            || rt.contains(',')
                            || rt.contains(')')
                            || rt.contains(char::is_whitespace)
                            || !(rt == "*" || rt.starts_with("lux://") || rt.starts_with('@'))
                        {
                            return Err(format!(
                                "Línea {}: dirección inválida en 'pide kernel \"{}\"' (usa 'lux://...', '@pid' o '*')",
                                linea, r
                            ));
                        }
                        v.capacidades.agregar_kernel(Some(rt));
                    } else {
                        v.capacidades.agregar_kernel(None);
                    }
                }
                "luxnet" => {
                    if let Some(r) = recurso {
                        let rt = r.trim();
                        if rt.is_empty()
                            || rt.contains(',')
                            || rt.contains(')')
                            || rt.contains(char::is_whitespace)
                        {
                            return Err(format!(
                                "Línea {}: destino inválido en 'pide luxnet \"{}\"'",
                                linea, r
                            ));
                        }
                        v.capacidades.agregar_luxnet(Some(rt));
                    } else {
                        v.capacidades.agregar_luxnet(None);
                    }
                }
                "puente" => {
                    if let Some(r) = recurso {
                        let rt = r.trim();
                        if rt.is_empty()
                            || rt.contains(',')
                            || rt.contains(')')
                            || rt.contains('/')
                            || rt.contains('\\')
                            || rt.contains("..")
                            || rt.contains(char::is_whitespace)
                        {
                            return Err(format!(
                                "Línea {}: runtime inválido en 'pide puente \"{}\"' (usa solo el nombre del binario)",
                                linea, r
                            ));
                        }
                        v.capacidades.agregar_puente(Some(rt));
                    } else {
                        v.capacidades.agregar_puente(None);
                    }
                }
                "docker" => {
                    if let Some(r) = recurso {
                        let img = r.trim();
                        if img.is_empty()
                            || img.contains(',')
                            || img.contains(')')
                            || img.contains('\\')
                            || img.contains("..")
                            || img.contains(char::is_whitespace)
                        {
                            return Err(format!(
                                "Línea {}: imagen inválida en 'pide docker \"{}\"'",
                                linea, r
                            ));
                        }
                        v.capacidades.agregar_docker(Some(img));
                    } else {
                        v.capacidades.agregar_docker(None);
                    }
                }
                "base_datos" => {
                    if let Some(r) = recurso {
                        if r.trim().is_empty() || r.contains(',') || r.contains(')') {
                            return Err(format!(
                                "Línea {}: ruta inválida en 'pide base_datos \"{}\"'",
                                linea, r
                            ));
                        }
                        v.capacidades.agregar_base_datos(Some(r));
                    } else {
                        v.capacidades.agregar_base_datos(None);
                    }
                }
                "archivos" => {
                    if let Some(r) = recurso {
                        let (_, ruta_limpia) = crate::ast::analizar_regla_archivo(r);
                        if ruta_limpia.trim().is_empty() || r.contains(',') || r.contains(')') {
                            return Err(format!(
                                "Línea {}: ruta inválida en 'pide archivos \"{}\"'",
                                linea, r
                            ));
                        }
                        v.capacidades.agregar_archivos(Some(r));
                    } else {
                        v.capacidades.agregar_archivos(None);
                    }
                }
                "sistema" => {
                    if let Some(cmd) = recurso {
                        if cmd.trim().is_empty() || cmd.contains(',') || cmd.contains(')') {
                            return Err(format!(
                                "Línea {}: comando inválido en 'pide sistema \"{}\"'",
                                linea, cmd
                            ));
                        }
                        v.capacidades.agregar_sistema(Some(cmd));
                    } else {
                        v.capacidades.agregar_sistema(None);
                    }
                }
                "entorno" => {
                    if let Some(var) = recurso {
                        if var.trim().is_empty()
                            || var.contains(',')
                            || var.contains(')')
                            || var.contains('=')
                        {
                            return Err(format!(
                                "Línea {}: variable inválida en 'pide entorno \"{}\"'",
                                linea, var
                            ));
                        }
                        v.capacidades.agregar_entorno(Some(var));
                    } else {
                        v.capacidades.agregar_entorno(None);
                    }
                }
                "cripto" => {
                    if recurso.is_some() {
                        return Err(format!(
                            "Línea {}: 'pide cripto' no acepta un recurso específico",
                            linea
                        ));
                    }
                    v.capacidades.cripto = true;
                }
                "tiempo" => {
                    if recurso.is_some() {
                        return Err(format!(
                            "Línea {}: 'pide tiempo' no acepta un recurso específico",
                            linea
                        ));
                    }
                    v.capacidades.tiempo = true;
                }
                "cronos" => {
                    if recurso.is_some() {
                        return Err(format!(
                            "Línea {}: 'pide cronos' no acepta un recurso específico",
                            linea
                        ));
                    }
                    v.capacidades.cronos = true;
                }
                "red" => {
                    if let Some(dest) = recurso {
                        if dest.trim().is_empty() || dest.contains(',') || dest.contains(')') {
                            return Err(format!(
                                "Línea {}: destino inválido en 'pide red \"{}\"'",
                                linea, dest
                            ));
                        }
                        v.capacidades.agregar_red(Some(dest));
                    } else {
                        v.capacidades.agregar_red(None);
                    }
                }
                otra => {
                    let sug = sufijo_sugerencia(otra, CAPACIDADES_DISPONIBLES.iter().copied());
                    return Err(format!(
                        "Línea {}: capacidad '{}' desconocida (disponibles: consola, teclado, archivos, sistema, entorno, tiempo, cripto, red){}",
                        linea, otra, sug
                    ));
                }
            },
            Sentencia::Estructura {
                nombre,
                campos,
                metodos,
                linea,
            } => {
                if v.estructuras.contains_key(nombre) {
                    return Err(format!(
                        "Línea {}: la estructura '{}' ya está definida",
                        linea, nombre
                    ));
                }
                let mut vistos = HashSet::new();
                let mut lista = Vec::new();
                for c in campos {
                    if !vistos.insert(c.nombre.clone()) {
                        return Err(format!(
                            "Línea {}: el campo '{}' está repetido en la estructura '{}'",
                            linea, c.nombre, nombre
                        ));
                    }
                    lista.push((c.nombre.clone(), c.tipo.clone()));
                }
                v.estructuras.insert(nombre.clone(), lista);

                let mut metodos_vistos = HashSet::new();
                let mut lista_metodos = Vec::new();
                for m in metodos {
                    if vistos.contains(&m.nombre) {
                        return Err(format!(
                            "Línea {}: el método '{}' colisiona con un campo de la estructura '{}'",
                            m.linea, m.nombre, nombre
                        ));
                    }
                    if !metodos_vistos.insert(m.nombre.clone()) {
                        return Err(format!(
                            "Línea {}: el método '{}' está repetido en la estructura '{}'",
                            m.linea, m.nombre, nombre
                        ));
                    }
                    let tipo_yo = Tipo::Estructura(nombre.clone());
                    if m.parametros.first().map(|p| &p.tipo) != Some(&tipo_yo) {
                        return Err(format!(
                            "Línea {}: el primer parámetro 'yo' del método '{}.{}' debe ser de tipo '{}'",
                            m.linea, nombre, m.nombre, nombre
                        ));
                    }
                    let clave = crate::ast::nombre_interno_metodo(nombre, &m.nombre);
                    v.funciones.insert(
                        clave,
                        FirmaFuncion {
                            parametros: m.parametros.iter().map(|p| p.tipo.clone()).collect(),
                            retorno: m.tipo_retorno.clone().unwrap_or(Tipo::Vacio),
                        },
                    );
                    lista_metodos.push(m.nombre.clone());
                }
                v.metodos_estructura.insert(nombre.clone(), lista_metodos);
            }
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
                    "longitud"
                        | "agregar"
                        | "sacar"
                        | "leer"
                        | "leer_entero"
                        | "leer_decimal"
                        | "a_entero"
                        | "a_decimal"
                        | "a_texto"
                        | "contiene"
                        | "eliminar"
                        | "claves"
                        | "a_bytes"
                        | "afirmar"
                        | "afirmar_igual"
                        | "red_filtrar_con"
                        | "http_servir_con"
                        | "red_enrutar_con"
                        | "cola_consumir_con"
                        | "tarea_cada"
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

    // Validar que los tipos declarados en estructuras y funciones existan
    for s in &programa.sentencias {
        match s {
            Sentencia::Estructura {
                campos,
                metodos,
                linea,
                ..
            } => {
                for c in campos {
                    v.validar_tipo(&c.tipo, *linea)?;
                }
                for m in metodos {
                    for p in &m.parametros {
                        v.validar_tipo(&p.tipo, m.linea)?;
                    }
                    if let Some(tr) = &m.tipo_retorno {
                        v.validar_tipo(tr, m.linea)?;
                    }
                }
            }
            Sentencia::Funcion {
                parametros,
                tipo_retorno,
                linea,
                ..
            } => {
                for p in parametros {
                    v.validar_tipo(&p.tipo, *linea)?;
                }
                if let Some(rt) = tipo_retorno {
                    v.validar_tipo(rt, *linea)?;
                }
            }
            _ => {}
        }
    }

    // Pasada 2: verificar sentencias del nivel principal (puebla variables globales)
    for s in &programa.sentencias {
        if !matches!(
            s,
            Sentencia::Funcion { .. }
                | Sentencia::Pide { .. }
                | Sentencia::Estructura { .. }
                | Sentencia::Importar { .. }
        ) {
            v.verificar_sentencia(s)?;
        }
    }

    // Pasada 3: verificar el cuerpo de cada función y cada método de estructura
    for s in &programa.sentencias {
        match s {
            Sentencia::Funcion {
                parametros,
                tipo_retorno,
                cuerpo,
                ..
            } => {
                let mut ambito_fn = HashMap::new();
                for p in parametros {
                    ambito_fn.insert(p.nombre.clone(), p.tipo.clone());
                }
                v.ambitos.push(ambito_fn);
                v.inmutables.push(std::collections::HashSet::new());
                v.retorno_actual = Some(tipo_retorno.clone().unwrap_or(Tipo::Vacio));

                for instr in cuerpo {
                    v.verificar_sentencia(instr)?;
                }

                v.retorno_actual = None;
                v.ambitos.pop();
                v.inmutables.pop();
            }
            Sentencia::Estructura { metodos, .. } => {
                for m in metodos {
                    let mut ambito_fn = HashMap::new();
                    for p in &m.parametros {
                        ambito_fn.insert(p.nombre.clone(), p.tipo.clone());
                    }
                    v.ambitos.push(ambito_fn);
                    v.inmutables.push(std::collections::HashSet::new());
                    v.retorno_actual = Some(m.tipo_retorno.clone().unwrap_or(Tipo::Vacio));

                    for instr in &m.cuerpo {
                        v.verificar_sentencia(instr)?;
                    }

                    v.retorno_actual = None;
                    v.ambitos.pop();
                    v.inmutables.pop();
                }
            }
            _ => {}
        }
    }

    Ok(v)
}

struct Verificador {
    capacidades: Capacidades,
    funciones: HashMap<String, FirmaFuncion>,
    estructuras: HashMap<String, Vec<(String, Tipo)>>,
    metodos_estructura: HashMap<String, Vec<String>>,
    ambitos: Vec<HashMap<String, Tipo>>,
    inmutables: Vec<std::collections::HashSet<String>>,
    retorno_actual: Option<Tipo>,
    profundidad_bucle: usize,
}

fn sufijo_sugerencia<'a>(buscado: &str, candidatos: impl IntoIterator<Item = &'a str>) -> String {
    match diagnostico::sugerir_cercano(buscado, candidatos) {
        Some(c) => format!(" (¿quisiste decir '{}'?)", c),
        None => String::new(),
    }
}

impl Verificador {
    fn sugerir_funcion(&self, nombre: &str) -> String {
        let pista = match nombre {
            "leer_linea" | "leerlinea" | "leer_texto" | "input" | "readline" | "read_line"
            | "scanf" => Some("en Lux usa 'leer()' o 'leer(\"mensaje\")' con 'pide teclado'"),
            "leer_num" | "leer_numero" | "leer_int" => {
                Some("en Lux usa 'leer_entero()' o 'leer_entero(\"mensaje\")' con 'pide teclado'")
            }
            "leer_float" | "leer_real" => {
                Some("en Lux usa 'leer_decimal()' o 'leer_decimal(\"mensaje\")' con 'pide teclado'")
            }
            "imprimir" | "escribir" | "mostrar" | "print" | "println" | "printf"
            | "console_log" => Some("en Lux usa la sentencia 'muestra <valor>' con 'pide consola'"),
            "len" | "length" | "size" | "tamano" | "tamaño" | "largo" => {
                Some("¿quisiste decir 'longitud'?")
            }
            "str" | "string" | "to_string" | "cadena" | "a_cadena" => {
                Some("¿quisiste decir 'a_texto'?")
            }
            "int" | "parse_int" | "to_int" => Some("¿quisiste decir 'a_entero'?"),
            "float" | "parse_float" | "to_float" => Some("¿quisiste decir 'a_decimal'?"),
            "push" | "append" | "anadir" | "añadir" | "insertar" => {
                Some("¿quisiste decir 'agregar'?")
            }
            "pop" | "quitar" => Some("¿quisiste decir 'sacar'?"),
            "trim" | "strip" => Some("¿quisiste decir 'recortar'?"),
            "split" | "separar" => Some("¿quisiste decir 'dividir'?"),
            "join" | "juntar" => Some("¿quisiste decir 'unir'?"),
            "replace" => Some("¿quisiste decir 'reemplazar'?"),
            "upper" | "uppercase" | "mayusculas" => Some("¿quisiste decir 'a_mayusculas'?"),
            "lower" | "lowercase" | "minusculas" => Some("¿quisiste decir 'a_minusculas'?"),
            "substring" | "substr" | "slice" => Some("¿quisiste decir 'subcadena'?"),
            "sleep" | "esperar" => Some("¿quisiste decir 'dormir'?"),
            "assert" => Some("¿quisiste decir 'afirmar'?"),
            "assert_eq" => Some("¿quisiste decir 'afirmar_igual'?"),
            _ => None,
        };
        if let Some(msg) = pista {
            return format!(" ({})", msg);
        }
        let iter = self
            .funciones
            .keys()
            .map(|s| s.as_str())
            .chain(FUNCIONES_ESPECIALES.iter().copied());
        sufijo_sugerencia(nombre, iter)
    }

    fn sugerir_variable(&self, nombre: &str) -> String {
        let iter = self
            .ambitos
            .iter()
            .flat_map(|a| a.keys().map(|s| s.as_str()));
        sufijo_sugerencia(nombre, iter)
    }

    fn sugerir_estructura(&self, nombre: &str) -> String {
        sufijo_sugerencia(nombre, self.estructuras.keys().map(|s| s.as_str()))
    }

    fn sugerir_tipo(&self, nombre: &str) -> String {
        let iter = self
            .estructuras
            .keys()
            .map(|s| s.as_str())
            .chain(TIPOS_PRIMITIVOS.iter().copied());
        sufijo_sugerencia(nombre, iter)
    }

    fn validar_tipo(&self, tipo: &Tipo, linea: usize) -> Result<(), String> {
        match tipo {
            Tipo::Lista(t) | Tipo::Mapa(t) => self.validar_tipo(t, linea),
            Tipo::Estructura(nombre) => {
                if self.estructuras.contains_key(nombre) {
                    Ok(())
                } else {
                    Err(format!(
                        "Línea {}: el tipo o estructura '{}' no está definido{}",
                        linea,
                        nombre,
                        self.sugerir_tipo(nombre)
                    ))
                }
            }
            _ => Ok(()),
        }
    }

    fn buscar_campo(&self, estructura: &str, campo: &str, linea: usize) -> Result<Tipo, String> {
        let campos = self.estructuras.get(estructura).ok_or_else(|| {
            format!(
                "Línea {}: estructura '{}' no definida{}",
                linea,
                estructura,
                self.sugerir_estructura(estructura)
            )
        })?;
        campos
            .iter()
            .find(|(n, _)| n == campo)
            .map(|(_, t)| t.clone())
            .ok_or_else(|| {
                let sug = sufijo_sugerencia(campo, campos.iter().map(|(n, _)| n.as_str()));
                format!(
                    "Línea {}: la estructura '{}' no tiene el campo '{}'{}",
                    linea, estructura, campo, sug
                )
            })
    }

    fn es_inmutable(&self, nombre: &str) -> bool {
        for (ambito, inmuts) in self.ambitos.iter().zip(self.inmutables.iter()).rev() {
            if ambito.contains_key(nombre) {
                return inmuts.contains(nombre);
            }
        }
        false
    }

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
        self.inmutables.push(std::collections::HashSet::new());
        for s in bloque {
            self.verificar_sentencia(s)?;
        }
        self.ambitos.pop();
        self.inmutables.pop();
        Ok(())
    }

    fn verificar_sentencia(&mut self, s: &Sentencia) -> Result<(), String> {
        match s {
            Sentencia::Pide { linea, .. } => Err(format!(
                "Línea {}: 'pide' solo puede declararse en el nivel principal del programa",
                linea
            )),
            Sentencia::Importar { linea, .. } => Err(format!(
                "Línea {}: 'importar' solo puede declararse en el nivel principal del programa",
                linea
            )),
            Sentencia::Estructura { linea, .. } => Err(format!(
                "Línea {}: 'estructura' solo puede declararse en el nivel principal",
                linea
            )),
            Sentencia::Declaracion {
                nombre,
                tipo,
                valor,
                inmutable,
                linea,
            } => {
                if self
                    .inmutables
                    .last()
                    .is_some_and(|ambito| ambito.contains(nombre))
                {
                    return Err(format!(
                        "Línea {}: no se puede redeclarar '{}' porque ya fue declarada con 'fijo' en este ámbito",
                        linea, nombre
                    ));
                }
                if let Some(esperado) = tipo {
                    self.validar_tipo(esperado, *linea)?;
                }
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
                let ambito_actual = self.ambitos.last_mut().ok_or_else(|| {
                    format!(
                        "Línea {}: error interno del verificador (pila de ámbitos vacía)",
                        linea
                    )
                })?;
                ambito_actual.insert(nombre.clone(), tipo_val);
                let inm_actual = self.inmutables.last_mut().ok_or_else(|| {
                    format!(
                        "Línea {}: error interno del verificador (pila de inmutabilidad vacía)",
                        linea
                    )
                })?;
                if *inmutable {
                    inm_actual.insert(nombre.clone());
                } else {
                    inm_actual.remove(nombre);
                }
                Ok(())
            }
            Sentencia::Asignacion {
                nombre,
                valor,
                linea,
            } => {
                let esperado = self.buscar_var(nombre).ok_or_else(|| {
                    format!(
                        "Línea {}: la variable '{}' no existe (declárala primero con 'sea'){}",
                        linea,
                        nombre,
                        self.sugerir_variable(nombre)
                    )
                })?;
                if self.es_inmutable(nombre) {
                    return Err(format!(
                        "Línea {}: no se puede reasignar '{}' porque fue declarada con 'fijo'",
                        linea, nombre
                    ));
                }
                let tipo_val = self.verificar_expr_con_esperado(valor, Some(&esperado))?;
                if esperado != tipo_val {
                    return Err(format!(
                        "Línea {}: '{}' es de tipo '{}', no puedes asignarle '{}'",
                        linea, nombre, esperado, tipo_val
                    ));
                }
                Ok(())
            }
            Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor,
                linea,
            } => {
                let mut tipo_actual = self.buscar_var(nombre).ok_or_else(|| {
                    format!(
                        "Línea {}: la variable '{}' no existe{}",
                        linea,
                        nombre,
                        self.sugerir_variable(nombre)
                    )
                })?;
                if self.es_inmutable(nombre) {
                    return Err(format!(
                        "Línea {}: no se puede modificar '{}' porque fue declarada con 'fijo'",
                        linea, nombre
                    ));
                }
                for acc in accesos {
                    match acc {
                        Acceso::Indice(idx, l) => {
                            let ti = self.verificar_expr(idx)?;
                            match tipo_actual {
                                Tipo::Lista(interno) => {
                                    if ti != Tipo::Entero {
                                        return Err(format!(
                                            "Línea {}: el índice de lista debe ser 'entero', no '{}'",
                                            idx.linea(),
                                            ti
                                        ));
                                    }
                                    tipo_actual = *interno;
                                }
                                Tipo::Mapa(interno) => {
                                    if ti != Tipo::Texto {
                                        return Err(format!(
                                            "Línea {}: la clave de mapa debe ser 'texto', no '{}'",
                                            idx.linea(),
                                            ti
                                        ));
                                    }
                                    tipo_actual = *interno;
                                }
                                Tipo::Bytes => {
                                    if ti != Tipo::Entero {
                                        return Err(format!(
                                            "Línea {}: el índice de bytes debe ser 'entero', no '{}'",
                                            idx.linea(),
                                            ti
                                        ));
                                    }
                                    tipo_actual = Tipo::Entero;
                                }
                                otro => {
                                    return Err(format!(
                                        "Línea {}: no se puede indexar un valor de tipo '{}'",
                                        l, otro
                                    ));
                                }
                            }
                        }
                        Acceso::Campo(campo, l) => match tipo_actual {
                            Tipo::Estructura(ref nom) => {
                                tipo_actual = self.buscar_campo(nom, campo, *l)?;
                            }
                            otro => {
                                return Err(format!(
                                    "Línea {}: '{}' no es una estructura, no tiene campo '{}'",
                                    l, otro, campo
                                ));
                            }
                        },
                    }
                }
                let tipo_val = self.verificar_expr_con_esperado(valor, Some(&tipo_actual))?;
                if tipo_actual != tipo_val {
                    return Err(format!(
                        "Línea {}: el destino espera '{}' pero recibió '{}'",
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
                if matches!(
                    t,
                    Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) | Tipo::Bytes
                ) {
                    return Err(format!(
                        "Línea {}: no se puede imprimir '{}' directamente (accede a sus campos o recórrelo con 'para')",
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
            Sentencia::Coincidir {
                valor,
                ramas,
                defecto,
                linea,
            } => {
                let tv = self.verificar_expr(valor)?;
                if !matches!(
                    tv,
                    Tipo::Entero | Tipo::Decimal | Tipo::Booleano | Tipo::Texto | Tipo::Bytes
                ) {
                    return Err(format!(
                        "Línea {}: 'coincidir' no soporta valores de tipo '{}' (usa entero, decimal, booleano, texto o bytes)",
                        linea, tv
                    ));
                }
                for (patrones, cuerpo) in ramas {
                    for pat in patrones {
                        let tp = self.verificar_expr(pat)?;
                        let compatible = tp == tv
                            || (matches!(tv, Tipo::Entero | Tipo::Decimal)
                                && matches!(tp, Tipo::Entero | Tipo::Decimal));
                        if !compatible {
                            return Err(format!(
                                "Línea {}: patrón de tipo '{}' incompatible con 'coincidir' sobre '{}'",
                                pat.linea(),
                                tp,
                                tv
                            ));
                        }
                    }
                    self.verificar_bloque(cuerpo)?;
                }
                if let Some(def) = defecto {
                    self.verificar_bloque(def)?;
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
                inclusivo: _,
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
                self.inmutables.push(std::collections::HashSet::new());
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
                self.inmutables.pop();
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
                    Tipo::Mapa(_) => Tipo::Texto,
                    Tipo::Bytes => Tipo::Entero,
                    otro => {
                        return Err(format!(
                            "Línea {}: 'para ... en' espera una lista, mapa o rango, recibió '{}'",
                            linea, otro
                        ));
                    }
                };
                let mut ambito = HashMap::new();
                ambito.insert(variable.clone(), tipo_elem);
                self.ambitos.push(ambito);
                self.inmutables.push(std::collections::HashSet::new());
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
                self.inmutables.pop();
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
            Sentencia::Intentar {
                cuerpo,
                variable_error,
                capturar,
                ..
            } => {
                self.verificar_bloque(cuerpo)?;
                let mut ambito_err = HashMap::new();
                ambito_err.insert(variable_error.clone(), Tipo::Texto);
                self.ambitos.push(ambito_err);
                self.inmutables.push(std::collections::HashSet::new());
                let mut res = Ok(());
                for instr in capturar {
                    if let Err(e) = self.verificar_sentencia(instr) {
                        res = Err(e);
                        break;
                    }
                }
                self.ambitos.pop();
                self.inmutables.pop();
                res
            }
            Sentencia::Lanzar { mensaje, linea } => {
                let tm = self.verificar_expr(mensaje)?;
                if tm != Tipo::Texto {
                    return Err(format!(
                        "Línea {}: 'lanzar' requiere un mensaje de tipo 'texto', recibió '{}'",
                        linea, tm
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
        match expr {
            Expr::Lista(elems, linea) if elems.is_empty() => {
                if let Some(Tipo::Lista(interno)) = esperado {
                    return Ok(Tipo::Lista(interno.clone()));
                }
                Err(format!(
                    "Línea {}: una lista vacía '[]' necesita tipo explícito (ej. sea datos: lista<entero> = [])",
                    linea
                ))
            }
            Expr::Mapa(pares, linea) if pares.is_empty() => {
                if let Some(Tipo::Mapa(interno)) = esperado {
                    return Ok(Tipo::Mapa(interno.clone()));
                }
                Err(format!(
                    "Línea {}: un mapa vacío '{{}}' necesita tipo explícito (ej. sea m: mapa<entero> = {{}})",
                    linea
                ))
            }
            _ => self.verificar_expr(expr),
        }
    }

    fn verificar_expr(&self, expr: &Expr) -> Result<Tipo, String> {
        match expr {
            Expr::Entero(_, _) => Ok(Tipo::Entero),
            Expr::Decimal(_, _) => Ok(Tipo::Decimal),
            Expr::Booleano(_, _) => Ok(Tipo::Booleano),
            Expr::Texto(_, _) => Ok(Tipo::Texto),
            Expr::TextoInterpolado(segmentos, _) => {
                for seg in segmentos {
                    if let SegmentoTexto::Expresion(sub) = seg {
                        let t = self.verificar_expr(sub)?;
                        match t {
                            Tipo::Texto | Tipo::Entero | Tipo::Decimal | Tipo::Booleano => {}
                            Tipo::Vacio => {
                                return Err(format!(
                                    "Línea {}: no se puede interpolar una expresión de tipo 'vacio' dentro de '${{...}}' (se esperaba texto, entero, decimal o booleano)",
                                    sub.linea()
                                ));
                            }
                            Tipo::Bytes => {
                                return Err(format!(
                                    "Línea {}: no se puede interpolar un valor de tipo 'bytes' dentro de '${{...}}' (usa a_texto(...) para convertirlo explícitamente)",
                                    sub.linea()
                                ));
                            }
                            Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {
                                return Err(format!(
                                    "Línea {}: no se puede interpolar un valor de tipo '{}' dentro de '${{...}}' (convierte o extrae un valor de tipo texto, entero, decimal o booleano)",
                                    sub.linea(),
                                    t
                                ));
                            }
                        }
                    }
                }
                Ok(Tipo::Texto)
            }
            Expr::Variable(nombre, linea) => self.buscar_var(nombre).ok_or_else(|| {
                format!(
                    "Línea {}: variable '{}' no declarada{}",
                    linea,
                    nombre,
                    self.sugerir_variable(nombre)
                )
            }),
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
            Expr::Mapa(pares, linea) => {
                if pares.is_empty() {
                    return Err(format!(
                        "Línea {}: un mapa vacío '{{}}' necesita tipo explícito",
                        linea
                    ));
                }
                let tk0 = self.verificar_expr(&pares[0].0)?;
                if tk0 != Tipo::Texto {
                    return Err(format!(
                        "Línea {}: las claves de un mapa deben ser 'texto', no '{}'",
                        pares[0].0.linea(),
                        tk0
                    ));
                }
                let tv0 = self.verificar_expr(&pares[0].1)?;
                if tv0 == Tipo::Vacio {
                    return Err(format!(
                        "Línea {}: un mapa no puede almacenar valores 'vacio'",
                        linea
                    ));
                }
                for (k, v) in &pares[1..] {
                    let tk = self.verificar_expr(k)?;
                    if tk != Tipo::Texto {
                        return Err(format!(
                            "Línea {}: las claves de un mapa deben ser 'texto', no '{}'",
                            k.linea(),
                            tk
                        ));
                    }
                    let tv = self.verificar_expr_con_esperado(v, Some(&tv0))?;
                    if tv != tv0 {
                        return Err(format!(
                            "Línea {}: todos los valores del mapa deben ser '{}', se encontró '{}'",
                            v.linea(),
                            tv0,
                            tv
                        ));
                    }
                }
                Ok(Tipo::Mapa(Box::new(tv0)))
            }
            Expr::CrearEstructura {
                nombre,
                campos,
                linea,
            } => {
                let def = self.estructuras.get(nombre).ok_or_else(|| {
                    format!(
                        "Línea {}: estructura '{}' no definida{}",
                        linea,
                        nombre,
                        self.sugerir_estructura(nombre)
                    )
                })?;
                let mut dados = HashSet::new();
                for (c_nom, c_expr) in campos {
                    if !dados.insert(c_nom.clone()) {
                        return Err(format!(
                            "Línea {}: el campo '{}' se especificó dos veces en '{}'",
                            c_expr.linea(),
                            c_nom,
                            nombre
                        ));
                    }
                    let esperado = def
                        .iter()
                        .find(|(n, _)| n == c_nom)
                        .map(|(_, t)| t)
                        .ok_or_else(|| {
                            let sug = sufijo_sugerencia(c_nom, def.iter().map(|(n, _)| n.as_str()));
                            format!(
                                "Línea {}: la estructura '{}' no tiene el campo '{}'{}",
                                c_expr.linea(),
                                nombre,
                                c_nom,
                                sug
                            )
                        })?;
                    let actual = self.verificar_expr_con_esperado(c_expr, Some(esperado))?;
                    if &actual != esperado {
                        return Err(format!(
                            "Línea {}: el campo '{}' de '{}' espera '{}', recibió '{}'",
                            c_expr.linea(),
                            c_nom,
                            nombre,
                            esperado,
                            actual
                        ));
                    }
                }
                for (c_nom, _) in def {
                    if !dados.contains(c_nom) {
                        return Err(format!(
                            "Línea {}: falta el campo '{}' al crear '{}'",
                            linea, c_nom, nombre
                        ));
                    }
                }
                Ok(Tipo::Estructura(nombre.clone()))
            }
            Expr::Indice {
                objetivo,
                indice,
                linea,
            } => {
                let to = self.verificar_expr(objetivo)?;
                let ti = self.verificar_expr(indice)?;
                match to {
                    Tipo::Lista(interno) => {
                        if ti != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el índice de lista debe ser 'entero', no '{}'",
                                indice.linea(),
                                ti
                            ));
                        }
                        Ok(*interno)
                    }
                    Tipo::Mapa(interno) => {
                        if ti != Tipo::Texto {
                            return Err(format!(
                                "Línea {}: la clave de mapa debe ser 'texto', no '{}'",
                                indice.linea(),
                                ti
                            ));
                        }
                        Ok(*interno)
                    }
                    Tipo::Bytes => {
                        if ti != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el índice de bytes debe ser 'entero', no '{}'",
                                indice.linea(),
                                ti
                            ));
                        }
                        Ok(Tipo::Entero)
                    }
                    otro => Err(format!(
                        "Línea {}: no se puede indexar un valor de tipo '{}'",
                        linea, otro
                    )),
                }
            }
            Expr::Campo {
                objetivo,
                campo,
                linea,
            } => {
                let to = self.verificar_expr(objetivo)?;
                match to {
                    Tipo::Estructura(nom) => self.buscar_campo(&nom, campo, *linea),
                    otro => Err(format!(
                        "Línea {}: '{}' no es una estructura, no tiene el campo '{}'",
                        linea, otro, campo
                    )),
                }
            }
            Expr::LlamadaMetodo {
                objetivo,
                metodo,
                argumentos,
                linea,
            } => {
                let to = self.verificar_expr(objetivo)?;
                let Tipo::Estructura(nom) = to else {
                    return Err(format!(
                        "Línea {}: el tipo '{}' no es una estructura, no tiene el método '{}'",
                        linea, to, metodo
                    ));
                };
                let clave = crate::ast::nombre_interno_metodo(&nom, metodo);
                let firma = match self.funciones.get(&clave) {
                    Some(f) => f.clone(),
                    None => {
                        let sug = self
                            .metodos_estructura
                            .get(&nom)
                            .map(|ms| sufijo_sugerencia(metodo, ms.iter().map(|m| m.as_str())))
                            .unwrap_or_default();
                        return Err(format!(
                            "Línea {}: la estructura '{}' no tiene el método '{}'{}",
                            linea, nom, metodo, sug
                        ));
                    }
                };
                let params_sin_yo = &firma.parametros[1..];
                if argumentos.len() != params_sin_yo.len() {
                    return Err(format!(
                        "Línea {}: el método '{}.{}' espera {} argumento(s), recibió {}",
                        linea,
                        nom,
                        metodo,
                        params_sin_yo.len(),
                        argumentos.len()
                    ));
                }
                for (i, (arg, esperado)) in argumentos.iter().zip(params_sin_yo).enumerate() {
                    let actual = self.verificar_expr_con_esperado(arg, Some(esperado))?;
                    if &actual != esperado {
                        return Err(format!(
                            "Línea {}: argumento {} de '{}.{}' debe ser '{}', no '{}'",
                            arg.linea(),
                            i + 1,
                            nom,
                            metodo,
                            esperado,
                            actual
                        ));
                    }
                }
                Ok(firma.retorno)
            }
            Expr::Unaria { op, expr, linea } => {
                let t = self.verificar_expr(expr)?;
                match (op, &t) {
                    (OpUnario::Negar, Tipo::Entero) => Ok(Tipo::Entero),
                    (OpUnario::Negar, Tipo::Decimal) => Ok(Tipo::Decimal),
                    (OpUnario::BitNo, Tipo::Entero) => Ok(Tipo::Entero),
                    (OpUnario::No, Tipo::Booleano) => Ok(Tipo::Booleano),
                    _ => Err(format!(
                        "Línea {}: operador unario inválido para tipo '{}'",
                        linea, t
                    )),
                }
            }
            Expr::Binaria {
                izq,
                op,
                der,
                linea,
            } => {
                let ti = self.verificar_expr(izq)?;
                let td = self.verificar_expr(der)?;
                let es_num = |t: &Tipo| matches!(t, Tipo::Entero | Tipo::Decimal);
                let es_imprimible = |t: &Tipo| {
                    matches!(
                        t,
                        Tipo::Texto | Tipo::Entero | Tipo::Decimal | Tipo::Booleano
                    )
                };

                match op {
                    OpBinario::Suma => match (&ti, &td) {
                        (Tipo::Entero, Tipo::Entero) => Ok(Tipo::Entero),
                        (a, b) if es_num(a) && es_num(b) => Ok(Tipo::Decimal),
                        (Tipo::Bytes, Tipo::Bytes) => Ok(Tipo::Bytes),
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
                        if (ti == td
                            && ti != Tipo::Vacio
                            && !matches!(ti, Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_)))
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
                    OpBinario::BitY
                    | OpBinario::BitO
                    | OpBinario::BitXor
                    | OpBinario::DespIzq
                    | OpBinario::DespDer => {
                        if ti == Tipo::Entero && td == Tipo::Entero {
                            Ok(Tipo::Entero)
                        } else {
                            Err(format!(
                                "Línea {}: los operadores de bits requieren 'entero', recibió '{}' y '{}'",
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
                        if matches!(
                            t,
                            Tipo::Texto | Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Bytes
                        ) {
                            return Ok(Tipo::Entero);
                        }
                        return Err(format!(
                            "Línea {}: 'longitud' espera texto, bytes, lista o mapa, recibió '{}'",
                            linea, t
                        ));
                    }
                    "contiene" | "eliminar" => {
                        if argumentos.len() != 2 {
                            return Err(format!(
                                "Línea {}: '{}' espera 2 argumentos (mapa, clave)",
                                linea, nombre
                            ));
                        }
                        let tm = self.verificar_expr(&argumentos[0])?;
                        if !matches!(tm, Tipo::Mapa(_)) {
                            return Err(format!(
                                "Línea {}: el primer argumento de '{}' debe ser un mapa, no '{}'",
                                linea, nombre, tm
                            ));
                        }
                        let tk = self.verificar_expr(&argumentos[1])?;
                        if tk != Tipo::Texto {
                            return Err(format!(
                                "Línea {}: la clave en '{}' debe ser 'texto', no '{}'",
                                argumentos[1].linea(),
                                nombre,
                                tk
                            ));
                        }
                        return Ok(Tipo::Booleano);
                    }
                    "claves" => {
                        if argumentos.len() != 1 {
                            return Err(format!(
                                "Línea {}: 'claves' espera 1 argumento (mapa)",
                                linea
                            ));
                        }
                        let tm = self.verificar_expr(&argumentos[0])?;
                        if !matches!(tm, Tipo::Mapa(_)) {
                            return Err(format!(
                                "Línea {}: 'claves' espera un mapa, recibió '{}'",
                                linea, tm
                            ));
                        }
                        return Ok(Tipo::Lista(Box::new(Tipo::Texto)));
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
                            return Err(format!(
                                "Línea {}: 'sacar' espera 1 argumento (lista)",
                                linea
                            ));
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
                    "red_enrutar_con" => {
                        if !self.capacidades.red {
                            return Err(format!(
                                "Línea {}: 'red_enrutar_con()' requiere permiso de red (agrega 'pide red' al inicio)",
                                linea
                            ));
                        }
                        if argumentos.len() != 3 {
                            return Err(format!(
                                "Línea {}: 'red_enrutar_con' espera 3 argumentos (servidor, funcion_enrutadora, max_conexiones)",
                                linea
                            ));
                        }
                        let t_srv = self.verificar_expr(&argumentos[0])?;
                        if t_srv != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el primer argumento de 'red_enrutar_con' debe ser 'entero' (ID de servidor), se recibió '{}'",
                                linea, t_srv
                            ));
                        }
                        let fn_nombre = match &argumentos[1] {
                            Expr::Variable(n, _) => n.as_str(),
                            Expr::Texto(n, _) => n.as_str(),
                            _ => {
                                return Err(format!(
                                    "Línea {}: el segundo argumento de 'red_enrutar_con' debe ser el nombre de una función enrutadora (ej: red_enrutar_con(srv, enrutar, 256))",
                                    linea
                                ));
                            }
                        };
                        let firma = self.funciones.get(fn_nombre).ok_or_else(|| {
                            format!(
                                "Línea {}: la función enrutadora '{}' no está definida{}",
                                linea,
                                fn_nombre,
                                self.sugerir_funcion(fn_nombre)
                            )
                        })?;
                        if firma.parametros != vec![Tipo::Texto, Tipo::Texto]
                            || firma.retorno != Tipo::Texto
                        {
                            return Err(format!(
                                "Línea {}: la función enrutadora '{}' debe tener firma '(texto, texto) -> texto'",
                                linea, fn_nombre
                            ));
                        }
                        let t_max = self.verificar_expr(&argumentos[2])?;
                        if t_max != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el tercer argumento de 'red_enrutar_con' (max_conexiones) debe ser 'entero', se recibió '{}'",
                                linea, t_max
                            ));
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "cola_consumir_con" => {
                        if !self.capacidades.estado {
                            return Err(format!(
                                "Línea {}: 'cola_consumir_con()' requiere permiso de estado (agrega 'pide estado' al inicio)",
                                linea
                            ));
                        }
                        if argumentos.len() != 3 {
                            return Err(format!(
                                "Línea {}: 'cola_consumir_con' espera 3 argumentos (nombre_cola, manejador, num_workers)",
                                linea
                            ));
                        }
                        let t_col = self.verificar_expr(&argumentos[0])?;
                        if t_col != Tipo::Texto {
                            return Err(format!(
                                "Línea {}: el primer argumento de 'cola_consumir_con' debe ser 'texto', se recibió '{}'",
                                linea, t_col
                            ));
                        }
                        let fn_nombre = match &argumentos[1] {
                            Expr::Variable(n, _) => n.as_str(),
                            Expr::Texto(n, _) => n.as_str(),
                            _ => {
                                return Err(format!(
                                    "Línea {}: el segundo argumento de 'cola_consumir_con' debe ser una función manejadora",
                                    linea
                                ));
                            }
                        };
                        let firma = self.funciones.get(fn_nombre).ok_or_else(|| {
                            format!(
                                "Línea {}: la función manejadora '{}' no está definida{}",
                                linea,
                                fn_nombre,
                                self.sugerir_funcion(fn_nombre)
                            )
                        })?;
                        if firma.parametros != vec![Tipo::Mapa(Box::new(Tipo::Texto))]
                            || firma.retorno != Tipo::Vacio
                        {
                            return Err(format!(
                                "Línea {}: la función manejadora '{}' debe tener firma '(mapa<texto>) -> vacio'",
                                linea, fn_nombre
                            ));
                        }
                        let t_wk = self.verificar_expr(&argumentos[2])?;
                        if t_wk != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el tercer argumento de 'cola_consumir_con' debe ser 'entero', se recibió '{}'",
                                linea, t_wk
                            ));
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "tarea_cada" => {
                        if !self.capacidades.tiempo {
                            return Err(format!(
                                "Línea {}: 'tarea_cada()' requiere permiso de tiempo (agrega 'pide tiempo' al inicio)",
                                linea
                            ));
                        }
                        if argumentos.len() != 3 {
                            return Err(format!(
                                "Línea {}: 'tarea_cada' espera 3 argumentos (nombre, intervalo_ms, funcion)",
                                linea
                            ));
                        }
                        let t_nom = self.verificar_expr(&argumentos[0])?;
                        if t_nom != Tipo::Texto {
                            return Err(format!(
                                "Línea {}: el primer argumento de 'tarea_cada' debe ser 'texto', se recibió '{}'",
                                linea, t_nom
                            ));
                        }
                        let t_int = self.verificar_expr(&argumentos[1])?;
                        if t_int != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el segundo argumento de 'tarea_cada' debe ser 'entero', se recibió '{}'",
                                linea, t_int
                            ));
                        }
                        let fn_nombre = match &argumentos[2] {
                            Expr::Variable(n, _) => n.as_str(),
                            Expr::Texto(n, _) => n.as_str(),
                            _ => {
                                return Err(format!(
                                    "Línea {}: el tercer argumento de 'tarea_cada' debe ser una función",
                                    linea
                                ));
                            }
                        };
                        let firma = self.funciones.get(fn_nombre).ok_or_else(|| {
                            format!(
                                "Línea {}: la función cron '{}' no está definida{}",
                                linea,
                                fn_nombre,
                                self.sugerir_funcion(fn_nombre)
                            )
                        })?;
                        if !firma.parametros.is_empty() || firma.retorno != Tipo::Vacio {
                            return Err(format!(
                                "Línea {}: la función cron '{}' debe tener firma '() -> vacio'",
                                linea, fn_nombre
                            ));
                        }
                        return Ok(Tipo::Entero);
                    }
                    "http_servir_con" => {
                        if !self.capacidades.red {
                            return Err(format!(
                                "Línea {}: 'http_servir_con()' requiere permiso de red (agrega 'pide red' al inicio)",
                                linea
                            ));
                        }
                        if argumentos.len() != 3 {
                            return Err(format!(
                                "Línea {}: 'http_servir_con' espera 3 argumentos (servidor, manejador, num_workers)",
                                linea
                            ));
                        }
                        let t_srv = self.verificar_expr(&argumentos[0])?;
                        if t_srv != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el primer argumento de 'http_servir_con' debe ser 'entero' (ID de servidor), se recibió '{}'",
                                linea, t_srv
                            ));
                        }
                        let fn_nombre = match &argumentos[1] {
                            Expr::Variable(n, _) => n.as_str(),
                            Expr::Texto(n, _) => n.as_str(),
                            _ => {
                                return Err(format!(
                                    "Línea {}: el segundo argumento de 'http_servir_con' debe ser el nombre de una función manejadora (ej: http_servir_con(srv, manejar, 4))",
                                    linea
                                ));
                            }
                        };
                        let firma = self.funciones.get(fn_nombre).ok_or_else(|| {
                            format!(
                                "Línea {}: la función manejadora '{}' no está definida{}",
                                linea,
                                fn_nombre,
                                self.sugerir_funcion(fn_nombre)
                            )
                        })?;
                        if firma.parametros != vec![Tipo::Mapa(Box::new(Tipo::Texto))]
                            || firma.retorno != Tipo::Vacio
                        {
                            return Err(format!(
                                "Línea {}: la función manejadora '{}' debe tener firma '(mapa<texto>) -> vacio'",
                                linea, fn_nombre
                            ));
                        }
                        let t_workers = self.verificar_expr(&argumentos[2])?;
                        if t_workers != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el tercer argumento de 'http_servir_con' (workers) debe ser 'entero', se recibió '{}'",
                                linea, t_workers
                            ));
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "red_filtrar_con" => {
                        if !self.capacidades.red {
                            return Err(format!(
                                "Línea {}: 'red_filtrar_con()' requiere permiso de red (agrega 'pide red' al inicio)",
                                linea
                            ));
                        }
                        if argumentos.len() != 2 {
                            return Err(format!(
                                "Línea {}: 'red_filtrar_con' espera 2 argumentos (servidor, funcion_filtro)",
                                linea
                            ));
                        }
                        let t_srv = self.verificar_expr(&argumentos[0])?;
                        if t_srv != Tipo::Entero {
                            return Err(format!(
                                "Línea {}: el primer argumento de 'red_filtrar_con' debe ser 'entero' (ID de servidor), se recibió '{}'",
                                linea, t_srv
                            ));
                        }
                        let fn_nombre = match &argumentos[1] {
                            Expr::Variable(n, _) => n.as_str(),
                            Expr::Texto(n, _) => n.as_str(),
                            _ => {
                                return Err(format!(
                                    "Línea {}: el segundo argumento de 'red_filtrar_con' debe ser el nombre de una función de filtro (ej: red_filtrar_con(srv, mi_filtro))",
                                    linea
                                ));
                            }
                        };
                        let firma = self.funciones.get(fn_nombre).ok_or_else(|| {
                            format!(
                                "Línea {}: la función de filtro '{}' no está definida{}",
                                linea,
                                fn_nombre,
                                self.sugerir_funcion(fn_nombre)
                            )
                        })?;
                        if firma.parametros != vec![Tipo::Texto, Tipo::Texto]
                            || firma.retorno != Tipo::Booleano
                        {
                            return Err(format!(
                                "Línea {}: la función de filtro '{}' debe tener firma '(texto, texto) -> booleano'",
                                linea, fn_nombre
                            ));
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "afirmar" => {
                        if argumentos.len() != 1 && argumentos.len() != 2 {
                            return Err(format!(
                                "Línea {}: 'afirmar' espera 1 o 2 argumentos (condición[, mensaje])",
                                linea
                            ));
                        }
                        let t_cond = self.verificar_expr(&argumentos[0])?;
                        if t_cond != Tipo::Booleano {
                            return Err(format!(
                                "Línea {}: el primer argumento de 'afirmar' debe ser 'booleano', se recibió '{}'",
                                linea, t_cond
                            ));
                        }
                        if argumentos.len() == 2 {
                            let t_msg = self.verificar_expr(&argumentos[1])?;
                            if t_msg != Tipo::Texto {
                                return Err(format!(
                                    "Línea {}: el mensaje de 'afirmar' debe ser 'texto', se recibió '{}'",
                                    linea, t_msg
                                ));
                            }
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "afirmar_igual" => {
                        if argumentos.len() != 2 && argumentos.len() != 3 {
                            return Err(format!(
                                "Línea {}: 'afirmar_igual' espera 2 o 3 argumentos (actual, esperado[, mensaje])",
                                linea
                            ));
                        }
                        let t1 = self.verificar_expr(&argumentos[0])?;
                        let t2 = self.verificar_expr(&argumentos[1])?;
                        if t1 != t2 {
                            return Err(format!(
                                "Línea {}: 'afirmar_igual' requiere tipos iguales, se recibió '{}' y '{}'",
                                linea, t1, t2
                            ));
                        }
                        if !matches!(
                            t1,
                            Tipo::Entero | Tipo::Decimal | Tipo::Booleano | Tipo::Texto
                        ) {
                            return Err(format!(
                                "Línea {}: 'afirmar_igual' solo soporta entero, decimal, booleano o texto (no '{}')",
                                linea, t1
                            ));
                        }
                        if argumentos.len() == 3 {
                            let t_msg = self.verificar_expr(&argumentos[2])?;
                            if t_msg != Tipo::Texto {
                                return Err(format!(
                                    "Línea {}: el mensaje de 'afirmar_igual' debe ser 'texto', se recibió '{}'",
                                    linea, t_msg
                                ));
                            }
                        }
                        return Ok(Tipo::Vacio);
                    }
                    "leer" | "leer_entero" | "leer_decimal" => {
                        if !self.capacidades.teclado {
                            return Err(format!(
                                "Línea {}: '{}()' requiere permiso de teclado (agrega 'pide teclado' al inicio)",
                                linea, nombre
                            ));
                        }
                        if argumentos.len() > 1 {
                            return Err(format!(
                                "Línea {}: '{}' espera 0 o 1 argumento (mensaje opcional)",
                                linea, nombre
                            ));
                        }
                        if let Some(prompt) = argumentos.first() {
                            if !self.capacidades.consola {
                                return Err(format!(
                                    "Línea {}: '{}(mensaje)' requiere permiso de consola para mostrar el mensaje (agrega 'pide consola' al inicio)",
                                    linea, nombre
                                ));
                            }
                            let t_prompt = self.verificar_expr(prompt)?;
                            if t_prompt != Tipo::Texto {
                                return Err(format!(
                                    "Línea {}: el mensaje de '{}' debe ser 'texto', no '{}'",
                                    prompt.linea(),
                                    nombre,
                                    t_prompt
                                ));
                            }
                        }
                        return Ok(match nombre.as_str() {
                            "leer_entero" => Tipo::Entero,
                            "leer_decimal" => Tipo::Decimal,
                            _ => Tipo::Texto,
                        });
                    }
                    "a_texto" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'a_texto' espera 1 argumento", linea));
                        }
                        let t = self.verificar_expr(&argumentos[0])?;
                        if matches!(
                            t,
                            Tipo::Entero
                                | Tipo::Decimal
                                | Tipo::Booleano
                                | Tipo::Texto
                                | Tipo::Bytes
                        ) {
                            return Ok(Tipo::Texto);
                        }
                        return Err(format!(
                            "Línea {}: no se puede convertir '{}' a 'texto'",
                            linea, t
                        ));
                    }
                    "a_bytes" => {
                        if argumentos.len() != 1 {
                            return Err(format!("Línea {}: 'a_bytes' espera 1 argumento", linea));
                        }
                        let t = self.verificar_expr(&argumentos[0])?;
                        match t {
                            Tipo::Texto | Tipo::Bytes => return Ok(Tipo::Bytes),
                            Tipo::Lista(inner) if *inner == Tipo::Entero => return Ok(Tipo::Bytes),
                            otro => {
                                return Err(format!(
                                    "Línea {}: no se puede convertir '{}' a 'bytes' (espera texto, bytes o lista<entero>)",
                                    linea, otro
                                ));
                            }
                        }
                    }
                    "db_abrir" | "db_ejecutar" | "db_consultar" | "db_consultar_uno"
                    | "db_ultimo_id" | "db_iniciar" | "db_confirmar" | "db_revertir"
                    | "db_cerrar"
                        if !self.capacidades.base_datos =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de base de datos (agrega 'pide base_datos' al inicio)",
                            linea, nombre
                        ));
                    }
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
                    | "cola_dlq_leer"
                    | "cola_estadisticas"
                    | "metricas_prometheus"
                    | "recarga_pendiente"
                        if !self.capacidades.estado =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de estado (agrega 'pide estado' al inicio)",
                            linea, nombre
                        ));
                    }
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
                    | "kernel_inspeccionar"
                        if !self.capacidades.kernel =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de kernel (agrega 'pide kernel' al inicio)",
                            linea, nombre
                        ));
                    }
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
                    | "luxnet_sala_contar"
                        if !self.capacidades.luxnet =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de LuxNet (agrega 'pide luxnet' al inicio)",
                            linea, nombre
                        ));
                    }
                    "puente_disponible" | "puente_ejecutar" | "puente_lanzar" | "puente_llamar"
                    | "puente_detener" | "puente_estado"
                        if !self.capacidades.puente =>
                    {
                        return Err(format!(
                            "Línea {}: '{}' requiere declarar 'pide puente' (o 'pide puente \"<runtime>\"') al inicio del archivo",
                            linea, nombre
                        ));
                    }
                    "docker_ping" | "docker_listar" | "docker_ejecutar" | "docker_logs"
                    | "docker_detener"
                        if !self.capacidades.docker =>
                    {
                        return Err(format!(
                            "Línea {}: '{}' requiere declarar 'pide docker' (o 'pide docker \"<imagen>\"') al inicio del archivo",
                            linea, nombre
                        ));
                    }
                    "enjambre_migrar" if !self.capacidades.estado || !self.capacidades.red => {
                        return Err(format!(
                            "Línea {}: 'enjambre_migrar()' requiere 'pide estado' y 'pide red'",
                            linea
                        ));
                    }
                    _ => {}
                }

                match nombre.as_str() {
                    "leer_todo" if !self.capacidades.teclado => {
                        return Err(format!(
                            "Línea {}: 'leer_todo()' requiere permiso de teclado (agrega 'pide teclado' al inicio)",
                            linea
                        ));
                    }
                    "leer_archivo" | "escribir_archivo" | "agregar_archivo" | "existe_archivo"
                    | "borrar_archivo" | "crear_carpeta" | "listar_carpeta" | "leer_bytes"
                    | "escribir_bytes" | "info_archivo"
                        if !self.capacidades.archivos =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de archivos (agrega 'pide archivos' al inicio)",
                            linea, nombre
                        ));
                    }
                    "var_entorno" if !self.capacidades.entorno => {
                        return Err(format!(
                            "Línea {}: 'var_entorno()' requiere permiso de entorno (agrega 'pide entorno' o 'pide entorno \"NOMBRE\"' al inicio)",
                            linea
                        ));
                    }
                    "ejecutar_comando" | "ejecutar_shell" | "argumentos"
                        if !self.capacidades.sistema =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de sistema (agrega 'pide sistema' al inicio)",
                            linea, nombre
                        ));
                    }
                    "ejecutar_shell"
                        if self.capacidades.sistema
                            && !self.capacidades.comandos_sistema.is_empty() =>
                    {
                        return Err(format!(
                            "Línea {}: 'ejecutar_shell()' no está permitido con 'pide sistema' restringido a comandos específicos",
                            linea
                        ));
                    }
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
                    | "comparar_constante"
                        if !self.capacidades.cripto =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de criptografía (agrega 'pide cripto' al inicio)",
                            linea, nombre
                        ));
                    }
                    "ahora_ms" | "dormir" | "tarea_detener" if !self.capacidades.tiempo => {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de tiempo (agrega 'pide tiempo' al inicio)",
                            linea, nombre
                        ));
                    }
                    "cronos_elegir" | "cronos_exigir" | "cronos_puntuar" | "cronos_universo"
                        if !self.capacidades.cronos =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de cronos (agrega 'pide cronos' al inicio)",
                            linea, nombre
                        ));
                    }
                    "tls_escuchar" | "https_escuchar"
                        if !self.capacidades.red || !self.capacidades.archivos =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permisos de red y archivos (agrega 'pide red' y 'pide archivos' al inicio)",
                            linea, nombre
                        ));
                    }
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
                    | "http_peticion"
                    | "http_peticion_bytes"
                    | "http_escuchar"
                    | "http_puerto"
                    | "http_aceptar"
                    | "http_responder"
                    | "http_cerrar"
                    | "red_filtro_estadisticas"
                    | "firewall_contar"
                    | "firewall_banear"
                    | "http_servir_detener"
                    | "http_workers_estadisticas"
                    | "enrutador_balancear"
                    | "enrutador_sni"
                    | "enrutador_sano"
                    | "enrutador_detener"
                    | "red_enrutador_estadisticas"
                    | "http_cache_activar"
                    | "http_responder_cache"
                    | "cache_invalidar"
                    | "cache_invalidar_prefijo"
                    | "http_cache_estadisticas"
                    | "traza_otlp_enviar"
                    | "mqtt_conectar"
                    | "mqtt_conectar_opciones"
                    | "mqtt_publicar"
                    | "mqtt_publicar_opciones"
                    | "mqtt_suscribir"
                    | "mqtt_desuscribir"
                    | "mqtt_recibir"
                    | "mqtt_ping"
                    | "mqtt_reconectar"
                    | "mqtt_cerrar"
                        if !self.capacidades.red =>
                    {
                        return Err(format!(
                            "Línea {}: '{}()' requiere permiso de red (agrega 'pide red' al inicio)",
                            linea, nombre
                        ));
                    }
                    _ => {}
                }
                let firma = self.funciones.get(nombre).ok_or_else(|| {
                    format!(
                        "Línea {}: función '{}' no definida{}",
                        linea,
                        nombre,
                        self.sugerir_funcion(nombre)
                    )
                })?;
                if nombre == "puente_lanzar" && argumentos.len() == 4 {
                    for (i, (arg, esperado)) in
                        argumentos[..3].iter().zip(&firma.parametros).enumerate()
                    {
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
                    let t_pol =
                        self.verificar_expr_con_esperado(&argumentos[3], Some(&Tipo::Texto))?;
                    if t_pol != Tipo::Texto {
                        return Err(format!(
                            "Línea {}: argumento 4 de 'puente_lanzar' (politica) debe ser 'texto', no '{}'",
                            argumentos[3].linea(),
                            t_pol
                        ));
                    }
                    return Ok(firma.retorno.clone());
                }
                if (nombre == "http_enviar"
                    || nombre == "http_peticion"
                    || nombre == "http_peticion_bytes")
                    && argumentos.len() == 5
                {
                    for (i, (arg, esperado)) in
                        argumentos[..4].iter().zip(&firma.parametros).enumerate()
                    {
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
                    let t_to =
                        self.verificar_expr_con_esperado(&argumentos[4], Some(&Tipo::Entero))?;
                    if t_to != Tipo::Entero {
                        return Err(format!(
                            "Línea {}: argumento 5 de '{}' (timeout_ms) debe ser 'entero', no '{}'",
                            argumentos[4].linea(),
                            nombre,
                            t_to
                        ));
                    }
                    return Ok(firma.retorno.clone());
                }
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
