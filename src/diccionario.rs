//! Diccionario interno de sintaxis, capacidades y funciones nativas de Lux.
//! Módulo opcional habilitado mediante la feature `diccionario` en `Cargo.toml`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CategoriaDiccionario {
    PalabraClave,
    Tipo,
    Capacidad,
    FuncionNativa,
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct EntradaDiccionario {
    pub nombre: &'static str,
    pub categoria: CategoriaDiccionario,
    pub kind_lsp: u32,
    pub firma: &'static str,
    pub doc: &'static str,
    pub requiere_pide: Option<&'static str>,
    pub snippet: Option<&'static str>,
}

macro_rules! kw {
    ($nombre:expr, $kind:expr, $firma:expr, $doc:expr, $pide:expr, $snip:expr) => {
        EntradaDiccionario {
            nombre: $nombre,
            categoria: CategoriaDiccionario::PalabraClave,
            kind_lsp: $kind,
            firma: $firma,
            doc: $doc,
            requiere_pide: $pide,
            snippet: $snip,
        }
    };
}

macro_rules! tipo {
    ($nombre:expr, $firma:expr, $doc:expr) => {
        EntradaDiccionario {
            nombre: $nombre,
            categoria: CategoriaDiccionario::Tipo,
            kind_lsp: 25, // TypeParameter
            firma: $firma,
            doc: $doc,
            requiere_pide: None,
            snippet: None,
        }
    };
}

macro_rules! cap {
    ($nombre:expr, $firma:expr, $doc:expr, $snip:expr) => {
        EntradaDiccionario {
            nombre: $nombre,
            categoria: CategoriaDiccionario::Capacidad,
            kind_lsp: 9, // Module
            firma: $firma,
            doc: $doc,
            requiere_pide: None,
            snippet: $snip,
        }
    };
}

macro_rules! nat {
    ($nombre:expr, $firma:expr, $doc:expr, $pide:expr, $snip:expr) => {
        EntradaDiccionario {
            nombre: $nombre,
            categoria: CategoriaDiccionario::FuncionNativa,
            kind_lsp: 3, // Function
            firma: $firma,
            doc: $doc,
            requiere_pide: $pide,
            snippet: $snip,
        }
    };
}

const ENTRADAS: &[EntradaDiccionario] = &[
    // --- Palabras clave ---
    kw!("pide", 14, "Declaración de capacidad", "Declara un permiso explícito del sandbox WASM (`pide consola`, `pide red \"host\"`, `pide base_datos \":memory:\"`, `pide estado`).", None, Some("pide ${1:consola}")),
    kw!("importar", 14, "Importar módulo", "Carga otro archivo `.lux` relativo o una dependencia acotada de `lux.toml` (`importar \"@alias\"` / `importar \"alias\"`).", None, Some("importar \"${1:modulo.lux}\"")),
    kw!("sea", 14, "Declaración de variable", "Declara una variable mutable: `sea nombre = valor` o tipada `sea m: mapa<texto> = {}`.", None, Some("sea ${1:nombre} = ${2:valor}")),
    kw!("fijo", 14, "Declaración inmutable", "Declara una constante inmutable: `fijo MAX = 10` o `fijo PUERTO: texto = \"8080\"` (bloquea reasignaciones y mutaciones de índice/campo en compilación).", None, Some("fijo ${1:NOMBRE} = ${2:valor}")),
    kw!("funcion", 14, "Declaración de función", "Define una función reutilizable: `funcion suma(a: entero, b: entero) -> entero { ... }`.", None, Some("funcion ${1:nombre}(${2:arg: entero}) -> ${3:entero} {\n    ${0}\n}")),
    kw!("estructura", 14, "Tipo compuesto", "Define una estructura de datos con campos tipados.", None, Some("estructura ${1:Nombre} {\n    ${2:campo}: ${3:texto}\n}")),
    kw!("muestra", 3, "Salida estándar", "Imprime un valor en consola (requiere `pide consola`).", Some("consola"), Some("muestra ${1:\"hola\"}")),
    kw!("si", 14, "Condicional", "Evalúa una condición booleana: `si cond { ... } sino { ... }`.", None, Some("si ${1:condicion} {\n    ${0}\n}")),
    kw!("sino", 14, "Rama alternativa", "Bloque alternativo tras `si`.", None, Some("sino {\n    ${0}\n}")),
    kw!("coincidir", 14, "Pattern matching", "Compara un valor contra múltiples patrones: `coincidir x { \"a\" => { ... } _ => { ... } }`.", None, Some("coincidir ${1:valor} {\n    ${2:\"opcion\"} => {\n        ${0}\n    }\n    _ => {}\n}")),
    kw!("mientras", 14, "Bucle condicional", "Repite un bloque mientras la condición sea verdadera.", None, Some("mientras ${1:condicion} {\n    ${0}\n}")),
    kw!("para", 14, "Bucle iterativo", "Itera sobre rangos (`para i en 0..10`) o listas.", None, Some("para ${1:i} en ${2:0..10} {\n    ${0}\n}")),
    kw!("en", 14, "Operador de iteración", "Vincula la variable de iteración en un bucle `para x en coleccion`.", None, None),
    kw!("retorna", 14, "Retorno de función", "Devuelve un valor desde la función actual.", None, Some("retorna ${1:valor}")),
    kw!("romper", 14, "Salida de bucle", "Termina inmediatamente el bucle `mientras` o `para` actual.", None, None),
    kw!("continuar", 14, "Siguiente iteración", "Salta a la siguiente iteración del bucle actual.", None, None),
    kw!("intentar", 14, "Manejo de errores", "Ejecuta un bloque protegido: `intentar { ... } capturar err { ... }`.", None, Some("intentar {\n    ${1}\n} capturar ${2:err} {\n    ${0}\n}")),
    kw!("capturar", 14, "Captura de error", "Recibe el mensaje lanzado por `lanzar` o un fallo del host.", None, None),
    kw!("lanzar", 14, "Lanzar error", "Interrumpe el flujo normal lanzando un mensaje de error capturable.", None, Some("lanzar ${1:\"error\"}")),
    kw!("verdadero", 14, "Literal booleano verdadero", "Valor booleano verdadero (`booleano`).", None, None),
    kw!("falso", 14, "Literal booleano falso", "Valor booleano falso (`booleano`).", None, None),
    kw!("y", 14, "Conjunción lógica", "Operador lógico AND en cortocircuito (`a y b`).", None, None),
    kw!("o", 14, "Disyunción lógica", "Operador lógico OR en cortocircuito (`a o b`).", None, None),
    kw!("no", 14, "Negación lógica", "Operador lógico NOT (`no condicion`).", None, None),

    // --- Tipos integrados ---
    tipo!("entero", "Tipo primitivo entero (i64)", "Entero de 64 bits con signo en WebAssembly."),
    tipo!("decimal", "Tipo primitivo decimal (f64)", "Número de punto flotante IEEE-754 de 64 bits."),
    tipo!("booleano", "Tipo primitivo booleano", "Valor lógico `verdadero` o `falso`."),
    tipo!("texto", "Tipo cadena UTF-8", "Cadena de texto UTF-8 inmutable con interpolación `${expr}`."),
    tipo!("bytes", "Tipo búfer binario", "Secuencia de bytes crudos para I/O, criptografía y protocolos."),
    tipo!("vacio", "Tipo sin valor de retorno", "Indica que una función no devuelve valor."),
    tipo!("lista", "Tipo colección lista<T>", "Lista dinámica homogénea indexada desde 0."),
    tipo!("mapa", "Tipo colección mapa<T>", "Diccionario clave-valor con claves `texto`."),

    // --- Las 15 capacidades `pide` ---
    cap!("consola", "Capacidad `pide consola`", "Habilita `muestra` para escribir en salida estándar.", Some("consola")),
    cap!("teclado", "Capacidad `pide teclado`", "Habilita `leer()` y `leer_todo()` sobre entrada estándar WASI (`fd_read`).", Some("teclado")),
    cap!("archivos", "Capacidad `pide archivos`", "Habilita lectura y escritura de archivos blindada por sandbox Zero-TOCTOU (`openat2`/`openat`, anti-symlink y anti-FIFO). Usa `pide archivos \"enlaces:<ruta>\"` para permitir enlaces simbólicos relativos internos únicamente en lectura e inspección (`leer_archivo`, `leer_bytes`, `listar_carpeta`, `existe_archivo`, `info_archivo`).", Some("archivos \"${1:./datos}\"")),
    cap!("sistema", "Capacidad `pide sistema`", "Capacidad privilegiada para ejecutar comandos del sistema operativo (soporta lista blanca granular `pide sistema \"comando\"`).", Some("sistema \"${1:echo}\"")),
    cap!("entorno", "Capacidad `pide entorno`", "Habilita lectura controlada de variables de entorno con lista blanca opcional.", Some("entorno \"${1:MI_VAR}\"")),
    cap!("tiempo", "Capacidad `pide tiempo`", "Habilita reloj del sistema (`ahora_ms`) y pausas (`dormir`).", Some("tiempo")),
    cap!("cronos", "Capacidad `pide cronos`", "Habilita ejecución no determinista y exploración de multiversos (`cronos_elegir`, `cronos_exigir`, `cronos_puntuar`, `cronos_universo`).", Some("cronos")),
    cap!("cripto", "Capacidad `pide cripto`", "Habilita `uuid_v4`, `sha256`, `hmac_sha256`, `aleatorio_bytes` y primitivas `ring`.", Some("cripto")),
    cap!("red", "Capacidad `pide red`", "Habilita cliente/servidor HTTP, HTTPS, WebSockets, MQTT, TCP y TLS con control granular de destinos.", Some("red \"${1:127.0.0.1:8080}\"")),
    cap!("base_datos", "Capacidad `pide base_datos`", "Habilita SQLite embebido (soporta ruta granular o `\":memory:\"`).", Some("base_datos \"${1::memory:}\"")),
    cap!("estado", "Capacidad `pide estado`", "Estado clave-valor que sobrevive a Hot-Swapping y migraciones en Enjambre.", Some("estado")),
    cap!("kernel", "Capacidad `pide kernel`", "Habilita el microkernel incrustado: direccionamiento `lux://`, procesos WASM aislados, IPC y memoria compartida `lux://mem/*`.", Some("kernel \"${1:lux://proc/*}\"")),
    cap!("luxnet", "Capacidad `pide luxnet`", "Habilita transporte binario LXP/1–LXP/2 full-duplex cifrado (Ed25519 + X25519 + ChaCha20-Poly1305) y soporte `relay://` desde Lux.", Some("luxnet \"${1:127.0.0.1:9443}\"")),
    cap!("puente", "Capacidad `pide puente`", "Habilita ejecución controlada de runtimes externos sin shell (`python3`, `php`, `bash`, `java`).", Some("puente \"${1:python3}\"")),
    cap!("docker", "Capacidad `pide docker`", "Habilita gestión de contenedores OCI vía Docker Engine API con lista blanca por imagen.", Some("docker \"${1:alpine:*}\"")),

    // --- Núcleo, colecciones, conversión, JSON y codificación ---
    nat!("longitud", "longitud(valor) -> entero", "Devuelve la longitud de un texto, lista, bytes o mapa.", None, Some("longitud(${1:valor})")),
    nat!("agregar", "agregar(lista: lista<T>, valor: T)", "Agrega un elemento al final de una lista mutable.", None, Some("agregar(${1:lista}, ${2:valor})")),
    nat!("sacar", "sacar(lista: lista<T>) -> T", "Extrae y devuelve el último elemento de una lista mutable.", None, Some("sacar(${1:lista})")),
    nat!("contiene", "contiene(coleccion, clave_o_subtexto) -> booleano", "Verifica si un texto contiene una subcadena o si un mapa contiene una clave.", None, Some("contiene(${1:coleccion}, ${2:clave})")),
    nat!("eliminar", "eliminar(mapa: mapa<T>, clave: texto) -> booleano", "Elimina una clave de un mapa mutable.", None, Some("eliminar(${1:mapa}, ${2:\"clave\"})")),
    nat!("claves", "claves(mapa: mapa<T>) -> lista<texto>", "Devuelve una lista con todas las claves del mapa.", None, Some("claves(${1:mapa})")),
    nat!("a_entero", "a_entero(valor) -> entero", "Convierte un texto, decimal o booleano a entero.", None, Some("a_entero(${1:valor})")),
    nat!("a_decimal", "a_decimal(valor) -> decimal", "Convierte un entero o texto a número decimal.", None, Some("a_decimal(${1:valor})")),
    nat!("a_texto", "a_texto(valor) -> texto", "Convierte cualquier valor a su representación textual.", None, Some("a_texto(${1:valor})")),
    nat!("a_bytes", "a_bytes(valor: texto) -> bytes", "Convierte un texto UTF-8 a su secuencia de bytes.", None, Some("a_bytes(${1:texto})")),
    nat!("afirmar", "afirmar(condicion: booleano[, mensaje: texto])", "Verifica una condición booleana; si es falsa lanza un error de prueba.", None, Some("afirmar(${1:condicion}, ${2:\"detalle\"})")),
    nat!("afirmar_igual", "afirmar_igual(actual, esperado[, mensaje: texto])", "Verifica igualdad exacta entre dos valores del mismo tipo (entero, decimal, booleano o texto).", None, Some("afirmar_igual(${1:actual}, ${2:esperado})")),
    nat!("json_ruta", "json_ruta(json: texto, ruta: texto) -> texto", "Extrae un campo desde una cadena JSON con soporte Unicode completo (\\uXXXX y pares sustitutos).", None, Some("json_ruta(${1:json}, ${2:\"clave\"})")),
    nat!("mapa_a_json", "mapa_a_json(m: mapa<texto>) -> texto", "Serializa un mapa de textos a JSON.", None, Some("mapa_a_json(${1:mapa})")),
    nat!("base64_codificar", "base64_codificar(datos: bytes) -> texto", "Codifica bytes en Base64 estándar (RFC 4648).", None, Some("base64_codificar(${1:datos})")),
    nat!("base64_decodificar", "base64_decodificar(texto_b64: texto) -> bytes", "Decodifica una cadena Base64 estándar a bytes.", None, Some("base64_decodificar(${1:texto_b64})")),
    nat!("base64url_codificar", "base64url_codificar(datos: bytes) -> texto", "Codifica bytes en Base64URL sin relleno (ideal para JWT/Web).", None, Some("base64url_codificar(${1:datos})")),
    nat!("base64url_decodificar", "base64url_decodificar(texto_b64: texto) -> bytes", "Decodifica una cadena Base64URL a bytes.", None, Some("base64url_decodificar(${1:texto_b64})")),
    nat!("hex_codificar", "hex_codificar(datos: bytes) -> texto", "Codifica bytes a cadena hexadecimal en minúsculas.", None, Some("hex_codificar(${1:datos})")),
    nat!("hex_decodificar", "hex_decodificar(hex: texto) -> bytes", "Decodifica una cadena hexadecimal válida a bytes.", None, Some("hex_decodificar(${1:hex})")),

    // --- Teclado / Entrada estándar ---
    nat!("leer", "leer() -> texto", "Lee una línea desde entrada estándar (hasta 1024 bytes; requiere `pide teclado`).", Some("teclado"), Some("leer()")),
    nat!("leer_todo", "leer_todo() -> texto", "Lee entrada estándar completa hasta EOF en bloques dinámicos (WASI puro, ideal para payloads JSON/Edge; requiere `pide teclado`).", Some("teclado"), Some("leer_todo()")),

    // --- Tiempo ---
    nat!("ahora_ms", "ahora_ms() -> entero", "Devuelve la marca de tiempo Unix actual en milisegundos (requiere `pide tiempo`).", Some("tiempo"), Some("ahora_ms()")),
    nat!("dormir", "dormir(ms: entero)", "Pausa la ejecución durante `ms` milisegundos (requiere `pide tiempo`).", Some("tiempo"), Some("dormir(${1:1000})")),

    // --- Lux Cronos (Multiversos / backtracking determinista) ---
    nat!("cronos_elegir", "cronos_elegir(min: entero, max: entero) -> entero", "Bifurca la línea temporal actual en una rama por cada entero en `[min, max]` (requiere `pide cronos`).", Some("cronos"), Some("cronos_elegir(${1:0}, ${2:9})")),
    nat!("cronos_exigir", "cronos_exigir(condicion: booleano)", "Colapsa inmediatamente la línea temporal actual si `condicion` es falsa y retrocede al siguiente universo (requiere `pide cronos`).", Some("cronos"), Some("cronos_exigir(${1:condicion})")),
    nat!("cronos_puntuar", "cronos_puntuar(puntos: entero)", "Asigna puntuación a la línea temporal actual para optimización con `--modo mejor` (requiere `pide cronos`).", Some("cronos"), Some("cronos_puntuar(${1:puntos})")),
    nat!("cronos_universo", "cronos_universo() -> entero", "Devuelve el identificador numérico de la línea temporal actual (requiere `pide cronos`).", Some("cronos"), Some("cronos_universo()")),

    // --- Criptografía ---
    nat!("uuid_v4", "uuid_v4() -> texto", "Genera un UUID v4 criptográficamente seguro (registrado en Caja Negra; requiere `pide cripto`).", Some("cripto"), Some("uuid_v4()")),
    nat!("sha256", "sha256(datos: texto) -> texto", "Calcula el hash SHA-256 en hexadecimal (requiere `pide cripto`).", Some("cripto"), Some("sha256(${1:datos})")),
    nat!("sha256_bytes", "sha256_bytes(datos: bytes) -> bytes", "Calcula el resumen binario SHA-256 de 32 bytes (requiere `pide cripto`).", Some("cripto"), Some("sha256_bytes(${1:datos})")),
    nat!("hmac_sha256", "hmac_sha256(clave: texto, mensaje: texto) -> texto", "Calcula HMAC-SHA256 en hexadecimal (requiere `pide cripto`).", Some("cripto"), Some("hmac_sha256(${1:clave}, ${2:mensaje})")),
    nat!("hmac_sha256_bytes", "hmac_sha256_bytes(clave: bytes, mensaje: bytes) -> bytes", "Calcula HMAC-SHA256 devolviendo 32 bytes crudos (requiere `pide cripto`).", Some("cripto"), Some("hmac_sha256_bytes(${1:clave}, ${2:mensaje})")),
    nat!("aleatorio_bytes", "aleatorio_bytes(cantidad: entero) -> bytes", "Genera `cantidad` bytes criptográficamente aleatorios vía CSPRNG del sistema (requiere `pide cripto`).", Some("cripto"), Some("aleatorio_bytes(${1:32})")),

    // --- Archivos (Sandbox Zero-TOCTOU) ---
    nat!("leer_archivo", "leer_archivo(ruta: texto) -> texto", "Lee un archivo regular UTF-8 dentro del sandbox Zero-TOCTOU (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`).", Some("archivos"), Some("leer_archivo(${1:\"datos.txt\"})")),
    nat!("escribir_archivo", "escribir_archivo(ruta: texto, contenido: texto) -> booleano", "Escribe o reemplaza un archivo regular dentro del sandbox Zero-TOCTOU (requiere `pide archivos`; siempre bloquea enlaces simbólicos).", Some("archivos"), Some("escribir_archivo(${1:\"datos.txt\"}, ${2:contenido})")),
    nat!("agregar_archivo", "agregar_archivo(ruta: texto, contenido: texto) -> booleano", "Agrega texto al final de un archivo regular dentro del sandbox Zero-TOCTOU (requiere `pide archivos`; siempre bloquea enlaces simbólicos).", Some("archivos"), Some("agregar_archivo(${1:\"log.txt\"}, ${2:linea})")),
    nat!("existe_archivo", "existe_archivo(ruta: texto) -> booleano", "Verifica si existe una ruta dentro del sandbox sin seguir enlaces simbólicos por defecto, o siguiendo enlaces relativos internos con `pide archivos \"enlaces:<ruta>\"`.", Some("archivos"), Some("existe_archivo(${1:\"datos.txt\"})")),
    nat!("borrar_archivo", "borrar_archivo(ruta: texto) -> booleano", "Elimina un archivo o carpeta vía `unlinkat` sin seguir enlaces simbólicos (requiere `pide archivos`).", Some("archivos"), Some("borrar_archivo(${1:\"temporal.txt\"})")),
    nat!("crear_carpeta", "crear_carpeta(ruta: texto) -> booleano", "Crea carpetas paso a paso con `mkdirat` dentro del sandbox (requiere `pide archivos`; siempre bloquea enlaces simbólicos).", Some("archivos"), Some("crear_carpeta(${1:\"./salida\"})")),
    nat!("listar_carpeta", "listar_carpeta(ruta: texto) -> lista<texto>", "Lista nombres de entradas de un directorio abierto por descriptor seguro (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`).", Some("archivos"), Some("listar_carpeta(${1:\".\"})")),
    nat!("leer_bytes", "leer_bytes(ruta: texto) -> bytes", "Lee bytes crudos de un archivo regular dentro del sandbox (requiere `pide archivos`; sigue enlaces simbólicos relativos internos solo con `\"enlaces:<ruta>\"`).", Some("archivos"), Some("leer_bytes(${1:\"archivo.bin\"})")),
    nat!("escribir_bytes", "escribir_bytes(ruta: texto, datos: bytes) -> booleano", "Escribe bytes crudos en un archivo regular dentro del sandbox (requiere `pide archivos`; siempre bloquea enlaces simbólicos).", Some("archivos"), Some("escribir_bytes(${1:\"archivo.bin\"}, ${2:datos})")),
    nat!("info_archivo", "info_archivo(ruta: texto) -> mapa<texto>", "Inspecciona metadatos de una ruta de forma Zero-TOCTOU devolviendo un mapa con las claves `existe`, `tipo`, `tamano`, `modificado_ms` y `solo_lectura` (requiere `pide archivos`).", Some("archivos"), Some("info_archivo(${1:\"datos.txt\"})")),

    // --- Sistema ---
    nat!("ejecutar_comando", "ejecutar_comando(programa: texto, args: lista<texto>) -> mapa<texto>", "Ejecuta un binario autorizado por `pide sistema` sin shell y devuelve estado, stdout y stderr.", Some("sistema"), Some("ejecutar_comando(${1:\"echo\"}, [${2:\"hola\"}])")),
    nat!("ejecutar_shell", "ejecutar_shell(comando: texto) -> texto", "Ejecuta un comando de shell autorizado por `pide sistema` y devuelve su salida.", Some("sistema"), Some("ejecutar_shell(${1:\"uname -a\"})")),

    // --- Base de datos SQLite ---
    nat!("db_abrir", "db_abrir(ruta: texto) -> entero", "Abre una base de datos SQLite embebida y devuelve su manejador (requiere `pide base_datos`).", Some("base_datos"), Some("db_abrir(${1:\":memory:\"})")),
    nat!("db_ejecutar", "db_ejecutar(db: entero, sql: texto, params: lista<texto>) -> entero", "Ejecuta una sentencia SQL preparada (INSERT/UPDATE/CREATE) y devuelve filas afectadas.", Some("base_datos"), Some("db_ejecutar(${1:db}, ${2:\"INSERT INTO ...\"}, [${3}])")),
    nat!("db_consultar", "db_consultar(db: entero, sql: texto, params: lista<texto>) -> lista<mapa<texto>>", "Ejecuta un SELECT parametrizado y devuelve la lista de filas.", Some("base_datos"), Some("db_consultar(${1:db}, ${2:\"SELECT * FROM ...\"}, [${3}])")),
    nat!("db_consultar_uno", "db_consultar_uno(db: entero, sql: texto, params: lista<texto>) -> mapa<texto>", "Ejecuta un SELECT parametrizado y devuelve la primera fila (o mapa vacío si no hay resultados).", Some("base_datos"), Some("db_consultar_uno(${1:db}, ${2:\"SELECT * FROM ... LIMIT 1\"}, [${3}])")),
    nat!("db_ultimo_id", "db_ultimo_id(db: entero) -> entero", "Devuelve el último `rowid` insertado en la conexión SQLite.", Some("base_datos"), Some("db_ultimo_id(${1:db})")),
    nat!("db_iniciar", "db_iniciar(db: entero)", "Inicia una transacción SQLite (`BEGIN TRANSACTION`).", Some("base_datos"), Some("db_iniciar(${1:db})")),
    nat!("db_confirmar", "db_confirmar(db: entero)", "Confirma la transacción SQLite activa (`COMMIT`).", Some("base_datos"), Some("db_confirmar(${1:db})")),
    nat!("db_revertir", "db_revertir(db: entero)", "Revierte la transacción SQLite activa (`ROLLBACK`).", Some("base_datos"), Some("db_revertir(${1:db})")),
    nat!("db_cerrar", "db_cerrar(db: entero)", "Cierra el manejador de base de datos SQLite.", Some("base_datos"), Some("db_cerrar(${1:db})")),

    // --- Estado persistente y Enjambre ---
    nat!("estado_guardar", "estado_guardar(clave: texto, valor: texto)", "Persiste un valor en el host para sobrevivir a recargas en caliente (requiere `pide estado`).", Some("estado"), Some("estado_guardar(${1:\"clave\"}, ${2:valor})")),
    nat!("estado_leer", "estado_leer(clave: texto) -> texto", "Lee una clave persistida en el estado del host.", Some("estado"), Some("estado_leer(${1:\"clave\"})")),
    nat!("estado_existe", "estado_existe(clave: texto) -> booleano", "Indica si existe una clave en el estado persistente del host.", Some("estado"), Some("estado_existe(${1:\"clave\"})")),
    nat!("estado_borrar", "estado_borrar(clave: texto) -> booleano", "Elimina una clave del estado persistente.", Some("estado"), Some("estado_borrar(${1:\"clave\"})")),
    nat!("recarga_pendiente", "recarga_pendiente() -> booleano", "Devuelve verdadero cuando `lux vigilar` tiene una nueva versión lista para Hot-Swap.", Some("estado"), Some("recarga_pendiente()")),
    nat!("enjambre_migrar", "enjambre_migrar(destino: texto, secreto: texto)", "Empaqueta y migra el estado vivo del programa a otro `lux nodo` remoto.", Some("estado"), Some("enjambre_migrar(${1:\"127.0.0.1:9000\"}, ${2:secreto})")),

    // --- HTTP / Caché / Workers / Firewall / Enrutador ---
    nat!("http_escuchar", "http_escuchar(direccion: texto) -> entero", "Inicia un servidor HTTP local y devuelve su descriptor (requiere `pide red`).", Some("red"), Some("http_escuchar(${1:\"127.0.0.1:8080\"})")),
    nat!("http_servidor", "http_servidor(direccion: texto) -> entero", "Inicia un servidor HTTP local preservado durante Hot-Swapping (requiere `pide red`).", Some("red"), Some("http_servidor(${1:\"127.0.0.1:8080\"})")),
    nat!("http_puerto", "http_puerto(srv: entero) -> entero", "Devuelve el puerto TCP asignado a un servidor HTTP.", Some("red"), Some("http_puerto(${1:srv})")),
    nat!("http_aceptar", "http_aceptar(srv: entero) -> mapa<texto>", "Acepta la siguiente petición HTTP entrante.", Some("red"), Some("http_aceptar(${1:srv})")),
    nat!("http_responder", "http_responder(req_id, estado, cabeceras, cuerpo)", "Envía la respuesta HTTP para una petición aceptada.", Some("red"), Some("http_responder(${1:req_id}, ${2:200}, ${3:{}}, ${4:\"OK\"})")),
    nat!("http_cerrar", "http_cerrar(srv: entero)", "Cierra un servidor HTTP activo.", Some("red"), Some("http_cerrar(${1:srv})")),
    nat!("http_obtener", "http_obtener(url: texto) -> mapa<texto>", "Realiza una petición HTTP/HTTPS GET (requiere `pide red`).", Some("red"), Some("http_obtener(${1:\"https://ejemplo.com\"})")),
    nat!("http_enviar", "http_enviar(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto[, timeout_ms: entero]) -> mapa<texto>", "Realiza una petición HTTP/HTTPS configurable con timeout opcional (lanza error en fallos de red).", Some("red"), Some("http_enviar(${1:\"POST\"}, ${2:\"https://ejemplo.com\"}, ${3:{}}, ${4:\"{}\"})")),
    nat!("http_peticion", "http_peticion(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto[, timeout_ms: entero]) -> mapa<texto>", "Realiza una petición HTTP/HTTPS estructurada (`ok`, `estado`, `cuerpo`, `cabeceras`, `url_final`, `error`) sin abortar por fallos transitorios de red.", Some("red"), Some("http_peticion(${1:\"GET\"}, ${2:\"https://ejemplo.com\"}, ${3:{}}, ${4:\"\"})")),
    nat!("http_peticion_bytes", "http_peticion_bytes(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: bytes[, timeout_ms: entero]) -> mapa<texto>", "Realiza una petición HTTP/HTTPS estructurada enviando bytes crudos (ideal para cargas binarias o multipart/form-data con WASM).", Some("red"), Some("http_peticion_bytes(${1:\"PUT\"}, ${2:\"https://ejemplo.com\"}, ${3:{}}, ${4:datos})")),
    nat!("http_cache_activar", "http_cache_activar(srv: entero, max_entradas: entero, max_mb: entero)", "Activa la caché HTTP de borde Zero-WASM acotada por entradas y MiB (LRU) sobre un servidor HTTP/HTTPS.", Some("red"), Some("http_cache_activar(${1:srv}, ${2:1024}, ${3:32})")),
    nat!("http_responder_cache", "http_responder_cache(srv: entero, id: texto, estado: entero, cabeceras: mapa<texto>, cuerpo: texto, ttl_ms: entero)", "Responde con `X-Lux-Cache: MISS` y almacena los bytes HTTP en RAM para servir futuros GET/HEAD en Zero-WASM (`HIT`).", Some("red"), Some("http_responder_cache(${1:srv}, ${2:id}, ${3:200}, ${4:{}}, ${5:cuerpo}, ${6:30000})")),
    nat!("cache_invalidar", "cache_invalidar(srv: entero, ruta: texto) -> entero", "Invalida una ruta exacta en la caché HTTP de borde.", Some("red"), Some("cache_invalidar(${1:srv}, ${2:\"/ruta\"})")),
    nat!("cache_invalidar_prefijo", "cache_invalidar_prefijo(srv: entero, prefijo: texto) -> entero", "Invalida en bloque todas las rutas cacheadas que empiecen por el prefijo indicado.", Some("red"), Some("cache_invalidar_prefijo(${1:srv}, ${2:\"/api/\"})")),
    nat!("http_cache_estadisticas", "http_cache_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas de la caché HTTP: activo, entradas, bytes_usados, hits, misses, evicciones e invalidaciones.", Some("red"), Some("http_cache_estadisticas(${1:srv})")),
    nat!("http_servir_con", "http_servir_con(srv: entero, manejador: fn(mapa<texto>) -> vacio, workers: entero)", "Arranca un pool multi-núcleo de N instancias WASM aisladas para atender peticiones HTTP/HTTPS en paralelo real.", Some("red"), Some("http_servir_con(${1:srv}, ${2:manejar}, ${3:4})")),
    nat!("http_servir_detener", "http_servir_detener(srv: entero)", "Detiene ordenadamente un pool activo de workers HTTP/HTTPS tras drenar las peticiones en vuelo.", Some("red"), Some("http_servir_detener(${1:srv})")),
    nat!("http_workers_estadisticas", "http_workers_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas en tiempo real del pool multi-núcleo: activo, workers, procesadas, en_vuelo, errores y cola_rechazadas.", Some("red"), Some("http_workers_estadisticas(${1:srv})")),
    nat!("red_filtrar_con", "red_filtrar_con(srv: entero, filtro: fn(texto, texto) -> booleano)", "Vincula un filtro de firewall en bytecode WASM aislado (eBPF-Light) a un servidor HTTP/HTTPS/WS/TCP/TLS.", Some("red"), Some("red_filtrar_con(${1:srv}, ${2:mi_filtro})")),
    nat!("firewall_contar", "firewall_contar(clave: texto, ventana_ms: entero) -> entero", "Cuenta eventos en una ventana deslizante O(1) dentro del firewall WASM (ideal para rate-limiting por IP o endpoint).", Some("red"), Some("firewall_contar(${1:ip}, ${2:60000})")),
    nat!("firewall_banear", "firewall_banear(ip: texto, duracion_ms: entero)", "Banea una IP en el Fast-Path Nivel 0 de Rust durante `duracion_ms` sin invocar WASM.", Some("red"), Some("firewall_banear(${1:ip}, ${2:300000})")),
    nat!("red_filtro_estadisticas", "red_filtro_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas en vivo del firewall: activo, funcion, permitidas, bloqueadas, errores, ultimo_us y promedio_us.", Some("red"), Some("red_filtro_estadisticas(${1:srv})")),
    nat!("red_enrutar_con", "red_enrutar_con(srv: entero, enrutador: fn(texto, texto) -> texto, max_conexiones: entero)", "Arranca un Proxy Inverso / Edge Router L4/L7 en bytecode WASM aislado con Round-Robin, SNI passthrough y circuit breaker.", Some("red"), Some("red_enrutar_con(${1:srv}, ${2:enrutar}, ${3:128})")),
    nat!("enrutador_balancear", "enrutador_balancear(grupo: texto, backends_csv: texto) -> texto", "Selecciona el siguiente backend sano en Round-Robin O(1) dentro de `red_enrutar_con()`.", Some("red"), Some("enrutador_balancear(${1:\"api\"}, ${2:\"127.0.0.1:8081,127.0.0.1:8082\"})")),
    nat!("enrutador_sni", "enrutador_sni() -> texto", "Extrae el hostname SNI de un paquete TLS ClientHello sin descifrar el tráfico dentro de `red_enrutar_con()`.", Some("red"), Some("enrutador_sni()")),
    nat!("enrutador_sano", "enrutador_sano(destino: texto) -> booleano", "Consulta en O(1) si un backend está sano o en enfriamiento del circuit breaker.", Some("red"), Some("enrutador_sano(${1:destino})")),
    nat!("enrutador_detener", "enrutador_detener()", "Detiene ordenadamente el Edge Router actual drenando los túneles activos.", Some("red"), Some("enrutador_detener()")),
    nat!("red_enrutador_estadisticas", "red_enrutador_estadisticas(srv: entero) -> mapa<texto>", "Devuelve métricas del Edge Router: activo, funcion, enrutadas, bloqueadas, errores_backend, activas y bytes transferidos.", Some("red"), Some("red_enrutador_estadisticas(${1:srv})")),

    // --- Colas, Tareas, Observabilidad y Edge KV ---
    nat!("cola_crear", "cola_crear(nombre: texto, max_mensajes: entero, max_reintentos: entero)", "Crea una cola asíncrona acotada en RAM con reintentos exponenciales y Dead Letter Queue automática.", None, Some("cola_crear(${1:\"trabajos\"}, ${2:1000}, ${3:3})")),
    nat!("cola_enviar", "cola_enviar(nombre: texto, carga: texto) -> booleano", "Encola un mensaje en O(1) con backpressure; devuelve falso si la cola está llena.", None, Some("cola_enviar(${1:\"trabajos\"}, ${2:carga})")),
    nat!("cola_consumir_con", "cola_consumir_con(nombre: texto, manejador: fn(mapa<texto>) -> vacio, workers: entero)", "Inicia N consumidores WASM en segundo plano con reintentos automáticos y DLQ.", None, Some("cola_consumir_con(${1:\"trabajos\"}, ${2:procesar}, ${3:2})")),
    nat!("cola_dlq_leer", "cola_dlq_leer(nombre: texto, limite: entero) -> texto", "Devuelve en JSON los mensajes fallidos retenidos en la Dead Letter Queue.", None, Some("cola_dlq_leer(${1:\"trabajos\"}, ${2:50})")),
    nat!("cola_estadisticas", "cola_estadisticas(nombre: texto) -> mapa<texto>", "Devuelve métricas de la cola: pendientes, procesados, reintentos, dlq, rechazados y workers.", None, Some("cola_estadisticas(${1:\"trabajos\"})")),
    nat!("tarea_cada", "tarea_cada(nombre: texto, intervalo_ms: entero, fn: fn() -> vacio) -> entero", "Programa una tarea periódica en instancia WASM aislada y devuelve su ID.", Some("tiempo"), Some("tarea_cada(${1:\"latido\"}, ${2:5000}, ${3:ejecutar})")),
    nat!("tarea_detener", "tarea_detener(id: entero)", "Detiene una tarea periódica por su ID.", Some("tiempo"), Some("tarea_detener(${1:id})")),
    nat!("metricas_prometheus", "metricas_prometheus(srv: entero) -> texto", "Exporta métricas unificadas en formato Prometheus (`text/plain; version=0.0.4`) con prefijo `lux_*`.", Some("red"), Some("metricas_prometheus(${1:srv})")),
    nat!("traza_otlp_enviar", "traza_otlp_enviar(url: texto, servicio: texto, operacion: texto, duracion_ms: entero, attrs: mapa<texto>) -> booleano", "Envía un span en formato OTLP/HTTP JSON al endpoint indicado.", Some("red"), Some("traza_otlp_enviar(${1:url}, ${2:\"mi-servicio\"}, ${3:\"op\"}, ${4:10}, ${5:{}})")),
    nat!("kv_poner", "kv_poner(clave: texto, valor: texto, ttl_ms: entero)", "Guarda una clave en el Edge KV compartido con TTL opcional (`0` = sin expiración) y evicción LRU acotada.", None, Some("kv_poner(${1:\"clave\"}, ${2:valor}, ${3:0})")),
    nat!("kv_obtener", "kv_obtener(clave: texto) -> texto", "Lee una clave del Edge KV compartido en O(1); devuelve vacío si no existe o expiró.", None, Some("kv_obtener(${1:\"clave\"})")),
    nat!("kv_incrementar", "kv_incrementar(clave: texto, delta: entero, ttl_ms: entero) -> entero", "Incremento o decremento atómico thread-safe entre workers WASM.", None, Some("kv_incrementar(${1:\"contador\"}, ${2:1}, ${3:0})")),
    nat!("kv_cas", "kv_cas(clave: texto, esperado: texto, nuevo: texto, ttl_ms: entero) -> booleano", "Compare-And-Swap atómico para locks distribuidos e idempotencia entre workers.", None, Some("kv_cas(${1:\"lock\"}, ${2:esperado}, ${3:nuevo}, ${4:5000})")),
    nat!("kv_borrar", "kv_borrar(clave: texto) -> booleano", "Elimina una clave del Edge KV y libera su memoria.", None, Some("kv_borrar(${1:\"clave\"})")),
    nat!("kv_estadisticas", "kv_estadisticas() -> mapa<texto>", "Devuelve métricas del Edge KV: entradas, bytes_usados, hits, misses, expiradas y evicciones.", None, Some("kv_estadisticas()")),

    // --- MQTT ---
    nat!("mqtt_conectar", "mqtt_conectar(url: texto, cliente_id: texto, usuario: texto, clave: texto) -> entero", "Conecta a un broker MQTT 3.1.1 por TCP o TLS (`mqtt://`, `mqtts://`, `tls://` o `host:puerto`; requiere `pide red`).", Some("red"), Some("mqtt_conectar(${1:\"mqtt://127.0.0.1:1883\"}, ${2:\"lux-cli\"}, ${3:\"\"}, ${4:\"\"})")),
    nat!("mqtt_conectar_opciones", "mqtt_conectar_opciones(url: texto, cliente_id: texto, usuario: texto, clave: texto, opciones_json: texto) -> entero", "Conecta a un broker MQTT 3.1.1 / 5.0 con opciones JSON (`keepalive_seg`, `sesion_limpia`, `lwt_topico`, `version`; requiere `pide red`).", Some("red"), Some("mqtt_conectar_opciones(${1:url}, ${2:cliente_id}, ${3:\"\"}, ${4:\"\"}, ${5:\"{}\"})")),
    nat!("mqtt_publicar", "mqtt_publicar(id: entero, tema: texto, mensaje: texto) -> booleano", "Publica un mensaje MQTT con QoS 0 y sin retención (requiere `pide red`).", Some("red"), Some("mqtt_publicar(${1:id}, ${2:\"sensores/temp\"}, ${3:mensaje})")),
    nat!("mqtt_publicar_opciones", "mqtt_publicar_opciones(id: entero, tema: texto, mensaje: texto, qos: entero, retenido: booleano) -> booleano", "Publica un mensaje MQTT especificando QoS (0 o 1) y bandera `retenido` (requiere `pide red`).", Some("red"), Some("mqtt_publicar_opciones(${1:id}, ${2:tema}, ${3:mensaje}, ${4:1}, ${5:falso})")),
    nat!("mqtt_suscribir", "mqtt_suscribir(id: entero, filtro_tema: texto, qos: entero) -> booleano", "Suscribe el cliente MQTT a un filtro de tema con QoS 0 o 1 y valida el SUBACK (requiere `pide red`).", Some("red"), Some("mqtt_suscribir(${1:id}, ${2:\"sensores/#\"}, ${3:1})")),
    nat!("mqtt_desuscribir", "mqtt_desuscribir(id: entero, filtro_tema: texto) -> booleano", "Cancela la suscripción a un filtro de tema MQTT y espera UNSUBACK (requiere `pide red`).", Some("red"), Some("mqtt_desuscribir(${1:id}, ${2:\"sensores/#\"})")),
    nat!("mqtt_recibir", "mqtt_recibir(id: entero, timeout_ms: entero) -> texto", "Recibe el siguiente mensaje MQTT como JSON (`{\"tema\",\"mensaje\",\"qos\",\"retenido\"}`) o `\"\"` al expirar `timeout_ms`.", Some("red"), Some("mqtt_recibir(${1:id}, ${2:5000})")),
    nat!("mqtt_ping", "mqtt_ping(id: entero) -> booleano", "Envía PINGREQ y espera PINGRESP para verificar la sesión MQTT activa (requiere `pide red`).", Some("red"), Some("mqtt_ping(${1:id})")),
    nat!("mqtt_reconectar", "mqtt_reconectar(id: entero) -> booleano", "Reabre la conexión MQTT reutilizando credenciales, opciones LWT/keepalive y re-suscribiendo tópicos activos.", Some("red"), Some("mqtt_reconectar(${1:id})")),
    nat!("mqtt_cerrar", "mqtt_cerrar(id: entero) -> booleano", "Envía DISCONNECT y cierra ordenadamente la sesión MQTT (requiere `pide red`).", Some("red"), Some("mqtt_cerrar(${1:id})")),

    // --- TCP / TLS / WebSockets ---
    nat!("tcp_escuchar", "tcp_escuchar(direccion: texto) -> entero", "Abre un socket TCP servidor en `host:puerto` (requiere `pide red`).", Some("red"), Some("tcp_escuchar(${1:\"127.0.0.1:9000\"})")),
    nat!("tcp_puerto", "tcp_puerto(srv: entero) -> entero", "Devuelve el puerto local asignado a un servidor TCP.", Some("red"), Some("tcp_puerto(${1:srv})")),
    nat!("tcp_aceptar", "tcp_aceptar(srv: entero) -> entero", "Acepta una nueva conexión TCP entrante y devuelve su manejador.", Some("red"), Some("tcp_aceptar(${1:srv})")),
    nat!("tcp_conectar", "tcp_conectar(destino: texto) -> entero", "Abre una conexión TCP cliente hacia `host:puerto` (requiere `pide red`).", Some("red"), Some("tcp_conectar(${1:\"127.0.0.1:9000\"})")),
    nat!("tcp_leer", "tcp_leer(conn: entero, max_bytes: entero) -> bytes", "Lee hasta `max_bytes` de una conexión TCP.", Some("red"), Some("tcp_leer(${1:conn}, ${2:4096})")),
    nat!("tcp_escribir", "tcp_escribir(conn: entero, datos: bytes) -> entero", "Escribe bytes sobre una conexión TCP y devuelve los bytes enviados.", Some("red"), Some("tcp_escribir(${1:conn}, ${2:datos})")),
    nat!("tcp_timeout", "tcp_timeout(conn: entero, timeout_ms: entero)", "Configura el timeout de lectura/escritura en milisegundos de una conexión TCP.", Some("red"), Some("tcp_timeout(${1:conn}, ${2:5000})")),
    nat!("tcp_puente", "tcp_puente(conn_a: entero, conn_b: entero) -> booleano", "Crea un puente bidireccional entre dos conexiones TCP.", Some("red"), Some("tcp_puente(${1:conn_a}, ${2:conn_b})")),
    nat!("tcp_cerrar", "tcp_cerrar(handle: entero)", "Cierra una conexión o servidor TCP.", Some("red"), Some("tcp_cerrar(${1:handle})")),
    nat!("tls_escuchar", "tls_escuchar(direccion: texto, cert_pem: texto, clave_pem: texto) -> entero", "Abre un servidor TLS con certificado y clave PEM (requiere `pide red`).", Some("red"), Some("tls_escuchar(${1:\"127.0.0.1:9443\"}, ${2:cert_pem}, ${3:clave_pem})")),
    nat!("tls_aceptar", "tls_aceptar(srv: entero) -> entero", "Acepta una conexión TLS entrante autenticada.", Some("red"), Some("tls_aceptar(${1:srv})")),
    nat!("tls_conectar", "tls_conectar(host: texto, puerto: entero) -> entero", "Abre una conexión cliente TLS verificando certificados raíz con rustls (requiere `pide red`).", Some("red"), Some("tls_conectar(${1:\"ejemplo.com\"}, ${2:443})")),
    nat!("ws_escuchar", "ws_escuchar(direccion: texto) -> entero", "Inicia un servidor WebSocket en `host:puerto` (requiere `pide red`).", Some("red"), Some("ws_escuchar(${1:\"127.0.0.1:8081\"})")),
    nat!("ws_puerto", "ws_puerto(srv: entero) -> entero", "Devuelve el puerto TCP asignado a un servidor WebSocket.", Some("red"), Some("ws_puerto(${1:srv})")),
    nat!("ws_aceptar", "ws_aceptar(srv: entero) -> entero", "Acepta una nueva conexión WebSocket entrante.", Some("red"), Some("ws_aceptar(${1:srv})")),
    nat!("ws_conectar", "ws_conectar(url: texto) -> entero", "Conecta como cliente WebSocket (`ws://` o `wss://`; requiere `pide red`).", Some("red"), Some("ws_conectar(${1:\"wss://ejemplo.com/ws\"})")),
    nat!("ws_enviar", "ws_enviar(conn: entero, texto: texto) -> booleano", "Envía una trama de texto por WebSocket.", Some("red"), Some("ws_enviar(${1:conn}, ${2:mensaje})")),
    nat!("ws_enviar_bytes", "ws_enviar_bytes(conn: entero, datos: bytes) -> booleano", "Envía una trama binaria por WebSocket.", Some("red"), Some("ws_enviar_bytes(${1:conn}, ${2:datos})")),
    nat!("ws_recibir", "ws_recibir(conn: entero) -> texto", "Recibe el siguiente mensaje de texto por WebSocket.", Some("red"), Some("ws_recibir(${1:conn})")),
    nat!("ws_recibir_bytes", "ws_recibir_bytes(conn: entero) -> bytes", "Recibe el siguiente mensaje binario por WebSocket.", Some("red"), Some("ws_recibir_bytes(${1:conn})")),
    nat!("ws_puente_tcp", "ws_puente_tcp(ws_conn: entero, tcp_conn: entero) -> booleano", "Enlaza bidireccionalmente un túnel WebSocket con una conexión TCP.", Some("red"), Some("ws_puente_tcp(${1:ws_conn}, ${2:tcp_conn})")),
    nat!("ws_cerrar", "ws_cerrar(handle: entero)", "Cierra una conexión o servidor WebSocket.", Some("red"), Some("ws_cerrar(${1:handle})")),

    // --- Microkernel incrustado (`pide kernel`) ---
    nat!("kernel_mi_pid", "kernel_mi_pid() -> entero", "Devuelve el PID monotónico propio dentro del microkernel Lux (requiere `pide kernel`).", Some("kernel"), Some("kernel_mi_pid()")),
    nat!("kernel_lanzar", "kernel_lanzar(direccion: texto, codigo_o_ruta: texto, max_fuel: entero, politica: texto) -> entero", "Lanza un proceso WASM aislado bajo `lux://proc/<nombre>` con cuota de fuel y política (`nunca`, `si_falla`, `siempre`).", Some("kernel"), Some("kernel_lanzar(${1:\"lux://proc/worker\"}, ${2:codigo}, ${3:1000000}, ${4:\"si_falla\"})")),
    nat!("kernel_detener", "kernel_detener(destino: texto) -> booleano", "Detiene un proceso por dirección lógica o `@pid` y reclama sus segmentos de memoria.", Some("kernel"), Some("kernel_detener(${1:\"lux://proc/worker\"})")),
    nat!("kernel_recargar", "kernel_recargar(destino: texto, nuevo_codigo: texto, fuel: entero) -> entero", "Recarga en caliente (hot-swap atómico sin caída) un proceso vivo en `destino`, preservando buzón pendiente, handles IPC y segmentos `lux://mem/*` con rollback automático si falla.", Some("kernel"), Some("kernel_recargar(${1:\"lux://proc/worker\"}, ${2:nuevo_codigo}, ${3:1000000})")),
    nat!("kernel_montar", "kernel_montar(alias: texto, destino: texto)", "Monta un alias o prefijo lógico estilo Plan 9 hacia otra dirección `lux://` o `@pid`.", Some("kernel"), Some("kernel_montar(${1:\"lux://alias\"}, ${2:\"lux://proc/worker\"})")),
    nat!("kernel_desmontar", "kernel_desmontar(alias: texto) -> booleano", "Elimina un alias montado en la tabla de direccionamiento del kernel.", Some("kernel"), Some("kernel_desmontar(${1:\"lux://alias\"})")),
    nat!("kernel_enviar", "kernel_enviar(destino: texto, asunto: texto, carga: texto) -> booleano", "Envía un mensaje IPC asíncrono al buzón acotado del destino (devuelve `falso` por backpressure si está lleno).", Some("kernel"), Some("kernel_enviar(${1:destino}, ${2:\"evento\"}, ${3:carga})")),
    nat!("kernel_recibir", "kernel_recibir(timeout_ms: entero) -> mapa<texto>", "Recibe el siguiente mensaje IPC del buzón propio (`origen`, `asunto`, `carga`, `corr_id`).", Some("kernel"), Some("kernel_recibir(${1:5000})")),
    nat!("kernel_llamar", "kernel_llamar(destino: texto, asunto: texto, carga: texto, timeout_ms: entero) -> texto", "Ejecuta una llamada RPC síncrona correlacionada con timeout y protección anti-deadlock.", Some("kernel"), Some("kernel_llamar(${1:destino}, ${2:\"consultar\"}, ${3:carga}, ${4:5000})")),
    nat!("kernel_responder", "kernel_responder(corr_id: entero, carga: texto) -> booleano", "Responde a una llamada RPC síncrona identificada por `corr_id`.", Some("kernel"), Some("kernel_responder(${1:corr_id}, ${2:carga})")),
    nat!("kernel_abrir", "kernel_abrir(destino: texto) -> entero", "Resuelve una dirección del microkernel una sola vez y devuelve un descriptor numérico O(1) (>0).", Some("kernel"), Some("kernel_abrir(${1:\"lux://proc/worker\"})")),
    nat!("kernel_cerrar", "kernel_cerrar(handle: entero) -> booleano", "Cierra un descriptor numérico IPC abierto con `kernel_abrir()` para liberar su slot.", Some("kernel"), Some("kernel_cerrar(${1:handle})")),
    nat!("kernel_enviar_id", "kernel_enviar_id(handle: entero, op: entero, carga: texto) -> booleano", "Envía un mensaje IPC asíncrono en O(1) usando un descriptor numérico y un código de operación.", Some("kernel"), Some("kernel_enviar_id(${1:handle}, ${2:1}, ${3:carga})")),
    nat!("kernel_llamar_id", "kernel_llamar_id(handle: entero, op: entero, carga: texto, timeout_ms: entero) -> texto", "Ejecuta una llamada RPC síncrona en O(1) usando un descriptor numérico y un código de operación.", Some("kernel"), Some("kernel_llamar_id(${1:handle}, ${2:1}, ${3:carga}, ${4:5000})")),
    nat!("kernel_mem_crear", "kernel_mem_crear(direccion: texto, tamano: entero)", "Crea un segmento de memoria compartida acotado en `lux://mem/<nombre>`.", Some("kernel"), Some("kernel_mem_crear(${1:\"lux://mem/frame\"}, ${2:4096})")),
    nat!("kernel_mem_otorgar", "kernel_mem_otorgar(direccion: texto, destino_pid: entero, escritura: booleano)", "Otorga acceso de lectura o lectura/escritura sobre `lux://mem/<nombre>` a otro PID.", Some("kernel"), Some("kernel_mem_otorgar(${1:\"lux://mem/frame\"}, ${2:pid}, ${3:falso})")),
    nat!("kernel_mem_otorgar_modo", "kernel_mem_otorgar_modo(direccion: texto, destino_pid: entero, modo: texto)", "Otorga permisos granulares ('r', 'w', 'rw' o 'ninguno') sobre un segmento compartido.", Some("kernel"), Some("kernel_mem_otorgar_modo(${1:\"lux://mem/frame\"}, ${2:pid}, ${3:\"r\"})")),
    nat!("kernel_mem_escribir", "kernel_mem_escribir(direccion: texto, offset: entero, datos: bytes) -> entero", "Escribe bytes en un segmento compartido y devuelve su nueva versión atómica.", Some("kernel"), Some("kernel_mem_escribir(${1:\"lux://mem/frame\"}, ${2:0}, ${3:datos})")),
    nat!("kernel_mem_leer", "kernel_mem_leer(direccion: texto, offset: entero, longitud: entero) -> bytes", "Lee bytes desde un segmento `lux://mem/<nombre>` autorizado.", Some("kernel"), Some("kernel_mem_leer(${1:\"lux://mem/frame\"}, ${2:0}, ${3:64})")),
    nat!("kernel_mem_liberar", "kernel_mem_liberar(direccion: texto) -> booleano", "Libera explícitamente un segmento de memoria compartida propiedad del proceso.", Some("kernel"), Some("kernel_mem_liberar(${1:\"lux://mem/frame\"})")),
    nat!("kernel_mem_presentar", "kernel_mem_presentar(direccion: texto) -> entero", "Publica el back buffer al front buffer de forma atómica, calcula el delta LMDF y despierta lectores.", Some("kernel"), Some("kernel_mem_presentar(${1:\"lux://mem/frame\"})")),
    nat!("kernel_mem_esperar", "kernel_mem_esperar(direccion: texto, version: entero, timeout_ms: entero) -> entero", "Espera sin consumo de CPU hasta que el segmento supere la versión indicada o expire el timeout.", Some("kernel"), Some("kernel_mem_esperar(${1:\"lux://mem/frame\"}, ${2:ver}, ${3:1000})")),
    nat!("kernel_mem_delta", "kernel_mem_delta(direccion: texto, desde_version: entero) -> bytes", "Devuelve el paquete binario LMDF (delta por bloques o fotograma completo) desde la versión dada.", Some("kernel"), Some("kernel_mem_delta(${1:\"lux://mem/frame\"}, ${2:ver})")),
    nat!("kernel_inspeccionar", "kernel_inspeccionar(direccion: texto) -> texto", "Consulta en JSON el `/proc` virtual del microkernel (`lux://sistema/procesos`, `montajes`, `memoria`, `eventos`, `resumen`).", Some("kernel"), Some("kernel_inspeccionar(${1:\"lux://sistema/resumen\"})")),

    // --- Ecosistema LuxNet (`pide luxnet`) ---
    nat!("luxnet_mi_id", "luxnet_mi_id() -> texto", "Devuelve la identidad Ed25519 soberana (`@clave_hex`) del nodo actual.", Some("luxnet"), Some("luxnet_mi_id()")),
    nat!("luxnet_escuchar", "luxnet_escuchar(direccion: texto) -> entero", "Abre un servidor LXP en `host:puerto` o detrás de NAT con `relay://host:puerto`.", Some("luxnet"), Some("luxnet_escuchar(${1:\"127.0.0.1:9443\"})")),
    nat!("luxnet_puerto", "luxnet_puerto(srv_id: entero) -> entero", "Devuelve el puerto TCP asignado a un servidor LuxNet (`0` si usa `relay://`).", Some("luxnet"), Some("luxnet_puerto(${1:srv_id})")),
    nat!("luxnet_aceptar", "luxnet_aceptar(srv_id: entero, timeout_ms: entero) -> entero", "Acepta una conexión LXP full-duplex autenticada (`0` si expira el timeout).", Some("luxnet"), Some("luxnet_aceptar(${1:srv_id}, ${2:5000})")),
    nat!("luxnet_conectar", "luxnet_conectar(destino: texto) -> entero", "Conecta por LXP a `host:puerto`, `lux://nombre.lux`, `lux://@id@ep` o `relay://ep/@id`.", Some("luxnet"), Some("luxnet_conectar(${1:\"127.0.0.1:9443\"})")),
    nat!("luxnet_enviar", "luxnet_enviar(conn_id: entero, verbo: texto, id_flujo: entero, ruta: texto, tipo: texto, datos: bytes) -> booleano", "Envía una petición LXP (`OBTENER`, `ENVIAR`, `SUSCRIBIR`, `INVOCAR`) por el canal emisor.", Some("luxnet"), Some("luxnet_enviar(${1:conn_id}, ${2:\"ENVIAR\"}, ${3:1}, ${4:\"/ruta\"}, ${5:\"application/octet-stream\"}, ${6:datos})")),
    nat!("luxnet_recibir", "luxnet_recibir(conn_id: entero, timeout_ms: entero) -> mapa<texto>", "Recibe una petición LXP en el canal receptor sin bloquear envíos concurrentes.", Some("luxnet"), Some("luxnet_recibir(${1:conn_id}, ${2:5000})")),
    nat!("luxnet_responder", "luxnet_responder(conn_id: entero, id_flujo: entero, codigo: entero, tipo: texto, datos: bytes) -> booleano", "Envía una respuesta LXP con código de estado (`20`=Ok, `21`=Evento, `22`=FinFlujo).", Some("luxnet"), Some("luxnet_responder(${1:conn_id}, ${2:id_flujo}, ${3:20}, ${4:\"text/plain\"}, ${5:datos})")),
    nat!("luxnet_emitir", "luxnet_emitir(conn_id: entero, id_flujo: entero, tipo: texto, datos: bytes) -> booleano", "Emite un evento LXP (estado 21) en un flujo suscrito (ideal para deltas LMDF).", Some("luxnet"), Some("luxnet_emitir(${1:conn_id}, ${2:id_flujo}, ${3:\"application/octet-stream\"}, ${4:datos})")),
    nat!("luxnet_recibir_respuesta", "luxnet_recibir_respuesta(conn_id: entero, timeout_ms: entero) -> mapa<texto>", "Recibe una respuesta o evento LXP en el cliente.", Some("luxnet"), Some("luxnet_recibir_respuesta(${1:conn_id}, ${2:5000})")),
    nat!("luxnet_cuerpo_bytes", "luxnet_cuerpo_bytes(conn_id: entero) -> bytes", "Devuelve los bytes crudos de la última petición o respuesta recibida en `conn_id`.", Some("luxnet"), Some("luxnet_cuerpo_bytes(${1:conn_id})")),
    nat!("luxnet_cerrar", "luxnet_cerrar(handle_id: entero) -> booleano", "Cierra una conexión o servidor LuxNet.", Some("luxnet"), Some("luxnet_cerrar(${1:handle_id})")),
    nat!("luxnet_sala_unir", "luxnet_sala_unir(sala: texto, conn_id: entero, id_flujo: entero) -> booleano", "Suscribe una conexión LXP a una sala de difusión multi-cliente sin bloqueo entre visores.", Some("luxnet"), Some("luxnet_sala_unir(${1:\"general\"}, ${2:conn_id}, ${3:id_flujo})")),
    nat!("luxnet_sala_salir", "luxnet_sala_salir(sala: texto, conn_id: entero) -> booleano", "Retira una conexión de una sala de difusión LuxNet.", Some("luxnet"), Some("luxnet_sala_salir(${1:\"general\"}, ${2:conn_id})")),
    nat!("luxnet_sala_difundir", "luxnet_sala_difundir(sala: texto, tipo: texto, datos: bytes) -> entero", "Difunde un evento binario (como un delta LMDF) en paralelo a todos los suscriptores de la sala.", Some("luxnet"), Some("luxnet_sala_difundir(${1:\"general\"}, ${2:\"application/octet-stream\"}, ${3:datos})")),
    nat!("luxnet_sala_recibir", "luxnet_sala_recibir(sala: texto, timeout_ms: entero) -> mapa<texto>", "Recibe el siguiente evento de entrada de cualquier cliente de la sala (incluye `conn_id` y desconexiones).", Some("luxnet"), Some("luxnet_sala_recibir(${1:\"general\"}, ${2:5000})")),
    nat!("luxnet_sala_contar", "luxnet_sala_contar(sala: texto) -> entero", "Devuelve el número de clientes activos conectados en la sala.", Some("luxnet"), Some("luxnet_sala_contar(${1:\"general\"})")),

    // --- Puente políglota (`pide puente`) ---
    nat!("puente_disponible", "puente_disponible(runtime: texto) -> booleano", "Verifica si un runtime externo está autorizado por `pide puente` y disponible en PATH.", Some("puente"), Some("puente_disponible(${1:\"python3\"})")),
    nat!("puente_ejecutar", "puente_ejecutar(runtime: texto, args: lista<texto>, entrada: texto, timeout_ms: entero) -> mapa<texto>", "Ejecuta un comando externo autorizado sin shell, con entorno limpio, stdin y timeout.", Some("puente"), Some("puente_ejecutar(${1:\"python3\"}, [${2:\"-c\"}, ${3:\"print(1)\"}], ${4:\"\"}, ${5:5000})")),
    nat!("puente_lanzar", "puente_lanzar(uri: texto, runtime: texto, args: lista<texto>[, politica: texto]) -> entero", "Lanza un trabajador externo persistente conectado al microkernel por NDJSON con auto-recuperación.", Some("puente"), Some("puente_lanzar(${1:\"lux://puente/py\"}, ${2:\"python3\"}, [${3:\"worker.py\"}])")),
    nat!("puente_llamar", "puente_llamar(uri: texto, asunto: texto, carga: texto, timeout_ms: entero) -> mapa<texto>", "Envía una petición RPC correlacionada a un trabajador puente persistente.", Some("puente"), Some("puente_llamar(${1:\"lux://puente/py\"}, ${2:\"calcular\"}, ${3:carga}, ${4:5000})")),
    nat!("puente_detener", "puente_detener(uri: texto) -> booleano", "Detiene un trabajador externo del puente y lo da de baja en el microkernel.", Some("puente"), Some("puente_detener(${1:\"lux://puente/py\"})")),
    nat!("puente_estado", "puente_estado(uri: texto) -> mapa<texto>", "Devuelve el estado de supervisión del trabajador puente (activo, estado, pid, reinicios, backoff_ms, ultimo_error).", Some("puente"), Some("puente_estado(${1:\"lux://puente/py\"})")),

    // --- Docker Engine API (`pide docker`) ---
    nat!("docker_ping", "docker_ping(endpoint: texto) -> booleano", "Verifica conectividad con un Docker Engine (`unix:///var/run/docker.sock` o `tcp://host:2375`).", Some("docker"), Some("docker_ping(${1:\"unix:///var/run/docker.sock\"})")),
    nat!("docker_listar", "docker_listar(endpoint: texto, todos: booleano) -> texto", "Devuelve el JSON de contenedores activos (o todos) del Docker Engine.", Some("docker"), Some("docker_listar(${1:\"unix:///var/run/docker.sock\"}, ${2:falso})")),
    nat!("docker_ejecutar", "docker_ejecutar(endpoint: texto, imagen: texto, cmd: lista<texto>, env: lista<texto>, timeout_ms: entero) -> mapa<texto>", "Crea, ejecuta, espera y limpia un contenedor OCI cuya imagen esté autorizada por `pide docker`.", Some("docker"), Some("docker_ejecutar(${1:\"unix:///var/run/docker.sock\"}, ${2:\"alpine:latest\"}, [${3:\"echo\"}, ${4:\"ok\"}], [], ${5:10000})")),
    nat!("docker_logs", "docker_logs(endpoint: texto, contenedor_id: texto, ultimas: entero) -> texto", "Lee los logs stdout/stderr de un contenedor desempaquetando el framing multiplexado de Docker.", Some("docker"), Some("docker_logs(${1:\"unix:///var/run/docker.sock\"}, ${2:contenedor_id}, ${3:100})")),
    nat!("docker_detener", "docker_detener(endpoint: texto, contenedor_id: texto) -> booleano", "Envía una orden de detención limpia a un contenedor Docker.", Some("docker"), Some("docker_detener(${1:\"unix:///var/run/docker.sock\"}, ${2:contenedor_id})")),
];

pub fn entradas() -> &'static [EntradaDiccionario] {
    ENTRADAS
}

pub fn buscar(nombre: &str) -> Option<&'static EntradaDiccionario> {
    ENTRADAS.iter().find(|e| e.nombre == nombre)
}

#[allow(dead_code)]
pub fn capacidades() -> impl Iterator<Item = &'static EntradaDiccionario> {
    ENTRADAS
        .iter()
        .filter(|e| e.categoria == CategoriaDiccionario::Capacidad)
}

#[allow(dead_code)]
pub fn distancia_levenshtein(a: &str, b: &str) -> usize {
    let va: Vec<char> = a.chars().collect();
    let vb: Vec<char> = b.chars().collect();
    let m = va.len();
    let n = vb.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr = vec![0usize; n + 1];
    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let costo = usize::from(va[i - 1] != vb[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + costo);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[n]
}

#[allow(dead_code)]
pub fn sugerir_similares(
    palabra: &str,
    max_distancia: usize,
    limite: usize,
) -> Vec<&'static EntradaDiccionario> {
    let mut candidatas: Vec<(usize, &'static EntradaDiccionario)> = ENTRADAS
        .iter()
        .filter_map(|e| {
            let d = distancia_levenshtein(palabra, e.nombre);
            if d > 0 && d <= max_distancia {
                Some((d, e))
            } else {
                None
            }
        })
        .collect();
    candidatas.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.nombre.cmp(b.1.nombre)));
    candidatas
        .into_iter()
        .take(limite)
        .map(|(_, e)| e)
        .collect()
}

#[allow(dead_code)]
pub fn extraer_parametros(firma: &str) -> Vec<&str> {
    let Some(inicio) = firma.find('(') else {
        return Vec::new();
    };
    let resto = &firma[inicio + 1..];
    let mut profundidad = 0usize;
    let mut fin = None;
    for (idx, c) in resto.char_indices() {
        match c {
            '(' => profundidad += 1,
            ')' => {
                if profundidad == 0 {
                    fin = Some(idx);
                    break;
                }
                profundidad -= 1;
            }
            _ => {}
        }
    }
    let Some(fin_idx) = fin else {
        return Vec::new();
    };
    let interior = resto[..fin_idx].trim();
    if interior.is_empty() {
        return Vec::new();
    }

    let mut resultado = Vec::new();
    let mut inicio_arg = 0usize;
    let mut prof_ang = 0usize;
    let mut prof_par = 0usize;
    for (idx, c) in interior.char_indices() {
        match c {
            '<' => prof_ang += 1,
            '>' => prof_ang = prof_ang.saturating_sub(1),
            '(' => prof_par += 1,
            ')' => prof_par = prof_par.saturating_sub(1),
            ',' if prof_ang == 0 && prof_par == 0 => {
                let parte = interior[inicio_arg..idx].trim();
                if !parte.is_empty() {
                    resultado.push(parte);
                }
                inicio_arg = idx + 1;
            }
            _ => {}
        }
    }
    let ultima = interior[inicio_arg..].trim();
    if !ultima.is_empty() {
        resultado.push(ultima);
    }
    resultado
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_diccionario_sin_duplicados_ni_vacios() {
        let mut vistos = HashSet::new();
        for e in entradas() {
            assert!(!e.nombre.is_empty(), "Entrada con nombre vacío");
            assert!(
                vistos.insert(e.nombre),
                "Entrada duplicada en diccionario: {}",
                e.nombre
            );
            assert!(!e.firma.is_empty(), "Firma vacía en {}", e.nombre);
            assert!(!e.doc.is_empty(), "Documentación vacía en {}", e.nombre);
        }
        assert!(entradas().len() >= 220, "Catálogo inesperadamente pequeño");
    }

    #[test]
    fn test_diccionario_cubre_nativas_y_capacidades_de_verificador() {
        let requeridas = [
            "a_bytes",
            "a_decimal",
            "a_entero",
            "a_texto",
            "afirmar",
            "afirmar_igual",
            "agregar",
            "agregar_archivo",
            "ahora_ms",
            "aleatorio_bytes",
            "archivos",
            "base64_codificar",
            "base64_decodificar",
            "base64url_codificar",
            "base64url_decodificar",
            "base_datos",
            "borrar_archivo",
            "cache_invalidar",
            "cache_invalidar_prefijo",
            "claves",
            "cola_consumir_con",
            "cola_crear",
            "cola_dlq_leer",
            "cola_enviar",
            "cola_estadisticas",
            "consola",
            "contiene",
            "crear_carpeta",
            "cripto",
            "db_abrir",
            "db_confirmar",
            "db_consultar",
            "db_consultar_uno",
            "db_ejecutar",
            "db_iniciar",
            "db_revertir",
            "db_ultimo_id",
            "docker",
            "docker_ejecutar",
            "docker_listar",
            "docker_logs",
            "docker_ping",
            "dormir",
            "ejecutar_comando",
            "ejecutar_shell",
            "eliminar",
            "enrutador_balancear",
            "enrutador_detener",
            "enrutador_sano",
            "enrutador_sni",
            "entorno",
            "escribir_archivo",
            "escribir_bytes",
            "estado",
            "estado_borrar",
            "estado_existe",
            "estado_guardar",
            "estado_leer",
            "existe_archivo",
            "firewall_banear",
            "firewall_contar",
            "hex_codificar",
            "hex_decodificar",
            "hmac_sha256",
            "hmac_sha256_bytes",
            "http_aceptar",
            "http_cache_activar",
            "http_cache_estadisticas",
            "http_cerrar",
            "http_enviar",
            "http_escuchar",
            "http_obtener",
            "http_peticion",
            "http_peticion_bytes",
            "http_puerto",
            "http_responder",
            "http_responder_cache",
            "http_servir_con",
            "http_servir_detener",
            "http_workers_estadisticas",
            "kernel",
            "kernel_abrir",
            "kernel_cerrar",
            "kernel_desmontar",
            "kernel_detener",
            "kernel_enviar",
            "kernel_enviar_id",
            "kernel_lanzar",
            "kernel_llamar",
            "kernel_llamar_id",
            "kernel_mem_crear",
            "kernel_mem_delta",
            "kernel_mem_escribir",
            "kernel_mem_esperar",
            "kernel_mem_leer",
            "kernel_mem_liberar",
            "kernel_mem_otorgar",
            "kernel_mem_otorgar_modo",
            "kernel_mem_presentar",
            "kernel_mi_pid",
            "kernel_montar",
            "kernel_recargar",
            "kernel_recibir",
            "kernel_responder",
            "kv_borrar",
            "kv_cas",
            "kv_estadisticas",
            "kv_incrementar",
            "kv_obtener",
            "kv_poner",
            "leer_archivo",
            "leer_bytes",
            "listar_carpeta",
            "longitud",
            "luxnet",
            "luxnet_aceptar",
            "luxnet_cerrar",
            "luxnet_conectar",
            "luxnet_cuerpo_bytes",
            "luxnet_emitir",
            "luxnet_enviar",
            "luxnet_escuchar",
            "luxnet_mi_id",
            "luxnet_puerto",
            "luxnet_recibir",
            "luxnet_recibir_respuesta",
            "luxnet_responder",
            "luxnet_sala_difundir",
            "luxnet_sala_recibir",
            "luxnet_sala_salir",
            "luxnet_sala_unir",
            "metricas_prometheus",
            "mqtt_conectar",
            "mqtt_conectar_opciones",
            "mqtt_desuscribir",
            "mqtt_ping",
            "mqtt_publicar",
            "mqtt_publicar_opciones",
            "mqtt_recibir",
            "mqtt_reconectar",
            "mqtt_suscribir",
            "puente",
            "puente_detener",
            "puente_disponible",
            "puente_ejecutar",
            "puente_lanzar",
            "puente_llamar",
            "red",
            "red_enrutador_estadisticas",
            "red_enrutar_con",
            "red_filtrar_con",
            "red_filtro_estadisticas",
            "sacar",
            "sha256",
            "sha256_bytes",
            "sistema",
            "tarea_cada",
            "tcp_aceptar",
            "tcp_cerrar",
            "tcp_conectar",
            "tcp_escribir",
            "tcp_escuchar",
            "tcp_leer",
            "tcp_puente",
            "tcp_puerto",
            "tcp_timeout",
            "cronos",
            "cronos_elegir",
            "cronos_exigir",
            "cronos_puntuar",
            "cronos_universo",
            "teclado",
            "tiempo",
            "tls_aceptar",
            "tls_conectar",
            "tls_escuchar",
            "traza_otlp_enviar",
            "uuid_v4",
            "ws_aceptar",
            "ws_cerrar",
            "ws_conectar",
            "ws_enviar",
            "ws_enviar_bytes",
            "ws_escuchar",
            "ws_puente_tcp",
            "ws_puerto",
            "ws_recibir",
            "ws_recibir_bytes",
        ];
        let faltantes: Vec<&str> = requeridas
            .iter()
            .copied()
            .filter(|n| buscar(n).is_none())
            .collect();
        assert!(
            faltantes.is_empty(),
            "Faltan entradas del verificador en src/diccionario.rs: {:?}",
            faltantes
        );
        assert_eq!(capacidades().count(), 15);
    }

    #[test]
    fn test_sugerencias_y_parametros() {
        let sugs = sugerir_similares("http_petision", 2, 3);
        assert_eq!(sugs.first().map(|e| e.nombre), Some("http_peticion"));

        let params = extraer_parametros(
            "http_peticion(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto) -> mapa<texto>",
        );
        assert_eq!(params.len(), 4);
        assert_eq!(params[2], "cabeceras: mapa<texto>");
    }
}
