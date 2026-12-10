use crate::ast::{Acceso, Capacidades, Expr, OpBinario, OpUnario, Programa, SegmentoTexto, Sentencia, Tipo};
use crate::runtime::{
    self, escribir_texto_estatico, mem, mem_off, ADDR_EMPTY_STR, ADDR_ERR_FLAG, ADDR_ERR_MSG,
    ADDR_FALSO, ADDR_HEAP_BASE, ADDR_HEAP_PTR, ADDR_INF, ADDR_NAN, ADDR_NEG_INF, ADDR_NEWLINE,
    ADDR_VERDADERO, STATIC_START,
};
use crate::runtime_json;
use crate::runtime_texto;
use std::borrow::Cow;
use std::collections::HashMap;
use wasm_encoder::{
    BlockType, CodeSection, CustomSection, EntityType, ExportKind, ExportSection, Function,
    FunctionSection, ImportSection, Instruction, MemorySection, MemoryType, Module, TypeSection,
    ValType,
};

#[derive(Clone, Copy)]
struct IndicesRuntime {
    fd_write: Option<u32>,
    fd_read: Option<u32>,
    alloc: u32,
    i64_to_str: u32,
    f64_to_str: u32,
    bool_to_str: u32,
    str_concat: u32,
    str_eq: u32,
    str_len: u32,
    str_to_i64: u32,
    str_to_f64: u32,
    list_new: u32,
    list_push: u32,
    list_pop: u32,
    list_get: u32,
    list_set: u32,
    map_new: u32,
    map_set: u32,
    map_get: u32,
    map_has: u32,
    map_del: u32,
    map_keys: u32,
    bytes_new: u32,
    bytes_clone: u32,
    bytes_from_list: u32,
    bytes_get: u32,
    bytes_set: u32,
    str_contains: u32,
    str_starts_with: u32,
    str_ends_with: u32,
    str_trim: u32,
    str_to_upper: u32,
    str_to_lower: u32,
    str_slice: u32,
    str_replace: u32,
    str_split: u32,
    str_join: u32,
    json_skip_ws: u32,
    json_parse_str: u32,
    json_parse_val: u32,
    json_escape_str: u32,
    json_a_mapa: u32,
    json_a_lista: u32,
    json_ruta: u32,
    mapa_a_json: u32,
    lista_a_json: u32,
    mem_mark: u32,
    mem_used: u32,
    mem_restore: u32,
    print_bytes: Option<u32>,
    print_str: Option<u32>,
    print_i64: Option<u32>,
    print_f64: Option<u32>,
    print_bool: Option<u32>,
    read_line: Option<u32>,
    read_all: Option<u32>,
}

#[derive(Clone)]
struct InfoFuncion {
    fn_idx: u32,
    retorno: Tipo,
}

#[derive(Clone)]
enum Ubicacion {
    Local(u32),
    Global(u32),
}

struct ContextoFn {
    es_global: bool,
    retorno_fn: Tipo,
    ambitos: Vec<HashMap<String, (Ubicacion, Tipo)>>,
    locales_extra: Vec<(u32, ValType)>,
    siguiente_local: u32,
    profundidad_bloques: u32,
    pila_bucles: Vec<(u32, u32)>,
    pila_intentar: Vec<u32>,
    instrs: Vec<Instruction<'static>>,
}

impl ContextoFn {
    fn nuevo(es_global: bool, num_params: u32, retorno_fn: Tipo) -> Self {
        Self {
            es_global,
            retorno_fn,
            ambitos: vec![HashMap::new()],
            locales_extra: Vec::new(),
            siguiente_local: num_params,
            profundidad_bloques: 0,
            pila_bucles: Vec::new(),
            pila_intentar: Vec::new(),
            instrs: Vec::new(),
        }
    }

    fn alloc_local(&mut self, vt: ValType) -> u32 {
        let idx = self.siguiente_local;
        self.siguiente_local += 1;
        self.locales_extra.push((1, vt));
        idx
    }

    fn buscar_local(&self, nombre: &str) -> Option<(Ubicacion, Tipo)> {
        for a in self.ambitos.iter().rev() {
            if let Some(v) = a.get(nombre) {
                return Some(v.clone());
            }
        }
        None
    }
}

pub fn compilar(programa: &Programa, caps: &Capacidades) -> Result<Vec<u8>, String> {
    // 1. Asignar índices de funciones según capacidades (0 imports si no pide nada)
    let mut siguiente_fn = 0u32;

    let fd_write = if caps.consola {
        let i = siguiente_fn;
        siguiente_fn += 1;
        Some(i)
    } else {
        None
    };

    let fd_read = if caps.teclado {
        let i = siguiente_fn;
        siguiente_fn += 1;
        Some(i)
    } else {
        None
    };

    let mut host_imports: Vec<(&'static str, &'static str, u32, u32, Tipo)> = Vec::new();
    let mut add_host = |nombre: &'static str, ty: u32, ret: Tipo| {
        let idx = siguiente_fn;
        siguiente_fn += 1;
        host_imports.push(("lux", nombre, ty, idx, ret));
    };
    if caps.archivos {
        add_host("leer_archivo", 2, Tipo::Texto);
        add_host("escribir_archivo", 6, Tipo::Booleano);
        add_host("agregar_archivo", 6, Tipo::Booleano);
        add_host("existe_archivo", 2, Tipo::Booleano);
        add_host("borrar_archivo", 2, Tipo::Booleano);
        add_host("crear_carpeta", 2, Tipo::Booleano);
        add_host("listar_carpeta", 2, Tipo::Lista(Box::new(Tipo::Texto)));
        add_host("leer_bytes", 2, Tipo::Bytes);
        add_host("escribir_bytes", 6, Tipo::Booleano);
        add_host("info_archivo", 2, Tipo::Mapa(Box::new(Tipo::Texto)));
    }
    if caps.sistema {
        add_host("ejecutar_comando", 6, Tipo::Texto);
        add_host("ejecutar_shell", 2, Tipo::Texto);
        add_host("argumentos", 9, Tipo::Lista(Box::new(Tipo::Texto)));
    }
    if caps.entorno {
        add_host("var_entorno", 2, Tipo::Texto);
    }
    if caps.tiempo {
        add_host("ahora_ms", 16, Tipo::Entero);
        add_host("dormir", 7, Tipo::Vacio);
        add_host("tarea_cada", 40, Tipo::Entero);
        add_host("tarea_detener", 7, Tipo::Vacio);
    }
    if caps.estado {
        add_host("estado_guardar", 31, Tipo::Vacio);
        add_host("estado_leer", 32, Tipo::Texto);
        add_host("estado_existe", 32, Tipo::Booleano);
        add_host("estado_borrar", 32, Tipo::Booleano);
        add_host("kv_poner", 17, Tipo::Vacio);
        add_host("kv_obtener", 32, Tipo::Texto);
        add_host("kv_incrementar", 34, Tipo::Entero);
        add_host("kv_cas", 35, Tipo::Booleano);
        add_host("kv_borrar", 32, Tipo::Booleano);
        add_host("kv_estadisticas", 9, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("cola_crear", 38, Tipo::Vacio);
        add_host("cola_enviar", 6, Tipo::Booleano);
        add_host("cola_consumir_con", 17, Tipo::Vacio);
        add_host("cola_dlq_leer", 39, Tipo::Texto);
        add_host("cola_estadisticas", 2, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("metricas_prometheus", 5, Tipo::Texto);
        add_host("recarga_pendiente", 9, Tipo::Booleano);
        if caps.red {
            add_host("enjambre_migrar", 6, Tipo::Texto);
        }
    }
    if caps.kernel {
        add_host("kernel_mi_pid", 16, Tipo::Entero);
        add_host("kernel_lanzar", 42, Tipo::Entero);
        add_host("kernel_detener", 2, Tipo::Booleano);
        add_host("kernel_montar", 31, Tipo::Vacio);
        add_host("kernel_desmontar", 2, Tipo::Booleano);
        add_host("kernel_enviar", 20, Tipo::Booleano);
        add_host("kernel_recibir", 5, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("kernel_llamar", 35, Tipo::Texto);
        add_host("kernel_responder", 43, Tipo::Booleano);
        add_host("kernel_mem_crear", 12, Tipo::Vacio);
        add_host("kernel_mem_otorgar", 44, Tipo::Vacio);
        add_host("kernel_mem_escribir", 40, Tipo::Entero);
        add_host("kernel_mem_leer", 19, Tipo::Bytes);
        add_host("kernel_mem_liberar", 2, Tipo::Booleano);
        add_host("kernel_mem_otorgar_modo", 44, Tipo::Vacio);
        add_host("kernel_mem_presentar", 45, Tipo::Entero);
        add_host("kernel_mem_esperar", 34, Tipo::Entero);
        add_host("kernel_mem_delta", 39, Tipo::Bytes);
        add_host("kernel_inspeccionar", 2, Tipo::Texto);
    }
    if caps.luxnet {
        add_host("luxnet_mi_id", 46, Tipo::Texto);
        add_host("luxnet_escuchar", 45, Tipo::Entero);
        add_host("luxnet_puerto", 21, Tipo::Entero);
        add_host("luxnet_aceptar", 47, Tipo::Entero);
        add_host("luxnet_conectar", 45, Tipo::Entero);
        add_host("luxnet_enviar", 48, Tipo::Booleano);
        add_host("luxnet_recibir", 49, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("luxnet_responder", 50, Tipo::Booleano);
        add_host("luxnet_emitir", 51, Tipo::Booleano);
        add_host("luxnet_recibir_respuesta", 49, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("luxnet_cuerpo_bytes", 5, Tipo::Bytes);
        add_host("luxnet_cerrar", 5, Tipo::Booleano);
        add_host("luxnet_sala_unir", 52, Tipo::Booleano);
        add_host("luxnet_sala_salir", 53, Tipo::Booleano);
        add_host("luxnet_sala_difundir", 54, Tipo::Entero);
        add_host("luxnet_sala_recibir", 53, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("luxnet_sala_contar", 45, Tipo::Entero);
    }
    if caps.puente {
        add_host("puente_disponible", 55, Tipo::Booleano);
        add_host("puente_ejecutar", 56, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("puente_lanzar", 54, Tipo::Entero);
        add_host("puente_lanzar_politica", 60, Tipo::Entero);
        add_host("puente_llamar", 56, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("puente_detener", 55, Tipo::Booleano);
        add_host("puente_estado", 55, Tipo::Mapa(Box::new(Tipo::Texto)));
    }
    if caps.docker {
        add_host("docker_ping", 55, Tipo::Booleano);
        add_host("docker_listar", 57, Tipo::Texto);
        add_host("docker_ejecutar", 59, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("docker_logs", 58, Tipo::Texto);
        add_host("docker_detener", 57, Tipo::Booleano);
    }
    if caps.base_datos {
        add_host("db_abrir", 8, Tipo::Entero);
        add_host("db_ejecutar", 29, Tipo::Entero);
        add_host("db_consultar", 30, Tipo::Texto);
        add_host("db_consultar_uno", 30, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("db_ultimo_id", 21, Tipo::Entero);
        add_host("db_iniciar", 7, Tipo::Vacio);
        add_host("db_confirmar", 7, Tipo::Vacio);
        add_host("db_revertir", 7, Tipo::Vacio);
        add_host("db_cerrar", 7, Tipo::Vacio);
    }
    if caps.cripto {
        add_host("sha256", 2, Tipo::Texto);
        add_host("sha256_bytes", 2, Tipo::Texto);
        add_host("hmac_sha256", 6, Tipo::Texto);
        add_host("hmac_sha256_bytes", 6, Tipo::Bytes);
        add_host("hex_codificar", 2, Tipo::Texto);
        add_host("hex_decodificar", 2, Tipo::Bytes);
        add_host("base64_codificar", 2, Tipo::Texto);
        add_host("base64_decodificar", 2, Tipo::Bytes);
        add_host("base64url_codificar", 2, Tipo::Texto);
        add_host("base64url_decodificar", 2, Tipo::Bytes);
        add_host("aleatorio_bytes", 5, Tipo::Bytes);
        add_host("uuid_v4", 9, Tipo::Texto);
        add_host("comparar_constante", 6, Tipo::Booleano);
    }
    if caps.red {
        add_host("ws_conectar", 8, Tipo::Entero);
        add_host("ws_escuchar", 8, Tipo::Entero);
        add_host("ws_puerto", 21, Tipo::Entero);
        add_host("ws_aceptar", 21, Tipo::Entero);
        add_host("ws_enviar", 22, Tipo::Vacio);
        add_host("ws_recibir", 5, Tipo::Texto);
        add_host("ws_enviar_bytes", 22, Tipo::Vacio);
        add_host("ws_recibir_bytes", 5, Tipo::Bytes);
        add_host("ws_cerrar", 7, Tipo::Vacio);
        add_host("tcp_escuchar", 8, Tipo::Entero);
        add_host("tcp_puerto", 21, Tipo::Entero);
        add_host("tcp_aceptar", 21, Tipo::Entero);
        add_host("tcp_conectar", 8, Tipo::Entero);
        add_host("tcp_leer", 23, Tipo::Bytes);
        add_host("tcp_escribir", 24, Tipo::Entero);
        add_host("tcp_timeout", 25, Tipo::Vacio);
        add_host("tcp_cerrar", 7, Tipo::Vacio);
        add_host("tcp_puente", 25, Tipo::Vacio);
        add_host("ws_puente_tcp", 25, Tipo::Vacio);
        add_host("tls_conectar", 8, Tipo::Entero);
        add_host("tls_aceptar", 21, Tipo::Entero);
        add_host("http_obtener", 2, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_enviar", 27, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_enviar_timeout", 59, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_peticion", 27, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_peticion_timeout", 59, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_escuchar", 8, Tipo::Entero);
        add_host("http_puerto", 21, Tipo::Entero);
        add_host("http_aceptar", 5, Tipo::Mapa(Box::new(Tipo::Texto)));
        add_host("http_responder", 28, Tipo::Vacio);
        add_host("http_cerrar", 7, Tipo::Vacio);
        add_host("red_filtrar_con", 22, Tipo::Vacio);
        add_host(
            "red_filtro_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("firewall_contar", 13, Tipo::Entero);
        add_host("firewall_banear", 12, Tipo::Vacio);
        add_host("http_servir_con", 33, Tipo::Vacio);
        add_host("http_servir_detener", 7, Tipo::Vacio);
        add_host(
            "http_workers_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("red_enrutar_con", 33, Tipo::Vacio);
        add_host("enrutador_balancear", 6, Tipo::Texto);
        add_host("enrutador_sni", 9, Tipo::Texto);
        add_host("enrutador_sano", 2, Tipo::Booleano);
        add_host("enrutador_detener", 1, Tipo::Vacio);
        add_host(
            "red_enrutador_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("http_cache_activar", 36, Tipo::Vacio);
        add_host("http_responder_cache", 37, Tipo::Vacio);
        add_host("cache_invalidar", 24, Tipo::Entero);
        add_host("cache_invalidar_prefijo", 24, Tipo::Entero);
        add_host(
            "http_cache_estadisticas",
            5,
            Tipo::Mapa(Box::new(Tipo::Texto)),
        );
        add_host("traza_otlp_enviar", 41, Tipo::Booleano);
        if caps.archivos {
            add_host("tls_escuchar", 26, Tipo::Entero);
            add_host("https_escuchar", 26, Tipo::Entero);
        }
        add_host("mqtt_conectar", 60, Tipo::Entero);
        add_host("mqtt_conectar_opciones", 64, Tipo::Entero);
        add_host("mqtt_publicar", 30, Tipo::Booleano);
        add_host("mqtt_publicar_opciones", 61, Tipo::Booleano);
        add_host("mqtt_suscribir", 62, Tipo::Booleano);
        add_host("mqtt_desuscribir", 63, Tipo::Booleano);
        add_host("mqtt_recibir", 23, Tipo::Texto);
        add_host("mqtt_ping", 5, Tipo::Booleano);
        add_host("mqtt_reconectar", 5, Tipo::Booleano);
        add_host("mqtt_cerrar", 5, Tipo::Booleano);
    }

    let alloc = siguiente_fn;
    siguiente_fn += 1;
    let i64_to_str = siguiente_fn;
    siguiente_fn += 1;
    let f64_to_str = siguiente_fn;
    siguiente_fn += 1;
    let bool_to_str = siguiente_fn;
    siguiente_fn += 1;
    let str_concat = siguiente_fn;
    siguiente_fn += 1;
    let str_eq = siguiente_fn;
    siguiente_fn += 1;
    let str_len = siguiente_fn;
    siguiente_fn += 1;
    let str_to_i64 = siguiente_fn;
    siguiente_fn += 1;
    let str_to_f64 = siguiente_fn;
    siguiente_fn += 1;
    let list_new = siguiente_fn;
    siguiente_fn += 1;
    let list_push = siguiente_fn;
    siguiente_fn += 1;
    let list_pop = siguiente_fn;
    siguiente_fn += 1;
    let list_get = siguiente_fn;
    siguiente_fn += 1;
    let list_set = siguiente_fn;
    siguiente_fn += 1;
    let map_new = siguiente_fn;
    siguiente_fn += 1;
    let map_set = siguiente_fn;
    siguiente_fn += 1;
    let map_get = siguiente_fn;
    siguiente_fn += 1;
    let map_has = siguiente_fn;
    siguiente_fn += 1;
    let map_del = siguiente_fn;
    siguiente_fn += 1;
    let map_keys = siguiente_fn;
    siguiente_fn += 1;
    let bytes_new = siguiente_fn;
    siguiente_fn += 1;
    let bytes_clone = siguiente_fn;
    siguiente_fn += 1;
    let bytes_from_list = siguiente_fn;
    siguiente_fn += 1;
    let bytes_get = siguiente_fn;
    siguiente_fn += 1;
    let bytes_set = siguiente_fn;
    siguiente_fn += 1;
    let str_contains = siguiente_fn;
    siguiente_fn += 1;
    let str_starts_with = siguiente_fn;
    siguiente_fn += 1;
    let str_ends_with = siguiente_fn;
    siguiente_fn += 1;
    let str_trim = siguiente_fn;
    siguiente_fn += 1;
    let str_to_upper = siguiente_fn;
    siguiente_fn += 1;
    let str_to_lower = siguiente_fn;
    siguiente_fn += 1;
    let str_slice = siguiente_fn;
    siguiente_fn += 1;
    let str_replace = siguiente_fn;
    siguiente_fn += 1;
    let str_split = siguiente_fn;
    siguiente_fn += 1;
    let str_join = siguiente_fn;
    siguiente_fn += 1;
    let json_skip_ws = siguiente_fn;
    siguiente_fn += 1;
    let json_parse_str = siguiente_fn;
    siguiente_fn += 1;
    let json_parse_val = siguiente_fn;
    siguiente_fn += 1;
    let json_escape_str = siguiente_fn;
    siguiente_fn += 1;
    let json_a_mapa = siguiente_fn;
    siguiente_fn += 1;
    let json_a_lista = siguiente_fn;
    siguiente_fn += 1;
    let json_ruta = siguiente_fn;
    siguiente_fn += 1;
    let mapa_a_json = siguiente_fn;
    siguiente_fn += 1;
    let lista_a_json = siguiente_fn;
    siguiente_fn += 1;
    let mem_mark = siguiente_fn;
    siguiente_fn += 1;
    let mem_used = siguiente_fn;
    siguiente_fn += 1;
    let mem_restore = siguiente_fn;
    siguiente_fn += 1;

    let (print_bytes, print_str, print_i64, print_f64, print_bool) = if caps.consola {
        let pb = siguiente_fn;
        siguiente_fn += 1;
        let ps = siguiente_fn;
        siguiente_fn += 1;
        let pi = siguiente_fn;
        siguiente_fn += 1;
        let pf = siguiente_fn;
        siguiente_fn += 1;
        let pbo = siguiente_fn;
        siguiente_fn += 1;
        (Some(pb), Some(ps), Some(pi), Some(pf), Some(pbo))
    } else {
        (None, None, None, None, None)
    };

    let (read_line, read_all) = if caps.teclado {
        let i_line = siguiente_fn;
        let i_all = siguiente_fn + 1;
        siguiente_fn += 2;
        (Some(i_line), Some(i_all))
    } else {
        (None, None)
    };

    let rt = IndicesRuntime {
        fd_write,
        fd_read,
        alloc,
        i64_to_str,
        f64_to_str,
        bool_to_str,
        str_concat,
        str_eq,
        str_len,
        str_to_i64,
        str_to_f64,
        list_new,
        list_push,
        list_pop,
        list_get,
        list_set,
        map_new,
        map_set,
        map_get,
        map_has,
        map_del,
        map_keys,
        bytes_new,
        bytes_clone,
        bytes_from_list,
        bytes_get,
        bytes_set,
        str_contains,
        str_starts_with,
        str_ends_with,
        str_trim,
        str_to_upper,
        str_to_lower,
        str_slice,
        str_replace,
        str_split,
        str_join,
        json_skip_ws,
        json_parse_str,
        json_parse_val,
        json_escape_str,
        json_a_mapa,
        json_a_lista,
        json_ruta,
        mapa_a_json,
        lista_a_json,
        mem_mark,
        mem_used,
        mem_restore,
        print_bytes,
        print_str,
        print_i64,
        print_f64,
        print_bool,
        read_line,
        read_all,
    };

    let mut gen = Generador {
        rt,
        funciones: HashMap::new(),
        estructuras: HashMap::new(),
        globales: HashMap::new(),
        textos_estaticos: Vec::new(),
        cursor_estatico: STATIC_START,
    };

    if let Some(rl) = rt.read_line {
        gen.funciones.insert(
            "leer".to_string(),
            InfoFuncion {
                fn_idx: rl,
                retorno: Tipo::Texto,
            },
        );
    }
    if let Some(ra) = rt.read_all {
        gen.funciones.insert(
            "leer_todo".to_string(),
            InfoFuncion {
                fn_idx: ra,
                retorno: Tipo::Texto,
            },
        );
    }

    for &(_, nombre, _, idx, ref ret) in &host_imports {
        gen.funciones.insert(
            nombre.to_string(),
            InfoFuncion {
                fn_idx: idx,
                retorno: ret.clone(),
            },
        );
    }

    gen.funciones.insert(
        "json_a_mapa".to_string(),
        InfoFuncion {
            fn_idx: rt.json_a_mapa,
            retorno: Tipo::Mapa(Box::new(Tipo::Texto)),
        },
    );
    gen.funciones.insert(
        "json_a_lista".to_string(),
        InfoFuncion {
            fn_idx: rt.json_a_lista,
            retorno: Tipo::Lista(Box::new(Tipo::Texto)),
        },
    );
    gen.funciones.insert(
        "json_ruta".to_string(),
        InfoFuncion {
            fn_idx: rt.json_ruta,
            retorno: Tipo::Texto,
        },
    );
    gen.funciones.insert(
        "mapa_a_json".to_string(),
        InfoFuncion {
            fn_idx: rt.mapa_a_json,
            retorno: Tipo::Texto,
        },
    );
    gen.funciones.insert(
        "lista_a_json".to_string(),
        InfoFuncion {
            fn_idx: rt.lista_a_json,
            retorno: Tipo::Texto,
        },
    );
    gen.funciones.insert(
        "memoria_marca".to_string(),
        InfoFuncion {
            fn_idx: rt.mem_mark,
            retorno: Tipo::Entero,
        },
    );
    gen.funciones.insert(
        "memoria_usada".to_string(),
        InfoFuncion {
            fn_idx: rt.mem_used,
            retorno: Tipo::Entero,
        },
    );
    gen.funciones.insert(
        "memoria_restaurar".to_string(),
        InfoFuncion {
            fn_idx: rt.mem_restore,
            retorno: Tipo::Vacio,
        },
    );

    // Registrar definiciones de estructuras
    for s in &programa.sentencias {
        if let Sentencia::Estructura { nombre, campos, .. } = s {
            gen.estructuras.insert(
                nombre.clone(),
                campos
                    .iter()
                    .map(|c| (c.nombre.clone(), c.tipo.clone()))
                    .collect(),
            );
        }
    }

    // 2. Sección de tipos (0..18 fijos del runtime/host, 19.. funciones de usuario)
    let mut types = TypeSection::new();
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        [ValType::I32],
    ); // 0: fd_write / fd_read
    types.ty().function([], []); // 1: () -> ()
    types.ty().function([ValType::I32], [ValType::I32]); // 2: alloc / bool_to_str / list_new / map_new / map_keys
    types.ty().function([ValType::I32, ValType::I32], []); // 3: print_bytes
    types.ty().function([ValType::I32], []); // 4: print_str / print_bool
    types.ty().function([ValType::I64], [ValType::I32]); // 5: i64_to_str
    types
        .ty()
        .function([ValType::I32, ValType::I32], [ValType::I32]); // 6: str_concat / str_eq / map_has / map_del
    types.ty().function([ValType::I64], []); // 7: print_i64 / dormir
    types.ty().function([ValType::I32], [ValType::I64]); // 8: str_len / str_to_i64 / list_pop
    types.ty().function([], [ValType::I32]); // 9: read_line / argumentos
    types.ty().function([ValType::F64], [ValType::I32]); // 10: f64_to_str
    types.ty().function([ValType::I32], [ValType::F64]); // 11: str_to_f64
    types.ty().function([ValType::I32, ValType::I64], []); // 12: list_push
    types
        .ty()
        .function([ValType::I32, ValType::I64], [ValType::I64]); // 13: list_get
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I64], []); // 14: list_set
    types.ty().function([ValType::F64], []); // 15: print_f64
    types.ty().function([], [ValType::I64]); // 16: ahora_ms
    types
        .ty()
        .function([ValType::I32, ValType::I32, ValType::I64], []); // 17: map_set
    types
        .ty()
        .function([ValType::I32, ValType::I32], [ValType::I64]); // 18: map_get
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I64], [ValType::I32]); // 19: str_slice
    types
        .ty()
        .function([ValType::I32, ValType::I32, ValType::I32], [ValType::I32]); // 20: str_replace
    types.ty().function([ValType::I64], [ValType::I64]); // 21: ws_puerto / ws_aceptar
    types.ty().function([ValType::I64, ValType::I32], []); // 22: ws_enviar / ws_enviar_bytes
    types.ty().function([ValType::I64, ValType::I64], [ValType::I32]); // 23: tcp_leer
    types.ty().function([ValType::I64, ValType::I32], [ValType::I64]); // 24: tcp_escribir
    types.ty().function([ValType::I64, ValType::I64], []); // 25: tcp_timeout / tcp_puente / ws_puente_tcp
    types
        .ty()
        .function([ValType::I32, ValType::I32, ValType::I32], [ValType::I64]); // 26: tls_escuchar
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        [ValType::I32],
    ); // 27: http_enviar
    types.ty().function(
        [ValType::I32, ValType::I64, ValType::I32, ValType::I32],
        [],
    ); // 28: http_responder

    types.ty().function(
        [ValType::I64, ValType::I32, ValType::I32],
        [ValType::I64],
    ); // 29: db_ejecutar
    types.ty().function(
        [ValType::I64, ValType::I32, ValType::I32],
        [ValType::I32],
    ); // 30: db_consultar

    types
        .ty()
        .function([ValType::I32, ValType::I32], []); // 31: estado_guardar
    types
        .ty()
        .function([ValType::I32], [ValType::I32]); // 32: estado_leer / estado_existe / estado_borrar
    types
        .ty()
        .function([ValType::I64, ValType::I32, ValType::I64], []); // 33: http_servir_con
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I64], [ValType::I64]); // 34: kv_incrementar
    types
        .ty()
        .function([ValType::I32, ValType::I32, ValType::I32, ValType::I64], [ValType::I32]); // 35: kv_cas
    types
        .ty()
        .function([ValType::I64, ValType::I64, ValType::I64], []); // 36: http_cache_activar
    types
        .ty()
        .function(
            [ValType::I64, ValType::I32, ValType::I64, ValType::I32, ValType::I32, ValType::I64],
            [],
        ); // 37: http_responder_cache
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I64], []); // 38: cola_crear
    types
        .ty()
        .function([ValType::I32, ValType::I64], [ValType::I32]); // 39: cola_dlq_leer
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I32], [ValType::I64]); // 40: tarea_cada
    types
        .ty()
        .function(
            [ValType::I32, ValType::I32, ValType::I32, ValType::I64, ValType::I32],
            [ValType::I32],
        ); // 41: traza_otlp_enviar
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I64, ValType::I32],
        [ValType::I64],
    ); // 42: kernel_lanzar
    types
        .ty()
        .function([ValType::I64, ValType::I32], [ValType::I32]); // 43: kernel_responder
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I32], []); // 44: kernel_mem_otorgar
    types
        .ty()
        .function([ValType::I32], [ValType::I64]); // 45: kernel_mem_presentar
    types.ty().function([], [ValType::I32]); // 46: luxnet_mi_id
    types
        .ty()
        .function([ValType::I64, ValType::I64], [ValType::I64]); // 47: luxnet_aceptar
    types.ty().function(
        [
            ValType::I64,
            ValType::I32,
            ValType::I64,
            ValType::I32,
            ValType::I32,
            ValType::I32,
        ],
        [ValType::I32],
    ); // 48: luxnet_enviar
    types
        .ty()
        .function([ValType::I64, ValType::I64], [ValType::I32]); // 49: luxnet_recibir / recibir_respuesta
    types.ty().function(
        [
            ValType::I64,
            ValType::I64,
            ValType::I64,
            ValType::I32,
            ValType::I32,
        ],
        [ValType::I32],
    ); // 50: luxnet_responder
    types.ty().function(
        [ValType::I64, ValType::I64, ValType::I32, ValType::I32],
        [ValType::I32],
    ); // 51: luxnet_emitir
    types
        .ty()
        .function([ValType::I32, ValType::I64, ValType::I64], [ValType::I32]); // 52: luxnet_sala_unir
    types
        .ty()
        .function([ValType::I32, ValType::I64], [ValType::I32]); // 53: luxnet_sala_salir / sala_recibir
    types
        .ty()
        .function([ValType::I32, ValType::I32, ValType::I32], [ValType::I64]); // 54: luxnet_sala_difundir
    types.ty().function([ValType::I32], [ValType::I32]); // 55: puente_disponible / puente_detener
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I32, ValType::I64],
        [ValType::I32],
    ); // 56: puente_ejecutar / puente_llamar
    types
        .ty()
        .function([ValType::I32, ValType::I32], [ValType::I32]); // 57: docker_listar / docker_detener
    types
        .ty()
        .function([ValType::I32, ValType::I32, ValType::I64], [ValType::I32]); // 58: docker_logs
    types.ty().function(
        [
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I64,
        ],
        [ValType::I32],
    ); // 59: docker_ejecutar
    types.ty().function(
        [ValType::I32, ValType::I32, ValType::I32, ValType::I32],
        [ValType::I64],
    ); // 60: puente_lanzar_politica
    types.ty().function(
        [
            ValType::I64,
            ValType::I32,
            ValType::I32,
            ValType::I64,
            ValType::I32,
        ],
        [ValType::I32],
    ); // 61: mqtt_publicar_opciones
    types
        .ty()
        .function([ValType::I64, ValType::I32, ValType::I64], [ValType::I32]); // 62: mqtt_suscribir
    types
        .ty()
        .function([ValType::I64, ValType::I32], [ValType::I32]); // 63: mqtt_desuscribir
    types.ty().function(
        [
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I32,
            ValType::I32,
        ],
        [ValType::I64],
    ); // 64: mqtt_conectar_opciones

    let base_tipos_usuario = types.len();
    let mut defs_usuario = Vec::new();
    for s in &programa.sentencias {
        if let Sentencia::Funcion {
            nombre,
            parametros,
            tipo_retorno,
            cuerpo,
            ..
        } = s
        {
            let params_wasm: Vec<ValType> = parametros.iter().map(|p| valtype(&p.tipo)).collect();
            let ret = tipo_retorno.clone().unwrap_or(Tipo::Vacio);
            let res_wasm: Vec<ValType> = match &ret {
                Tipo::Vacio => vec![],
                t => vec![valtype(t)],
            };
            types.ty().function(params_wasm, res_wasm);

            gen.funciones.insert(
                nombre.clone(),
                InfoFuncion {
                    fn_idx: siguiente_fn,
                    retorno: ret.clone(),
                },
            );
            defs_usuario.push((
                nombre.clone(),
                siguiente_fn,
                parametros.clone(),
                ret,
                cuerpo.clone(),
            ));
            siguiente_fn += 1;
        }
    }

    let fn_start_idx = siguiente_fn;

    // 3. Compilar cuerpo principal (_start)
    let mut ctx_start = ContextoFn::nuevo(true, 0, Tipo::Vacio);
    for s in &programa.sentencias {
        if !matches!(
            s,
            Sentencia::Funcion { .. }
                | Sentencia::Pide { .. }
                | Sentencia::Estructura { .. }
                | Sentencia::Importar { .. }
        ) {
            gen.emitir_sentencia(s, &mut ctx_start);
        }
    }

    // 4. Compilar funciones de usuario
    let mut funciones_compiladas = Vec::new();
    for (_, _, params, ret, cuerpo) in &defs_usuario {
        let mut ctx = ContextoFn::nuevo(false, params.len() as u32, ret.clone());
        for (i, p) in params.iter().enumerate() {
            ctx.ambitos[0].insert(
                p.nombre.clone(),
                (Ubicacion::Local(i as u32), p.tipo.clone()),
            );
        }
        for s in cuerpo {
            gen.emitir_sentencia(s, &mut ctx);
        }
        match ret {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Const(0)),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Const(0.0_f64)),
            Tipo::Booleano => ctx.instrs.push(Instruction::I32Const(0)),
            Tipo::Texto | Tipo::Bytes => ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR)),
            Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {
                ctx.instrs.push(Instruction::I32Const(0))
            }
            Tipo::Vacio => {}
        }
        ctx.instrs.push(Instruction::End);

        let mut f = Function::new(ctx.locales_extra);
        for instr in &ctx.instrs {
            f.instruction(instr);
        }
        funciones_compiladas.push(f);
    }

    // 5. Armar _start con inicialización de memoria estática + heap_ptr
    let heap_inicio = (gen.cursor_estatico + 7) & !7;
    let mut f_start = Function::new(ctx_start.locales_extra);
    gen.emitir_init_memoria(&mut f_start, heap_inicio);
    for instr in &ctx_start.instrs {
        f_start.instruction(instr);
    }
    f_start.instruction(&Instruction::End);

    // 6. Ensamblar módulo WASM
    let mut module = Module::new();
    module.section(&types);

    if caps.consola || caps.teclado || caps.usa_host_lux() {
        let mut imports = ImportSection::new();
        if caps.consola {
            imports.import(
                "wasi_snapshot_preview1",
                "fd_write",
                EntityType::Function(0),
            );
        }
        if caps.teclado {
            imports.import("wasi_snapshot_preview1", "fd_read", EntityType::Function(0));
        }
        for &(modulo, nombre, ty, _, _) in &host_imports {
            imports.import(modulo, nombre, EntityType::Function(ty));
        }
        module.section(&imports);
    }

    let mut funcs = FunctionSection::new();
    funcs.function(2); // alloc
    funcs.function(5); // i64_to_str
    funcs.function(10); // f64_to_str
    funcs.function(2); // bool_to_str
    funcs.function(6); // str_concat
    funcs.function(6); // str_eq
    funcs.function(8); // str_len
    funcs.function(8); // str_to_i64
    funcs.function(11); // str_to_f64
    funcs.function(2); // list_new
    funcs.function(12); // list_push
    funcs.function(8); // list_pop
    funcs.function(13); // list_get
    funcs.function(14); // list_set
    funcs.function(2); // map_new
    funcs.function(17); // map_set
    funcs.function(18); // map_get
    funcs.function(6); // map_has
    funcs.function(6); // map_del
    funcs.function(2); // map_keys
    funcs.function(5); // bytes_new
    funcs.function(2); // bytes_clone
    funcs.function(2); // bytes_from_list
    funcs.function(13); // bytes_get
    funcs.function(14); // bytes_set
    funcs.function(6); // str_contains
    funcs.function(6); // str_starts_with
    funcs.function(6); // str_ends_with
    funcs.function(2); // str_trim
    funcs.function(2); // str_to_upper
    funcs.function(2); // str_to_lower
    funcs.function(19); // str_slice
    funcs.function(20); // str_replace
    funcs.function(6); // str_split
    funcs.function(6); // str_join
    funcs.function(6); // json_skip_ws
    funcs.function(18); // json_parse_str
    funcs.function(18); // json_parse_val
    funcs.function(2); // json_escape_str
    funcs.function(2); // json_a_mapa
    funcs.function(2); // json_a_lista
    funcs.function(6); // json_ruta
    funcs.function(2); // mapa_a_json
    funcs.function(2); // lista_a_json
    funcs.function(16); // mem_mark
    funcs.function(16); // mem_used
    funcs.function(7); // mem_restore
    if caps.consola {
        funcs.function(3); // print_bytes
        funcs.function(4); // print_str
        funcs.function(7); // print_i64
        funcs.function(15); // print_f64
        funcs.function(4); // print_bool
    }
    if caps.teclado {
        funcs.function(9); // read_line
        funcs.function(9); // read_all
    }
    for (i, _) in defs_usuario.iter().enumerate() {
        funcs.function(base_tipos_usuario + i as u32);
    }
    funcs.function(1); // _start
    module.section(&funcs);

    let mut memory = MemorySection::new();
    memory.memory(MemoryType {
        minimum: 16,
        maximum: None,
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    module.section(&memory);

    let mut exports = ExportSection::new();
    exports.export("memory", ExportKind::Memory, 0);
    exports.export("_start", ExportKind::Func, fn_start_idx);
    if caps.usa_host_lux() {
        exports.export("__lux_alloc", ExportKind::Func, rt.alloc);
        exports.export("__lux_list_new", ExportKind::Func, rt.list_new);
        exports.export("__lux_list_push", ExportKind::Func, rt.list_push);
        exports.export("__lux_map_new", ExportKind::Func, rt.map_new);
        exports.export("__lux_map_set", ExportKind::Func, rt.map_set);
    }
    for (nombre, idx, _, _, _) in &defs_usuario {
        exports.export(nombre, ExportKind::Func, *idx);
    }
    module.section(&exports);

    let mut code = CodeSection::new();
    code.function(&runtime::runtime_alloc());
    code.function(&runtime::runtime_i64_to_str(rt.alloc));
    code.function(&runtime::runtime_f64_to_str(rt.alloc, rt.i64_to_str));
    code.function(&runtime::runtime_bool_to_str());
    code.function(&runtime::runtime_str_concat(rt.alloc));
    code.function(&runtime::runtime_str_eq());
    code.function(&runtime::runtime_str_len());
    code.function(&runtime::runtime_str_to_i64());
    code.function(&runtime::runtime_str_to_f64());
    code.function(&runtime::runtime_list_new(rt.alloc));
    code.function(&runtime::runtime_list_push(rt.alloc));
    code.function(&runtime::runtime_list_pop());
    code.function(&runtime::runtime_list_get());
    code.function(&runtime::runtime_list_set());
    code.function(&runtime::runtime_map_new(rt.alloc));
    code.function(&runtime::runtime_map_set(rt.alloc, rt.str_eq));
    code.function(&runtime::runtime_map_get(rt.str_eq));
    code.function(&runtime::runtime_map_has(rt.str_eq));
    code.function(&runtime::runtime_map_del(rt.str_eq));
    code.function(&runtime::runtime_map_keys(rt.list_new, rt.list_push));
    code.function(&runtime::runtime_bytes_new(rt.alloc));
    code.function(&runtime::runtime_bytes_clone(rt.alloc));
    code.function(&runtime::runtime_bytes_from_list(rt.alloc));
    code.function(&runtime::runtime_bytes_get());
    code.function(&runtime::runtime_bytes_set());
    code.function(&runtime_texto::runtime_str_contains());
    code.function(&runtime_texto::runtime_str_starts_with());
    code.function(&runtime_texto::runtime_str_ends_with());
    code.function(&runtime_texto::runtime_str_trim(rt.alloc));
    code.function(&runtime_texto::runtime_str_to_upper(rt.alloc));
    code.function(&runtime_texto::runtime_str_to_lower(rt.alloc));
    code.function(&runtime_texto::runtime_str_slice(rt.alloc));
    code.function(&runtime_texto::runtime_str_replace(rt.alloc));
    code.function(&runtime_texto::runtime_str_split(
        rt.alloc,
        rt.list_new,
        rt.list_push,
    ));
    code.function(&runtime_texto::runtime_str_join(rt.alloc, rt.list_get));
    code.function(&runtime_json::runtime_json_skip_ws());
    code.function(&runtime_json::runtime_json_parse_str(rt.alloc));
    code.function(&runtime_json::runtime_json_parse_val(
        rt.alloc,
        rt.json_skip_ws,
        rt.json_parse_str,
    ));
    code.function(&runtime_json::runtime_json_escape_str(rt.alloc));
    code.function(&runtime_json::runtime_json_to_map(
        rt.alloc,
        rt.map_new,
        rt.map_set,
        rt.json_skip_ws,
        rt.json_parse_str,
        rt.json_parse_val,
    ));
    code.function(&runtime_json::runtime_json_to_list(
        rt.alloc,
        rt.list_new,
        rt.list_push,
        rt.json_skip_ws,
        rt.json_parse_val,
    ));
    code.function(&runtime_json::runtime_json_path(
        rt.alloc,
        rt.json_skip_ws,
        rt.json_a_mapa,
        rt.json_a_lista,
        rt.map_has,
        rt.map_get,
        rt.list_get,
        rt.str_to_i64,
    ));
    code.function(&runtime_json::runtime_map_to_json(
        rt.alloc,
        rt.map_keys,
        rt.map_get,
        rt.list_new,
        rt.list_push,
        rt.list_get,
        rt.str_concat,
        rt.str_join,
        rt.json_escape_str,
    ));
    code.function(&runtime_json::runtime_list_to_json(
        rt.alloc,
        rt.list_new,
        rt.list_push,
        rt.list_get,
        rt.str_concat,
        rt.str_join,
        rt.json_escape_str,
    ));
    code.function(&runtime::runtime_mem_mark());
    code.function(&runtime::runtime_mem_used());
    code.function(&runtime::runtime_mem_restore(rt.alloc));
    if let (Some(fd_w), Some(pb), Some(ps)) = (rt.fd_write, rt.print_bytes, rt.print_str) {
        code.function(&runtime::runtime_print_bytes(fd_w));
        code.function(&runtime::runtime_print_str(pb));
        code.function(&runtime::runtime_print_i64(rt.i64_to_str, ps));
        code.function(&runtime::runtime_print_f64(rt.f64_to_str, ps));
        code.function(&runtime::runtime_print_bool(rt.bool_to_str, ps));
    }
    if let Some(fd_r) = rt.fd_read {
        code.function(&runtime::runtime_read_line(rt.alloc, fd_r));
        code.function(&runtime::runtime_read_all(rt.alloc, fd_r));
    }
    for f in &funciones_compiladas {
        code.function(f);
    }
    code.function(&f_start);
    module.section(&code);

    // Sección auditable "lux.permisos" incrustada en el binario WASM
    let metadata = caps.serializar_permisos();
    module.section(&CustomSection {
        name: Cow::Borrowed("lux.permisos"),
        data: Cow::Borrowed(metadata.as_bytes()),
    });
    module.section(&CustomSection {
        name: Cow::Borrowed("lux.firma"),
        data: Cow::Borrowed("CARC3LT".as_bytes()),
    });

    Ok(module.finish())
}

struct Generador {
    rt: IndicesRuntime,
    funciones: HashMap<String, InfoFuncion>,
    estructuras: HashMap<String, Vec<(String, Tipo)>>,
    globales: HashMap<String, (u32, Tipo)>,
    textos_estaticos: Vec<(u32, String)>,
    cursor_estatico: u32,
}

impl Generador {
    fn reservar_global(&mut self) -> u32 {
        self.cursor_estatico = (self.cursor_estatico + 7) & !7;
        let addr = self.cursor_estatico;
        self.cursor_estatico += 8;
        addr
    }

    fn registrar_texto(&mut self, s: &str) -> u32 {
        for (addr, existente) in &self.textos_estaticos {
            if existente == s {
                return *addr;
            }
        }
        self.cursor_estatico = (self.cursor_estatico + 3) & !3;
        let addr = self.cursor_estatico;
        self.cursor_estatico += 4 + s.len() as u32;
        self.textos_estaticos.push((addr, s.to_string()));
        addr
    }

    fn campo_info(&self, estructura: &str, campo: &str) -> (u64, Tipo) {
        let def = self.estructuras.get(estructura).unwrap();
        let (idx, (_, tipo)) = def
            .iter()
            .enumerate()
            .find(|(_, (n, _))| n == campo)
            .unwrap();
        ((idx * 8) as u64, tipo.clone())
    }

    fn buscar_variable(&self, nombre: &str, ctx: &ContextoFn) -> (Ubicacion, Tipo) {
        if let Some(local) = ctx.buscar_local(nombre) {
            return local;
        }
        let (addr, tipo) = self.globales.get(nombre).unwrap();
        (Ubicacion::Global(*addr), tipo.clone())
    }

    fn inferir_tipo(&self, expr: &Expr, ctx: &ContextoFn) -> Tipo {
        match expr {
            Expr::Entero(_, _) => Tipo::Entero,
            Expr::Decimal(_, _) => Tipo::Decimal,
            Expr::Booleano(_, _) => Tipo::Booleano,
            Expr::Texto(_, _) | Expr::TextoInterpolado(_, _) => Tipo::Texto,
            Expr::Variable(n, _) => self.buscar_variable(n, ctx).1,
            Expr::Lista(elems, _) => {
                if let Some(primero) = elems.first() {
                    Tipo::Lista(Box::new(self.inferir_tipo(primero, ctx)))
                } else {
                    Tipo::Lista(Box::new(Tipo::Entero))
                }
            }
            Expr::Mapa(pares, _) => {
                if let Some((_, val)) = pares.first() {
                    Tipo::Mapa(Box::new(self.inferir_tipo(val, ctx)))
                } else {
                    Tipo::Mapa(Box::new(Tipo::Entero))
                }
            }
            Expr::CrearEstructura { nombre, .. } => Tipo::Estructura(nombre.clone()),
            Expr::Indice { objetivo, .. } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Lista(interno) | Tipo::Mapa(interno) => *interno,
                _ => Tipo::Entero,
            },
            Expr::Campo {
                objetivo, campo, ..
            } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Estructura(nom) => self.campo_info(&nom, campo).1,
                _ => Tipo::Entero,
            },
            Expr::Unaria { op, expr, .. } => match op {
                OpUnario::Negar => self.inferir_tipo(expr, ctx),
                OpUnario::BitNo => Tipo::Entero,
                OpUnario::No => Tipo::Booleano,
            },
            Expr::Binaria { izq, op, der, .. } => {
                let ti = self.inferir_tipo(izq, ctx);
                let td = self.inferir_tipo(der, ctx);
                match op {
                    OpBinario::Suma => {
                        if ti == Tipo::Texto || td == Tipo::Texto {
                            Tipo::Texto
                        } else if ti == Tipo::Bytes && td == Tipo::Bytes {
                            Tipo::Bytes
                        } else if ti == Tipo::Decimal || td == Tipo::Decimal {
                            Tipo::Decimal
                        } else {
                            Tipo::Entero
                        }
                    }
                    OpBinario::Resta | OpBinario::Mult | OpBinario::Div => {
                        if ti == Tipo::Decimal || td == Tipo::Decimal {
                            Tipo::Decimal
                        } else {
                            Tipo::Entero
                        }
                    }
                    OpBinario::Mod
                    | OpBinario::BitY
                    | OpBinario::BitO
                    | OpBinario::BitXor
                    | OpBinario::DespIzq
                    | OpBinario::DespDer => Tipo::Entero,
                    _ => Tipo::Booleano,
                }
            }
            Expr::Llamada {
                nombre, argumentos, ..
            } => match nombre.as_str() {
                "longitud" | "a_entero" => Tipo::Entero,
                "a_decimal" => Tipo::Decimal,
                "a_texto" | "recortar" | "a_mayusculas" | "a_minusculas" | "subcadena"
                | "reemplazar" | "unir" => Tipo::Texto,
                "a_bytes" | "crear_bytes" => Tipo::Bytes,
                "contiene" | "eliminar" | "contiene_texto" | "empieza_con" | "termina_con" => {
                    Tipo::Booleano
                }
                "claves" | "dividir" => Tipo::Lista(Box::new(Tipo::Texto)),
                "agregar" | "afirmar" | "afirmar_igual" | "red_filtrar_con" | "http_servir_con" | "red_enrutar_con" | "cola_consumir_con" => Tipo::Vacio,
                    "tarea_cada" => Tipo::Entero,
                "sacar" => match self.inferir_tipo(&argumentos[0], ctx) {
                    Tipo::Lista(t) => *t,
                    _ => Tipo::Entero,
                },
                _ => self.funciones.get(nombre).unwrap().retorno.clone(),
            },
        }
    }

    fn emitir_sentencia(&mut self, s: &Sentencia, ctx: &mut ContextoFn) {
        match s {
            Sentencia::Pide { .. }
            | Sentencia::Funcion { .. }
            | Sentencia::Importar { .. }
            | Sentencia::Estructura { .. } => {}
            Sentencia::Declaracion {
                nombre,
                tipo,
                valor,
                ..
            } => {
                let tipo_final = tipo
                    .clone()
                    .unwrap_or_else(|| self.inferir_tipo(valor, ctx));
                if ctx.es_global && ctx.ambitos.len() == 1 {
                    let addr = self.reservar_global();
                    self.globales
                        .insert(nombre.clone(), (addr, tipo_final.clone()));
                    ctx.ambitos[0].insert(
                        nombre.clone(),
                        (Ubicacion::Global(addr), tipo_final.clone()),
                    );
                    self.emitir_guardar_global(addr, &tipo_final, valor, ctx);
                } else {
                    let idx = ctx.alloc_local(valtype(&tipo_final));
                    self.emitir_expr(valor, ctx);
                    ctx.instrs.push(Instruction::LocalSet(idx));
                    ctx.ambitos
                        .last_mut()
                        .unwrap()
                        .insert(nombre.clone(), (Ubicacion::Local(idx), tipo_final));
                }
            }
            Sentencia::Asignacion { nombre, valor, .. } => {
                let (ubic, tipo) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => {
                        self.emitir_expr(valor, ctx);
                        ctx.instrs.push(Instruction::LocalSet(idx));
                    }
                    Ubicacion::Global(addr) => {
                        self.emitir_guardar_global(addr, &tipo, valor, ctx);
                    }
                }
            }
            Sentencia::AsignacionAcceso {
                nombre,
                accesos,
                valor,
                ..
            } => {
                let (ubic, mut tipo_actual) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => ctx.instrs.push(Instruction::LocalGet(idx)),
                    Ubicacion::Global(addr) => {
                        ctx.instrs.push(Instruction::I32Const(addr as i32));
                        ctx.instrs.push(Instruction::I32Load(mem(2)));
                    }
                }
                for acc in &accesos[..accesos.len() - 1] {
                    match acc {
                        Acceso::Indice(idx_expr, _) => match tipo_actual {
                            Tipo::Lista(interno) => {
                                self.emitir_expr(idx_expr, ctx);
                                ctx.instrs.push(Instruction::Call(self.rt.list_get));
                                ctx.instrs.push(Instruction::I32WrapI64);
                                tipo_actual = *interno;
                            }
                            Tipo::Mapa(interno) => {
                                self.emitir_expr(idx_expr, ctx);
                                ctx.instrs.push(Instruction::Call(self.rt.map_get));
                                ctx.instrs.push(Instruction::I32WrapI64);
                                tipo_actual = *interno;
                            }
                            _ => unreachable!(),
                        },
                        Acceso::Campo(campo, _) => {
                            if let Tipo::Estructura(nom) = tipo_actual {
                                let (off, c_tipo) = self.campo_info(&nom, campo);
                                ctx.instrs.push(Instruction::I32Load(mem_off(off, 2)));
                                tipo_actual = c_tipo;
                            } else {
                                unreachable!();
                            }
                        }
                    }
                }

                match accesos.last().unwrap() {
                    Acceso::Indice(idx_expr, _) => match tipo_actual {
                        Tipo::Lista(interno) => {
                            self.emitir_expr(idx_expr, ctx);
                            self.emitir_expr(valor, ctx);
                            self.emitir_empacar_i64(&interno, ctx);
                            ctx.instrs.push(Instruction::Call(self.rt.list_set));
                        }
                        Tipo::Mapa(interno) => {
                            self.emitir_expr(idx_expr, ctx);
                            self.emitir_expr(valor, ctx);
                            self.emitir_empacar_i64(&interno, ctx);
                            ctx.instrs.push(Instruction::Call(self.rt.map_set));
                        }
                        Tipo::Bytes => {
                            self.emitir_expr(idx_expr, ctx);
                            self.emitir_expr(valor, ctx);
                            ctx.instrs.push(Instruction::Call(self.rt.bytes_set));
                        }
                        _ => unreachable!(),
                    },
                    Acceso::Campo(campo, _) => {
                        if let Tipo::Estructura(nom) = tipo_actual {
                            let (off, c_tipo) = self.campo_info(&nom, campo);
                            self.emitir_expr(valor, ctx);
                            self.emitir_store_campo(off, &c_tipo, ctx);
                        } else {
                            unreachable!();
                        }
                    }
                }
            }
            Sentencia::Muestra { valor, .. } => {
                let tipo = self.inferir_tipo(valor, ctx);
                self.emitir_expr(valor, ctx);
                match tipo {
                    Tipo::Entero => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_i64.unwrap())),
                    Tipo::Decimal => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_f64.unwrap())),
                    Tipo::Booleano => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_bool.unwrap())),
                    Tipo::Texto => ctx
                        .instrs
                        .push(Instruction::Call(self.rt.print_str.unwrap())),
                    Tipo::Vacio
                    | Tipo::Lista(_)
                    | Tipo::Mapa(_)
                    | Tipo::Estructura(_)
                    | Tipo::Bytes => {}
                }
            }
            Sentencia::Si {
                condicion,
                bloque_si,
                ramas_sino_si,
                bloque_sino,
                ..
            } => {
                self.emitir_si(
                    condicion,
                    bloque_si,
                    ramas_sino_si,
                    bloque_sino.as_deref(),
                    ctx,
                );
            }
            Sentencia::Coincidir {
                valor,
                ramas,
                defecto,
                ..
            } => {
                let tv = self.inferir_tipo(valor, ctx);
                let vt = match tv {
                    Tipo::Entero => ValType::I64,
                    Tipo::Decimal => ValType::F64,
                    _ => ValType::I32,
                };
                let tmp_local = ctx.alloc_local(vt);
                self.emitir_expr(valor, ctx);
                ctx.instrs.push(Instruction::LocalSet(tmp_local));
                self.emitir_coincidir_ramas(
                    tmp_local,
                    &tv,
                    ramas,
                    defecto.as_deref(),
                    ctx,
                );
            }
            Sentencia::Mientras {
                condicion, cuerpo, ..
            } => {
                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_romper = ctx.profundidad_bloques;

                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_continuar = ctx.profundidad_bloques;

                ctx.pila_bucles.push((d_romper, d_continuar));

                self.emitir_expr(condicion, ctx);
                ctx.instrs.push(Instruction::I32Eqz);
                ctx.instrs.push(Instruction::BrIf(1));

                ctx.ambitos.push(HashMap::new());
                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }
                ctx.ambitos.pop();

                ctx.instrs.push(Instruction::Br(0));

                ctx.pila_bucles.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::ParaRango {
                variable,
                inicio,
                fin,
                cuerpo,
                ..
            } => {
                let var_idx = ctx.alloc_local(ValType::I64);
                let fin_idx = ctx.alloc_local(ValType::I64);

                self.emitir_expr(inicio, ctx);
                ctx.instrs.push(Instruction::LocalSet(var_idx));
                self.emitir_expr(fin, ctx);
                ctx.instrs.push(Instruction::LocalSet(fin_idx));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_romper = ctx.profundidad_bloques;

                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;

                ctx.instrs.push(Instruction::LocalGet(var_idx));
                ctx.instrs.push(Instruction::LocalGet(fin_idx));
                ctx.instrs.push(Instruction::I64GeS);
                ctx.instrs.push(Instruction::BrIf(1));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_continuar = ctx.profundidad_bloques;

                ctx.pila_bucles.push((d_romper, d_continuar));
                ctx.ambitos.push(HashMap::new());
                ctx.ambitos
                    .last_mut()
                    .unwrap()
                    .insert(variable.clone(), (Ubicacion::Local(var_idx), Tipo::Entero));

                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }

                ctx.ambitos.pop();
                ctx.pila_bucles.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);

                ctx.instrs.push(Instruction::LocalGet(var_idx));
                ctx.instrs.push(Instruction::I64Const(1));
                ctx.instrs.push(Instruction::I64Add);
                ctx.instrs.push(Instruction::LocalSet(var_idx));
                ctx.instrs.push(Instruction::Br(0));

                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::ParaLista {
                variable,
                iterable,
                cuerpo,
                ..
            } => {
                let (tipo_elem, modo_it) = match self.inferir_tipo(iterable, ctx) {
                    Tipo::Lista(t) => (*t, 0u8),
                    Tipo::Mapa(_) => (Tipo::Texto, 1u8),
                    Tipo::Bytes => (Tipo::Entero, 2u8),
                    _ => unreachable!(),
                };
                let lista_idx = ctx.alloc_local(ValType::I32);
                let len_idx = ctx.alloc_local(ValType::I64);
                let i_idx = ctx.alloc_local(ValType::I64);
                let elem_idx = ctx.alloc_local(valtype(&tipo_elem));

                self.emitir_expr(iterable, ctx);
                if modo_it == 1 {
                    ctx.instrs.push(Instruction::Call(self.rt.map_keys));
                }
                ctx.instrs.push(Instruction::LocalTee(lista_idx));
                ctx.instrs.push(Instruction::Call(self.rt.str_len));
                ctx.instrs.push(Instruction::LocalSet(len_idx));
                ctx.instrs.push(Instruction::I64Const(0));
                ctx.instrs.push(Instruction::LocalSet(i_idx));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_romper = ctx.profundidad_bloques;

                ctx.instrs.push(Instruction::Loop(BlockType::Empty));
                ctx.profundidad_bloques += 1;

                ctx.instrs.push(Instruction::LocalGet(i_idx));
                ctx.instrs.push(Instruction::LocalGet(len_idx));
                ctx.instrs.push(Instruction::I64GeS);
                ctx.instrs.push(Instruction::BrIf(1));

                ctx.instrs.push(Instruction::LocalGet(lista_idx));
                ctx.instrs.push(Instruction::LocalGet(i_idx));
                if modo_it == 2 {
                    ctx.instrs.push(Instruction::Call(self.rt.bytes_get));
                } else {
                    ctx.instrs.push(Instruction::Call(self.rt.list_get));
                    self.emitir_desempacar_i64(&tipo_elem, ctx);
                }
                ctx.instrs.push(Instruction::LocalSet(elem_idx));

                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_continuar = ctx.profundidad_bloques;

                ctx.pila_bucles.push((d_romper, d_continuar));
                ctx.ambitos.push(HashMap::new());
                ctx.ambitos
                    .last_mut()
                    .unwrap()
                    .insert(variable.clone(), (Ubicacion::Local(elem_idx), tipo_elem));

                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }

                ctx.ambitos.pop();
                ctx.pila_bucles.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);

                ctx.instrs.push(Instruction::LocalGet(i_idx));
                ctx.instrs.push(Instruction::I64Const(1));
                ctx.instrs.push(Instruction::I64Add);
                ctx.instrs.push(Instruction::LocalSet(i_idx));
                ctx.instrs.push(Instruction::Br(0));
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::Romper { .. } => {
                let (d_romper, _) = *ctx.pila_bucles.last().unwrap();
                let salto = ctx.profundidad_bloques - d_romper;
                ctx.instrs.push(Instruction::Br(salto));
            }
            Sentencia::Intentar {
                cuerpo,
                variable_error,
                capturar,
                ..
            } => {
                ctx.instrs.push(Instruction::Block(BlockType::Empty));
                ctx.profundidad_bloques += 1;
                let d_try = ctx.profundidad_bloques;
                ctx.pila_intentar.push(d_try);

                ctx.ambitos.push(HashMap::new());
                for instr in cuerpo {
                    self.emitir_sentencia(instr, ctx);
                }
                ctx.ambitos.pop();

                ctx.pila_intentar.pop();
                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);

                // Si hubo error lanzado, ejecutar bloque capturar
                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                ctx.instrs.push(Instruction::I32Load(mem(2)));
                ctx.instrs.push(Instruction::If(BlockType::Empty));
                ctx.profundidad_bloques += 1;

                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                ctx.instrs.push(Instruction::I32Const(0));
                ctx.instrs.push(Instruction::I32Store(mem(2)));

                let err_idx = ctx.alloc_local(ValType::I32);
                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                ctx.instrs.push(Instruction::I32Load(mem(2)));
                ctx.instrs.push(Instruction::LocalSet(err_idx));

                ctx.ambitos.push(HashMap::new());
                ctx.ambitos.last_mut().unwrap().insert(
                    variable_error.clone(),
                    (Ubicacion::Local(err_idx), Tipo::Texto),
                );
                for instr in capturar {
                    self.emitir_sentencia(instr, ctx);
                }
                ctx.ambitos.pop();

                ctx.profundidad_bloques -= 1;
                ctx.instrs.push(Instruction::End);
            }
            Sentencia::Lanzar { mensaje, .. } => {
                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                self.emitir_expr(mensaje, ctx);
                ctx.instrs.push(Instruction::I32Store(mem(2)));

                ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                ctx.instrs.push(Instruction::I32Const(1));
                ctx.instrs.push(Instruction::I32Store(mem(2)));

                self.emitir_propagar_error(ctx);
            }
            Sentencia::Continuar { .. } => {
                let (_, d_continuar) = *ctx.pila_bucles.last().unwrap();
                let salto = ctx.profundidad_bloques - d_continuar;
                ctx.instrs.push(Instruction::Br(salto));
            }
            Sentencia::Retorna { valor, .. } => {
                if let Some(expr) = valor {
                    self.emitir_expr(expr, ctx);
                }
                ctx.instrs.push(Instruction::Return);
            }
            Sentencia::Expresion { expr, .. } => {
                let tipo = self.inferir_tipo(expr, ctx);
                self.emitir_expr(expr, ctx);
                if tipo != Tipo::Vacio {
                    ctx.instrs.push(Instruction::Drop);
                }
            }
        }
    }

    fn emitir_si(
        &mut self,
        condicion: &Expr,
        bloque_si: &[Sentencia],
        ramas_sino_si: &[(Expr, Vec<Sentencia>)],
        bloque_sino: Option<&[Sentencia]>,
        ctx: &mut ContextoFn,
    ) {
        self.emitir_expr(condicion, ctx);
        ctx.instrs.push(Instruction::If(BlockType::Empty));
        ctx.profundidad_bloques += 1;

        ctx.ambitos.push(HashMap::new());
        for s in bloque_si {
            self.emitir_sentencia(s, ctx);
        }
        ctx.ambitos.pop();

        if let Some(((sig_cond, sig_bloque), resto)) = ramas_sino_si.split_first() {
            ctx.instrs.push(Instruction::Else);
            self.emitir_si(sig_cond, sig_bloque, resto, bloque_sino, ctx);
        } else if let Some(sino) = bloque_sino {
            ctx.instrs.push(Instruction::Else);
            ctx.ambitos.push(HashMap::new());
            for s in sino {
                self.emitir_sentencia(s, ctx);
            }
            ctx.ambitos.pop();
        }

        ctx.profundidad_bloques -= 1;
        ctx.instrs.push(Instruction::End);
    }
    fn emitir_igualdad_patron(
        &mut self,
        tmp_local: u32,
        tv: &Tipo,
        patron: &Expr,
        ctx: &mut ContextoFn,
    ) {
        let tp = self.inferir_tipo(patron, ctx);
        if *tv == Tipo::Decimal || tp == Tipo::Decimal {
            ctx.instrs.push(Instruction::LocalGet(tmp_local));
            if *tv == Tipo::Entero {
                ctx.instrs.push(Instruction::F64ConvertI64S);
            }
            self.emitir_como_decimal(patron, ctx);
            ctx.instrs.push(Instruction::F64Eq);
        } else {
            ctx.instrs.push(Instruction::LocalGet(tmp_local));
            self.emitir_expr(patron, ctx);
            match tv {
                Tipo::Entero => ctx.instrs.push(Instruction::I64Eq),
                Tipo::Booleano => ctx.instrs.push(Instruction::I32Eq),
                Tipo::Texto | Tipo::Bytes => {
                    ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                }
                _ => {}
            }
        }
    }

    fn emitir_coincidir_ramas(
        &mut self,
        tmp_local: u32,
        tv: &Tipo,
        ramas: &[(Vec<Expr>, Vec<Sentencia>)],
        defecto: Option<&[Sentencia]>,
        ctx: &mut ContextoFn,
    ) {
        let Some(((patrones, cuerpo), resto)) = ramas.split_first() else {
            if let Some(def) = defecto {
                ctx.ambitos.push(HashMap::new());
                for s in def {
                    self.emitir_sentencia(s, ctx);
                }
                ctx.ambitos.pop();
            }
            return;
        };

        // Evaluar patrones con cortocircuito: p0 || p1 || ...
        let mut ifs_cortocircuito = 0usize;
        for (i, pat) in patrones.iter().enumerate() {
            self.emitir_igualdad_patron(tmp_local, tv, pat, ctx);
            if i + 1 < patrones.len() {
                ctx.instrs.push(Instruction::If(BlockType::Result(ValType::I32)));
                ctx.profundidad_bloques += 1;
                ctx.instrs.push(Instruction::I32Const(1));
                ctx.instrs.push(Instruction::Else);
                ifs_cortocircuito += 1;
            }
        }
        for _ in 0..ifs_cortocircuito {
            ctx.profundidad_bloques -= 1;
            ctx.instrs.push(Instruction::End);
        }

        ctx.instrs.push(Instruction::If(BlockType::Empty));
        ctx.profundidad_bloques += 1;

        ctx.ambitos.push(HashMap::new());
        for s in cuerpo {
            self.emitir_sentencia(s, ctx);
        }
        ctx.ambitos.pop();

        if !resto.is_empty() || defecto.is_some() {
            ctx.instrs.push(Instruction::Else);
            self.emitir_coincidir_ramas(tmp_local, tv, resto, defecto, ctx);
        }

        ctx.profundidad_bloques -= 1;
        ctx.instrs.push(Instruction::End);
    }

    fn emitir_propagar_error(&self, ctx: &mut ContextoFn) {
        if let Some(&d_try) = ctx.pila_intentar.last() {
            let salto = ctx.profundidad_bloques - d_try;
            ctx.instrs.push(Instruction::Br(salto));
        } else if ctx.es_global {
            ctx.instrs.push(Instruction::Unreachable);
        } else {
            match &ctx.retorno_fn {
                Tipo::Entero => ctx.instrs.push(Instruction::I64Const(0)),
                Tipo::Decimal => ctx.instrs.push(Instruction::F64Const(0.0_f64)),
                Tipo::Booleano => ctx.instrs.push(Instruction::I32Const(0)),
                Tipo::Texto | Tipo::Bytes => ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR)),
                Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {
                    ctx.instrs.push(Instruction::I32Const(0))
                }
                Tipo::Vacio => {}
            }
            ctx.instrs.push(Instruction::Return);
        }
    }
    fn emitir_store_campo(&self, off: u64, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Store(mem_off(off, 3))),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Store(mem_off(off, 3))),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Store(mem_off(off, 2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_load_campo(&self, off: u64, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Load(mem_off(off, 3))),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Load(mem_off(off, 3))),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Load(mem_off(off, 2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_guardar_global(
        &mut self,
        addr: u32,
        tipo: &Tipo,
        valor: &Expr,
        ctx: &mut ContextoFn,
    ) {
        ctx.instrs.push(Instruction::I32Const(addr as i32));
        self.emitir_expr(valor, ctx);
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::I64Store(mem(3))),
            Tipo::Decimal => ctx.instrs.push(Instruction::F64Store(mem(3))),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Store(mem(2))),
            Tipo::Vacio => {}
        }
    }

    fn emitir_como_texto(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        let tipo = self.inferir_tipo(expr, ctx);
        self.emitir_expr(expr, ctx);
        match tipo {
            Tipo::Entero => ctx.instrs.push(Instruction::Call(self.rt.i64_to_str)),
            Tipo::Decimal => ctx.instrs.push(Instruction::Call(self.rt.f64_to_str)),
            Tipo::Booleano => ctx.instrs.push(Instruction::Call(self.rt.bool_to_str)),
            Tipo::Bytes => ctx.instrs.push(Instruction::Call(self.rt.bytes_clone)),
            Tipo::Texto | Tipo::Vacio | Tipo::Lista(_) | Tipo::Mapa(_) | Tipo::Estructura(_) => {}
        }
    }

    fn emitir_como_decimal(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        let tipo = self.inferir_tipo(expr, ctx);
        self.emitir_expr(expr, ctx);
        if tipo == Tipo::Entero {
            ctx.instrs.push(Instruction::F64ConvertI64S);
        }
    }

    fn emitir_empacar_i64(&self, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => {}
            Tipo::Decimal => ctx.instrs.push(Instruction::I64ReinterpretF64),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I64ExtendI32U),
            Tipo::Vacio => {}
        }
    }

    fn emitir_desempacar_i64(&self, tipo: &Tipo, ctx: &mut ContextoFn) {
        match tipo {
            Tipo::Entero => {}
            Tipo::Decimal => ctx.instrs.push(Instruction::F64ReinterpretI64),
            Tipo::Booleano
            | Tipo::Texto
            | Tipo::Lista(_)
            | Tipo::Mapa(_)
            | Tipo::Estructura(_)
            | Tipo::Bytes => ctx.instrs.push(Instruction::I32WrapI64),
            Tipo::Vacio => {}
        }
    }

    fn emitir_segmento_texto(&mut self, seg: &SegmentoTexto, ctx: &mut ContextoFn) {
        match seg {
            SegmentoTexto::Literal(s) => {
                let addr = self.registrar_texto(s);
                ctx.instrs.push(Instruction::I32Const(addr as i32));
            }
            SegmentoTexto::Expresion(sub) => {
                self.emitir_como_texto(sub, ctx);
            }
        }
    }

    fn emitir_expr(&mut self, expr: &Expr, ctx: &mut ContextoFn) {
        match expr {
            Expr::Entero(n, _) => ctx.instrs.push(Instruction::I64Const(*n)),
            Expr::Decimal(n, _) => ctx.instrs.push(Instruction::F64Const(*n)),
            Expr::Booleano(b, _) => ctx
                .instrs
                .push(Instruction::I32Const(if *b { 1 } else { 0 })),
            Expr::Texto(s, _) => {
                let addr = self.registrar_texto(s);
                ctx.instrs.push(Instruction::I32Const(addr as i32));
            }
            Expr::TextoInterpolado(segmentos, _) => {
                let mut activos = segmentos
                    .iter()
                    .filter(|s| !matches!(s, SegmentoTexto::Literal(lit) if lit.is_empty()));
                let Some(primero) = activos.next() else {
                    ctx.instrs.push(Instruction::I32Const(ADDR_EMPTY_STR));
                    return;
                };
                self.emitir_segmento_texto(primero, ctx);
                for seg in activos {
                    self.emitir_segmento_texto(seg, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                }
            }
            Expr::Variable(nombre, _) => {
                let (ubic, tipo) = self.buscar_variable(nombre, ctx);
                match ubic {
                    Ubicacion::Local(idx) => ctx.instrs.push(Instruction::LocalGet(idx)),
                    Ubicacion::Global(addr) => {
                        ctx.instrs.push(Instruction::I32Const(addr as i32));
                        match tipo {
                            Tipo::Entero => ctx.instrs.push(Instruction::I64Load(mem(3))),
                            Tipo::Decimal => ctx.instrs.push(Instruction::F64Load(mem(3))),
                            Tipo::Booleano
                            | Tipo::Texto
                            | Tipo::Lista(_)
                            | Tipo::Mapa(_)
                            | Tipo::Estructura(_)
                            | Tipo::Bytes => ctx.instrs.push(Instruction::I32Load(mem(2))),
                            Tipo::Vacio => {}
                        }
                    }
                }
            }
            Expr::Lista(elementos, _) => {
                let tmp_hdr = ctx.alloc_local(ValType::I32);
                let init_cap = std::cmp::max(4, elementos.len() as i32);
                ctx.instrs.push(Instruction::I32Const(init_cap));
                ctx.instrs.push(Instruction::Call(self.rt.list_new));
                ctx.instrs.push(Instruction::LocalSet(tmp_hdr));

                for elem in elementos {
                    let te = self.inferir_tipo(elem, ctx);
                    ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
                    self.emitir_expr(elem, ctx);
                    self.emitir_empacar_i64(&te, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_push));
                }
                ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
            }
            Expr::Mapa(pares, _) => {
                let tmp_hdr = ctx.alloc_local(ValType::I32);
                let init_cap = std::cmp::max(4, pares.len() as i32);
                ctx.instrs.push(Instruction::I32Const(init_cap));
                ctx.instrs.push(Instruction::Call(self.rt.map_new));
                ctx.instrs.push(Instruction::LocalSet(tmp_hdr));

                for (clave, val) in pares {
                    let tv = self.inferir_tipo(val, ctx);
                    ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
                    self.emitir_expr(clave, ctx);
                    self.emitir_expr(val, ctx);
                    self.emitir_empacar_i64(&tv, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_set));
                }
                ctx.instrs.push(Instruction::LocalGet(tmp_hdr));
            }
            Expr::CrearEstructura { nombre, campos, .. } => {
                let def_len = self.estructuras.get(nombre).unwrap().len();
                let tamano = std::cmp::max(8, (def_len * 8) as i32);
                let tmp_ptr = ctx.alloc_local(ValType::I32);
                ctx.instrs.push(Instruction::I32Const(tamano));
                ctx.instrs.push(Instruction::Call(self.rt.alloc));
                ctx.instrs.push(Instruction::LocalSet(tmp_ptr));

                for (c_nom, c_expr) in campos {
                    let (off, c_tipo) = self.campo_info(nombre, c_nom);
                    ctx.instrs.push(Instruction::LocalGet(tmp_ptr));
                    self.emitir_expr(c_expr, ctx);
                    self.emitir_store_campo(off, &c_tipo, ctx);
                }
                ctx.instrs.push(Instruction::LocalGet(tmp_ptr));
            }
            Expr::Indice {
                objetivo, indice, ..
            } => match self.inferir_tipo(objetivo, ctx) {
                Tipo::Lista(interno) => {
                    self.emitir_expr(objetivo, ctx);
                    self.emitir_expr(indice, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_get));
                    self.emitir_desempacar_i64(&interno, ctx);
                }
                Tipo::Mapa(interno) => {
                    self.emitir_expr(objetivo, ctx);
                    self.emitir_expr(indice, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_get));
                    self.emitir_desempacar_i64(&interno, ctx);
                }
                Tipo::Bytes => {
                    self.emitir_expr(objetivo, ctx);
                    self.emitir_expr(indice, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.bytes_get));
                }
                _ => unreachable!(),
            },
            Expr::Campo {
                objetivo, campo, ..
            } => {
                let nom = match self.inferir_tipo(objetivo, ctx) {
                    Tipo::Estructura(n) => n,
                    _ => unreachable!(),
                };
                let (off, c_tipo) = self.campo_info(&nom, campo);
                self.emitir_expr(objetivo, ctx);
                self.emitir_load_campo(off, &c_tipo, ctx);
            }
            Expr::Unaria { op, expr, .. } => match op {
                OpUnario::Negar => {
                    if self.inferir_tipo(expr, ctx) == Tipo::Decimal {
                        self.emitir_expr(expr, ctx);
                        ctx.instrs.push(Instruction::F64Neg);
                    } else {
                        ctx.instrs.push(Instruction::I64Const(0));
                        self.emitir_expr(expr, ctx);
                        ctx.instrs.push(Instruction::I64Sub);
                    }
                }
                OpUnario::BitNo => {
                    self.emitir_expr(expr, ctx);
                    ctx.instrs.push(Instruction::I64Const(-1));
                    ctx.instrs.push(Instruction::I64Xor);
                }
                OpUnario::No => {
                    self.emitir_expr(expr, ctx);
                    ctx.instrs.push(Instruction::I32Eqz);
                }
            },
            Expr::Binaria { izq, op, der, .. } => match op {
                OpBinario::Y => {
                    self.emitir_expr(izq, ctx);
                    ctx.instrs
                        .push(Instruction::If(BlockType::Result(ValType::I32)));
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::Else);
                    ctx.instrs.push(Instruction::I32Const(0));
                    ctx.instrs.push(Instruction::End);
                }
                OpBinario::O => {
                    self.emitir_expr(izq, ctx);
                    ctx.instrs
                        .push(Instruction::If(BlockType::Result(ValType::I32)));
                    ctx.instrs.push(Instruction::I32Const(1));
                    ctx.instrs.push(Instruction::Else);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::End);
                }
                OpBinario::Suma => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Texto || td == Tipo::Texto {
                        self.emitir_como_texto(izq, ctx);
                        self.emitir_como_texto(der, ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                    } else if ti == Tipo::Bytes && td == Tipo::Bytes {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                    } else if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        ctx.instrs.push(Instruction::F64Add);
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        ctx.instrs.push(Instruction::I64Add);
                    }
                }
                OpBinario::Resta | OpBinario::Mult | OpBinario::Div => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        let instr = match op {
                            OpBinario::Resta => Instruction::F64Sub,
                            OpBinario::Mult => Instruction::F64Mul,
                            OpBinario::Div => Instruction::F64Div,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        let instr = match op {
                            OpBinario::Resta => Instruction::I64Sub,
                            OpBinario::Mult => Instruction::I64Mul,
                            OpBinario::Div => Instruction::I64DivS,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    }
                }
                OpBinario::Mod => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64RemS);
                }
                OpBinario::BitY => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64And);
                }
                OpBinario::BitO => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64Or);
                }
                OpBinario::BitXor => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64Xor);
                }
                OpBinario::DespIzq => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64Shl);
                }
                OpBinario::DespDer => {
                    self.emitir_expr(izq, ctx);
                    self.emitir_expr(der, ctx);
                    ctx.instrs.push(Instruction::I64ShrS);
                }
                OpBinario::Menor
                | OpBinario::MenorIgual
                | OpBinario::Mayor
                | OpBinario::MayorIgual => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        let instr = match op {
                            OpBinario::Menor => Instruction::F64Lt,
                            OpBinario::MenorIgual => Instruction::F64Le,
                            OpBinario::Mayor => Instruction::F64Gt,
                            OpBinario::MayorIgual => Instruction::F64Ge,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        let instr = match op {
                            OpBinario::Menor => Instruction::I64LtS,
                            OpBinario::MenorIgual => Instruction::I64LeS,
                            OpBinario::Mayor => Instruction::I64GtS,
                            OpBinario::MayorIgual => Instruction::I64GeS,
                            _ => unreachable!(),
                        };
                        ctx.instrs.push(instr);
                    }
                }
                OpBinario::Igual | OpBinario::Diferente => {
                    let ti = self.inferir_tipo(izq, ctx);
                    let td = self.inferir_tipo(der, ctx);
                    if ti == Tipo::Decimal || td == Tipo::Decimal {
                        self.emitir_como_decimal(izq, ctx);
                        self.emitir_como_decimal(der, ctx);
                        ctx.instrs.push(if *op == OpBinario::Igual {
                            Instruction::F64Eq
                        } else {
                            Instruction::F64Ne
                        });
                    } else {
                        self.emitir_expr(izq, ctx);
                        self.emitir_expr(der, ctx);
                        match ti {
                            Tipo::Entero => ctx.instrs.push(if *op == OpBinario::Igual {
                                Instruction::I64Eq
                            } else {
                                Instruction::I64Ne
                            }),
                            Tipo::Booleano => ctx.instrs.push(if *op == OpBinario::Igual {
                                Instruction::I32Eq
                            } else {
                                Instruction::I32Ne
                            }),
                            Tipo::Texto | Tipo::Bytes => {
                                ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                                if *op == OpBinario::Diferente {
                                    ctx.instrs.push(Instruction::I32Eqz);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            },
            Expr::Llamada {
                nombre, argumentos, ..
            } => match nombre.as_str() {
                "longitud" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_len));
                }
                "agregar" => {
                    let te = match self.inferir_tipo(&argumentos[0], ctx) {
                        Tipo::Lista(t) => *t,
                        _ => self.inferir_tipo(&argumentos[1], ctx),
                    };
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    self.emitir_empacar_i64(&te, ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_push));
                }
                "sacar" => {
                    let te = match self.inferir_tipo(&argumentos[0], ctx) {
                        Tipo::Lista(t) => *t,
                        _ => unreachable!(),
                    };
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.list_pop));
                    self.emitir_desempacar_i64(&te, ctx);
                }
                "contiene" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_has));
                }
                "eliminar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_del));
                }
                "claves" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.map_keys));
                }
                "a_entero" => {
                    let t = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    match t {
                        Tipo::Texto => ctx.instrs.push(Instruction::Call(self.rt.str_to_i64)),
                        Tipo::Decimal => ctx.instrs.push(Instruction::I64TruncF64S),
                        _ => {}
                    }
                }
                "a_decimal" => {
                    let t = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    match t {
                        Tipo::Texto => ctx.instrs.push(Instruction::Call(self.rt.str_to_f64)),
                        Tipo::Entero => ctx.instrs.push(Instruction::F64ConvertI64S),
                        _ => {}
                    }
                }
                "red_enrutar_con" => {
                    let info = self.funciones.get("red_enrutar_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => {
                            self.emitir_expr(otro, ctx);
                        }
                    }
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "cola_consumir_con" => {
                    let info = self.funciones.get("cola_consumir_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) | Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => self.emitir_expr(otro, ctx),
                    }
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "tarea_cada" => {
                    let info = self.funciones.get("tarea_cada").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    match &argumentos[2] {
                        Expr::Variable(fn_nombre, _) | Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => self.emitir_expr(otro, ctx),
                    }
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "http_servir_con" => {
                    let info = self.funciones.get("http_servir_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => {
                            self.emitir_expr(otro, ctx);
                        }
                    }
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "red_filtrar_con" => {
                    let info = self.funciones.get("red_filtrar_con").unwrap().clone();
                    self.emitir_expr(&argumentos[0], ctx);
                    match &argumentos[1] {
                        Expr::Variable(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        Expr::Texto(fn_nombre, _) => {
                            self.emitir_expr(&Expr::Texto(fn_nombre.clone(), 0), ctx);
                        }
                        otro => {
                            self.emitir_expr(otro, ctx);
                        }
                    }
                    ctx.instrs.push(Instruction::Call(info.fn_idx));
                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Load(mem(2)));
                    ctx.instrs.push(Instruction::If(BlockType::Empty));
                    ctx.profundidad_bloques += 1;
                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "afirmar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::I32Eqz);
                    ctx.instrs.push(Instruction::If(wasm_encoder::BlockType::Empty));
                    ctx.profundidad_bloques += 1;

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                    if argumentos.len() == 2 {
                        self.emitir_expr(&argumentos[1], ctx);
                    } else {
                        self.emitir_expr(&Expr::Texto("Aserción fallida".to_string(), 0), ctx);
                    }
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Const(1));
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "afirmar_igual" => {
                    let tipo = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    match tipo {
                        Tipo::Entero => ctx.instrs.push(Instruction::I64Ne),
                        Tipo::Decimal => ctx.instrs.push(Instruction::F64Ne),
                        Tipo::Booleano => ctx.instrs.push(Instruction::I32Ne),
                        Tipo::Texto => {
                            ctx.instrs.push(Instruction::Call(self.rt.str_eq));
                            ctx.instrs.push(Instruction::I32Eqz);
                        }
                        _ => ctx.instrs.push(Instruction::I32Ne),
                    }
                    ctx.instrs.push(Instruction::If(wasm_encoder::BlockType::Empty));
                    ctx.profundidad_bloques += 1;

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_MSG));
                    if argumentos.len() == 3 {
                        self.emitir_expr(&argumentos[2], ctx);
                    } else {
                        self.emitir_expr(
                            &Expr::Texto("afirmar_igual falló: actual='".to_string(), 0),
                            ctx,
                        );
                        self.emitir_como_texto(&argumentos[0], ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                        self.emitir_expr(
                            &Expr::Texto("' != esperado='".to_string(), 0),
                            ctx,
                        );
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                        self.emitir_como_texto(&argumentos[1], ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                        self.emitir_expr(&Expr::Texto("'".to_string(), 0), ctx);
                        ctx.instrs.push(Instruction::Call(self.rt.str_concat));
                    }
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                    ctx.instrs.push(Instruction::I32Const(1));
                    ctx.instrs.push(Instruction::I32Store(mem(2)));

                    self.emitir_propagar_error(ctx);
                    ctx.profundidad_bloques -= 1;
                    ctx.instrs.push(Instruction::End);
                }
                "a_texto" => {
                    self.emitir_como_texto(&argumentos[0], ctx);
                }
                "crear_bytes" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.bytes_new));
                }
                "a_bytes" => {
                    let t = self.inferir_tipo(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[0], ctx);
                    match t {
                        Tipo::Texto | Tipo::Bytes => {
                            ctx.instrs.push(Instruction::Call(self.rt.bytes_clone));
                        }
                        Tipo::Lista(_) => {
                            ctx.instrs.push(Instruction::Call(self.rt.bytes_from_list));
                        }
                        _ => {}
                    }
                }
                "contiene_texto" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_contains));
                }
                "empieza_con" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_starts_with));
                }
                "termina_con" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_ends_with));
                }
                "recortar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_trim));
                }
                "a_mayusculas" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_to_upper));
                }
                "a_minusculas" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_to_lower));
                }
                "subcadena" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_slice));
                }
                "reemplazar" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    self.emitir_expr(&argumentos[2], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_replace));
                }
                "dividir" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_split));
                }
                "unir" => {
                    self.emitir_expr(&argumentos[0], ctx);
                    self.emitir_expr(&argumentos[1], ctx);
                    ctx.instrs.push(Instruction::Call(self.rt.str_join));
                }
                _ => {
                    let nombre_fn = if nombre == "http_enviar" && argumentos.len() == 5 {
                        "http_enviar_timeout"
                    } else if nombre == "http_peticion" && argumentos.len() == 5 {
                        "http_peticion_timeout"
                    } else if nombre == "puente_lanzar" && argumentos.len() == 4 {
                        "puente_lanzar_politica"
                    } else {
                        nombre.as_str()
                    };
                    let info = self.funciones.get(nombre_fn).unwrap().clone();
                    for arg in argumentos {
                        self.emitir_expr(arg, ctx);
                    }
                    ctx.instrs.push(Instruction::Call(info.fn_idx));

                    // Propagar error si la función llamada ejecutó 'lanzar'
                    if info.retorno == Tipo::Vacio {
                        ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                        ctx.instrs.push(Instruction::I32Load(mem(2)));
                        ctx.instrs.push(Instruction::If(BlockType::Empty));
                        ctx.profundidad_bloques += 1;
                        self.emitir_propagar_error(ctx);
                        ctx.profundidad_bloques -= 1;
                        ctx.instrs.push(Instruction::End);
                    } else {
                        let tmp = ctx.alloc_local(valtype(&info.retorno));
                        ctx.instrs.push(Instruction::LocalSet(tmp));
                        ctx.instrs.push(Instruction::I32Const(ADDR_ERR_FLAG));
                        ctx.instrs.push(Instruction::I32Load(mem(2)));
                        ctx.instrs.push(Instruction::If(BlockType::Empty));
                        ctx.profundidad_bloques += 1;
                        self.emitir_propagar_error(ctx);
                        ctx.profundidad_bloques -= 1;
                        ctx.instrs.push(Instruction::End);
                        ctx.instrs.push(Instruction::LocalGet(tmp));
                    }
                }
            },
        }
    }

    fn emitir_init_memoria(&self, f: &mut Function, heap_inicio: u32) {
        f.instruction(&Instruction::I32Const(ADDR_NEWLINE));
        f.instruction(&Instruction::I32Const(10));
        f.instruction(&Instruction::I32Store8(mem(0)));

        escribir_texto_estatico(f, ADDR_EMPTY_STR as u32, "");
        escribir_texto_estatico(f, ADDR_VERDADERO as u32, "verdadero");
        escribir_texto_estatico(f, ADDR_FALSO as u32, "falso");
        escribir_texto_estatico(f, ADDR_NAN as u32, "NaN");
        escribir_texto_estatico(f, ADDR_INF as u32, "Inf");
        escribir_texto_estatico(f, ADDR_NEG_INF as u32, "-Inf");

        for (addr, texto) in &self.textos_estaticos {
            escribir_texto_estatico(f, *addr, texto);
        }
        f.instruction(&Instruction::I32Const(ADDR_ERR_FLAG));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem(2)));

        f.instruction(&Instruction::I32Const(ADDR_ERR_MSG));
        f.instruction(&Instruction::I32Const(ADDR_EMPTY_STR));
        f.instruction(&Instruction::I32Store(mem(2)));
        f.instruction(&Instruction::I32Const(ADDR_HEAP_BASE));
        f.instruction(&Instruction::I32Const(heap_inicio as i32));
        f.instruction(&Instruction::I32Store(mem(2)));
        f.instruction(&Instruction::I32Const(ADDR_HEAP_PTR));
        f.instruction(&Instruction::I32Const(heap_inicio as i32));
        f.instruction(&Instruction::I32Store(mem(2)));
    }
}

fn valtype(t: &Tipo) -> ValType {
    match t {
        Tipo::Entero => ValType::I64,
        Tipo::Decimal => ValType::F64,
        Tipo::Booleano
        | Tipo::Texto
        | Tipo::Bytes
        | Tipo::Lista(_)
        | Tipo::Mapa(_)
        | Tipo::Estructura(_)
        | Tipo::Vacio => ValType::I32,
    }
}
