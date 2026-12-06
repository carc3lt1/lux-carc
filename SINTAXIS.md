# Diccionario de Sintaxis — Lux v2.5.0

Referencia completa del lenguaje **Lux** (generada directamente desde `src/lux.pest` y `src/verificador.rs`). Lux no usa punto y coma (`;`) al final de las sentencias y utiliza bloques con llaves `{ ... }`.

---

## 1. Comentarios y palabras reservadas

```lux
// Los comentarios de una línea inician con doble barra
```

### Palabras clave reservadas (no pueden usarse como nombres de variables o funciones)

| Categoría | Palabras reservadas |
| :--- | :--- |
| **Capacidades y módulos** | `pide`, `importar` |
| **Declaraciones** | `sea`, `funcion`, `estructura` |
| **Salida** | `muestra` |
| **Control de flujo** | `si`, `sino`, `coincidir`, `mientras`, `para`, `en`, `retorna`, `romper`, `continuar` |
| **Excepciones** | `intentar`, `capturar`, `lanzar` |
| **Lógica y booleanos** | `verdadero`, `falso`, `y`, `o`, `no` |
| **Tipos integrados** | `entero`, `decimal`, `booleano`, `texto`, `bytes`, `vacio`, `lista`, `mapa` |

> **Nota:** Los nombres `_start` y `memory` también están reservados por WebAssembly y no pueden usarse para definir funciones. Tampoco pueden redefinirse funciones nativas como `longitud`, `agregar`, `sacar`, `a_entero`, `a_decimal`, `a_texto`, `a_bytes`, `contiene`, `eliminar`, `claves`, `afirmar` o `afirmar_igual`.

---

## 2. Tipos de datos, literales e interpolación

| Tipo | Descripción | Ejemplos de literal |
| :--- | :--- | :--- |
| `entero` | Número entero (base 10 o hexadecimal) | `42`, `0`, `0xFF`, `0X1A` |
| `decimal` | Número de punto flotante | `3.14`, `0.5` |
| `booleano` | Valor lógico | `verdadero`, `falso` |
| `texto` | Cadena UTF-8 entre comillas dobles (escapes `\n`, `\"`, `\\` e interpolación `${expr}`) | `"Hola Lux"`, `"ID: ${id}"` |
| `bytes` | Búfer binario crudo | `crear_bytes(16)`, `a_bytes("hola")` |
| `vacio` | Sin valor de retorno (en funciones) | *(implícito si se omite `-> tipo`)* |
| `lista<T>` | Arreglo dinámico tipado | `[1, 2, 3]`, `["a", "b"]` |
| `mapa<T>` | Tabla hash $O(1)$ de claves `texto` a valores `T` | `{"clave": "valor"}` |
| `MiEstructura` | Tipo definido con `estructura` | `Usuario { nombre: "Ana", edad: 25 }` |

### Interpolación de cadenas (`${...}`)

Cualquier cadena `texto` puede interpolar expresiones y convertirlas automáticamente a texto:

```lux
sea usuario = "admin"
sea puerto = 8080
muestra "Servidor activo para ${usuario} en http://127.0.0.1:${puerto}"
```

> **Colecciones vacías:** Una lista vacía `[]` o mapa vacío `{}` **siempre** requiere anotación de tipo explícita:
> ```lux
> sea numeros: lista<entero> = []
> sea datos: mapa<texto> = {}
> ```

---

## 3. Variables y asignaciones

```lux
// Declaración con inferencia de tipo
sea nombre = "Lux"
sea contador = 0

// Declaración con tipo explícito
sea version: texto = "2.5.0"
sea activos: lista<booleano> = []

// Reasignación simple
contador = contador + 1

// Asignación por índice o campo (también soporta accesos anidados)
activos[0] = verdadero
datos["autor"] = "CARC3LT"
usuario.edad = 28
```

---

## 4. Operadores (de mayor a menor precedencia)

| Precedencia | Operadores | Descripción |
| :---: | :--- | :--- |
| **1** | `( ... )`, `x[i]`, `x.campo`, `fn(...)` | Agrupación, indexado, acceso a campo y llamada |
| **2** | `-`, `~`, `!`, `no` | Negación aritmética, NOT bit a bit (`~`), NOT lógico (`!` o `no`) |
| **3** | `*`, `/`, `%` | Multiplicación, división y módulo |
| **4** | `+`, `-` | Suma / concatenación de texto (`+`) y resta (`-`) |
| **5** | `<<`, `>>` | Desplazamiento de bits a la izquierda y derecha |
| **6** | `<`, `<=`, `>`, `>=` | Comparación de orden |
| **7** | `==`, `!=` | Igualdad y desigualdad |
| **8** | `&` | AND bit a bit |
| **9** | `^` | XOR bit a bit |
| **10** | `\|` | OR bit a bit |
| **11** | `y`, `&&` | AND lógico |
| **12** | `o`, `\|\|` | OR lógico |

---

## 5. Control de flujo

### Condicional (`si` / `sino si` / `sino`)

```lux
si edad >= 18 {
    muestra "Mayor de edad"
} sino si edad >= 13 {
    muestra "Adolescente"
} sino {
    muestra "Niño"
}
```

### Coincidencia de patrones (`coincidir`)

Evalúa una expresión contra múltiples ramas usando `=>` y un comodín por defecto `_`:

```lux
coincidir ruta {
    "/salud" => {
        http_responder(id, 200, {}, "OK")
    }
    "/login" => {
        http_responder(id, 200, {}, "Autenticado")
    }
    _ => http_responder(id, 404, {}, "Ruta no encontrada")
}
```

### Bucle `mientras`

```lux
sea i = 0
mientras i < 5 {
    i = i + 1
    si i == 2 {
        continuar
    }
    si i == 4 {
        romper
    }
    muestra i
}
```

### Bucle `para` (por rango o sobre colección)

```lux
// Por rango: inicio..fin
para i en 0..5 {
    muestra i
}

// Sobre una lista
sea frutas = ["mango", "piña", "coco"]
para fruta en frutas {
    muestra fruta
}
```

---

## 6. Funciones, estructuras y módulos

### Funciones

El tipo de los parámetros y el tipo de retorno (`-> tipo`) son opcionales en la sintaxis, aunque especificar tipos garantiza verificación estática estricta.

```lux
funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}

funcion saludar(nombre: texto) {
    muestra "Hola, ${nombre}"
    retorna
}
```

### Estructuras

Las comas entre campos en la definición son opcionales; en los literales se separan por coma.

```lux
estructura Servidor {
    host: texto,
    puerto: entero,
    activo: booleano
}

sea srv = Servidor {
    host: "127.0.0.1",
    puerto: 8080,
    activo: verdadero
}
muestra srv.host
```

### Módulos multiarchivo (`importar`)

```lux
importar "modelos.lux"
```

---

## 7. Manejo de errores (`intentar` / `capturar` / `lanzar`)

Captura tanto errores lanzados por tu código con `lanzar` (siempre de tipo `texto`) o fallos de `afirmar` / `afirmar_igual`, como errores del runtime (JSON, red, TLS, HTTP, criptografía, SQLite, archivos, sistema o Enjambre).

```lux
funcion dividir_seguro(a: decimal, b: decimal) -> decimal {
    si b == 0.0 {
        lanzar "No se puede dividir entre cero"
    }
    retorna a / b
}

intentar {
    sea r = dividir_seguro(10.0, 0.0)
    muestra r
} capturar err {
    muestra "Error capturado: ${err}"
}
```

---

## 8. Capacidades y Sandbox (`pide`)

Sin declaraciones `pide`, el binario `.wasm` compila como **caja cerrada pura (0 imports)**. Para usar funciones del host debes solicitar permiso explícito al inicio del archivo:

| Declaración | Alcance | Qué habilita |
| :--- | :--- | :--- |
| `pide consola` | Consola estándar | Sentencia `muestra` |
| `pide teclado` | Entrada estándar | `leer()` |
| `pide tiempo` | Reloj y pausas | `ahora_ms()`, `dormir()` |
| `pide cripto` | Criptografía (`ring`) | `sha256*`, `hmac_sha256*`, `hex_*`, `base64*`, `aleatorio_bytes`, `uuid_v4`, `comparar_constante` |
| `pide estado` | Estado persistente en host | `estado_guardar`, `estado_leer`, `estado_existe`, `estado_borrar`, `recarga_pendiente` (y `enjambre_migrar` junto con `pide red`) |
| `pide entorno` | Variables de entorno | `var_entorno` sin restricción |
| `pide entorno "API_KEY"` | **Sandbox granular** | Restringe `var_entorno` a las variables declaradas |
| `pide archivos` | Acceso general a archivos | Funciones de archivos, bytes en disco y lectura PEM en `tls_escuchar` / `https_escuchar` |
| `pide archivos "./datos"` | **Sandbox granular** | Restringe operaciones de disco y carga de certificados PEM a esa ruta (protección anti *path-traversal* y validación de *symlinks*) |
| `pide base_datos` | SQLite sin restricción | Todas las funciones `db_*` sobre cualquier ruta permitida |
| `pide base_datos "./app.db"` / `":memory:"` | **Sandbox granular** | Restringe `db_abrir` a las bases de datos declaradas |
| `pide sistema` | Sistema operativo completo | `ejecutar_comando`, `ejecutar_shell`, `var_entorno`, `argumentos` |
| `pide sistema "git"` | **Sandbox granular** | Lista blanca de comandos permitidos (bloquea `ejecutar_shell`) |
| `pide red` | Red abierta | Todas las funciones `ws_*`, `tcp_*`, `tls_*`, `http_*`, `https_escuchar`, puentes y migración |
| `pide red "api.github.com:443"` | **Sandbox granular** | Restringe conexiones salientes, redirecciones HTTP, puertos de escucha y nodos de `enjambre_migrar` a los `host:puerto` declarados |

> **Doble candado:**
> * `tls_escuchar` y `https_escuchar` requieren simultáneamente `pide red` y `pide archivos`.
> * `enjambre_migrar` requiere simultáneamente `pide estado` y `pide red`.

---

## 9. Funciones nativas en WASM puro (0 imports, sin `pide`)

### Colecciones, bytes y conversiones

| Función | Descripción |
| :--- | :--- |
| `longitud(x) -> entero` | Devuelve la longitud de un `texto`, `lista<T>`, `mapa<T>` o `bytes` |
| `agregar(lista, valor)` | Añade un elemento al final de una `lista<T>` |
| `sacar(lista) -> T` | Extrae y devuelve el último elemento de una `lista<T>` |
| `contiene(mapa, clave) -> booleano` | Verifica si una clave existe en un `mapa<T>` |
| `eliminar(mapa, clave)` | Elimina una clave de un `mapa<T>` |
| `claves(mapa) -> lista<texto>` | Devuelve una lista con todas las claves activas de un `mapa<T>` |
| `crear_bytes(n: entero) -> bytes` | Crea un búfer de `n` bytes inicializados en cero |
| `a_entero(x) -> entero` | Convierte `decimal`, `texto` o `booleano` a `entero` |
| `a_decimal(x) -> decimal` | Convierte `entero` o `texto` a `decimal` |
| `a_texto(x) -> texto` | Convierte cualquier valor primitivo o `bytes` a `texto` |
| `a_bytes(x) -> bytes` | Convierte un `texto` o `lista<entero>` a su representación en `bytes` |

### Batería de texto UTF-8

| Función | Descripción |
| :--- | :--- |
| `contiene_texto(t, sub) -> booleano` | Comprueba si `sub` aparece dentro de `t` |
| `empieza_con(t, prefijo) -> booleano` | Comprueba si `t` inicia con `prefijo` |
| `termina_con(t, sufijo) -> booleano` | Comprueba si `t` termina con `sufijo` |
| `recortar(t) -> texto` | Elimina espacios y saltos de línea al inicio y al final |
| `a_mayusculas(t) -> texto` | Convierte texto a mayúsculas |
| `a_minusculas(t) -> texto` | Convierte texto a minúsculas |
| `subcadena(t, inicio, fin) -> texto` | Extrae una porción del texto |
| `reemplazar(t, buscar, nuevo) -> texto` | Reemplaza las ocurrencias de `buscar` por `nuevo` |
| `dividir(t, separador) -> lista<texto>` | Divide un texto en una lista según el separador |
| `unir(lista, separador) -> texto` | Une una `lista<texto>` intercalando el separador |

### JSON nativo

| Función | Descripción |
| :--- | :--- |
| `json_a_mapa(json: texto) -> mapa<texto>` | Parsea un objeto JSON plano a `mapa<texto>` |
| `json_a_lista(json: texto) -> lista<texto>` | Parsea un arreglo JSON a `lista<texto>` |
| `json_ruta(json: texto, ruta: texto) -> texto` | Extrae un valor anidado por ruta (ej. `"usuario.roles.0"`) |
| `mapa_a_json(m: mapa<texto>) -> texto` | Serializa un mapa a texto JSON |
| `lista_a_json(l: lista<texto>) -> texto` | Serializa una lista a texto JSON |

### Arena de memoria determinística

| Función | Descripción |
| :--- | :--- |
| `memoria_marca() -> entero` | Guarda la posición actual del puntero de la arena |
| `memoria_usada() -> entero` | Devuelve la cantidad de bytes ocupados actualmente en la arena |
| `memoria_restaurar(marca: entero)` | Libera en $O(1)$ toda la memoria asignada después de `marca` |

### Aserciones nativas (`v2.5.0`)

Compilan directo a bytecode WASM puro (0 imports) y lanzan errores compatibles con `intentar / capturar` y con el runner `lux probar`:

| Función | Descripción |
| :--- | :--- |
| `afirmar(condicion: booleano)` | Falla lanzando `"Aserción fallida"` si `condicion` es `falso` |
| `afirmar(condicion: booleano, mensaje: texto)` | Falla lanzando `mensaje` si `condicion` es `falso` |
| `afirmar_igual(actual, esperado)` | Verifica igualdad exacta entre dos valores del mismo tipo (`entero`, `decimal`, `booleano` o `texto`); si difieren lanza `"afirmar_igual falló: actual='...' != esperado='...'"` |
| `afirmar_igual(actual, esperado, mensaje: texto)` | Verifica igualdad exacta y lanza `mensaje` si difieren |

---

## 10. Funciones del Host (requieren `pide`)

### Consola y Teclado

| Función / Sentencia | Capacidad | Descripción |
| :--- | :--- | :--- |
| `muestra expr` | `pide consola` | Imprime cualquier expresión en salida estándar con salto de línea |
| `leer() -> texto` | `pide teclado` | Lee una línea ingresada por el usuario |

### Archivos y Directorios (`pide archivos`)

| Función | Descripción |
| :--- | :--- |
| `leer_archivo(ruta) -> texto` | Lee un archivo completo como texto UTF-8 |
| `escribir_archivo(ruta, texto)` | Crea o sobrescribe un archivo con texto |
| `agregar_archivo(ruta, texto)` | Añade texto al final de un archivo |
| `existe_archivo(ruta) -> booleano` | Comprueba si existe la ruta |
| `borrar_archivo(ruta) -> booleano` | Elimina un archivo |
| `crear_carpeta(ruta) -> booleano` | Crea un directorio |
| `listar_carpeta(ruta) -> lista<texto>` | Lista los nombres contenidos en un directorio |
| `leer_bytes(ruta) -> bytes` | Lee un archivo en modo binario |
| `escribir_bytes(ruta, datos)` | Escribe un búfer `bytes` en disco |

### Tiempo (`pide tiempo`)

| Función | Descripción |
| :--- | :--- |
| `ahora_ms() -> entero` | Marca de tiempo actual en milisegundos (Unix epoch) |
| `dormir(ms: entero)` | Pausa la ejecución durante `ms` milisegundos |

### Sistema Operativo y Entorno (`pide sistema` / `pide entorno`)

| Función | Capacidad | Descripción |
| :--- | :--- | :--- |
| `ejecutar_comando(programa, args) -> texto` | `pide sistema` | Ejecuta un binario con una `lista<texto>` de argumentos y devuelve su salida |
| `ejecutar_shell(cmd: texto) -> texto` | `pide sistema` | Ejecuta un comando en el shell (deshabilitado si hay `pide sistema` granular) |
| `var_entorno(nombre: texto) -> texto` | `pide entorno` o `pide sistema` | Lee una variable de entorno autorizada |
| `argumentos() -> lista<texto>` | `pide sistema` | Devuelve los argumentos pasados al programa desde la CLI |

### Criptografía nativa (`pide cripto`, basada en `ring`)

| Función | Descripción |
| :--- | :--- |
| `sha256(datos: texto) -> texto` | Calcula el hash SHA-256 en hexadecimal de un `texto` |
| `sha256_bytes(datos: bytes) -> texto` | Calcula el hash SHA-256 en hexadecimal de un búfer `bytes` |
| `hmac_sha256(clave: texto, mensaje: texto) -> texto` | Genera la firma HMAC-SHA256 en hexadecimal |
| `hmac_sha256_bytes(clave: texto, mensaje: texto) -> bytes` | Genera la firma HMAC-SHA256 en crudo (`bytes`, ideal para JWT con Base64URL) |
| `hex_codificar(datos: bytes) -> texto` | Codifica `bytes` a cadena hexadecimal |
| `hex_decodificar(hex: texto) -> bytes` | Decodifica una cadena hexadecimal a `bytes` |
| `base64_codificar(datos: bytes) -> texto` | Codifica `bytes` a Base64 estándar |
| `base64_decodificar(b64: texto) -> bytes` | Decodifica Base64 estándar a `bytes` |
| `base64url_codificar(datos: bytes) -> texto` | Codifica `bytes` a Base64URL sin relleno (RFC 4648 / JWT) |
| `base64url_decodificar(b64: texto) -> bytes` | Decodifica Base64URL a `bytes` |
| `aleatorio_bytes(n: entero) -> bytes` | Genera `n` bytes criptográficamente seguros (CSPRNG) |
| `uuid_v4() -> texto` | Genera un UUID v4 aleatorio |
| `comparar_constante(a: bytes, b: bytes) -> booleano` | Compara dos búferes en tiempo constante (protección contra *timing attacks*) |

### Base de datos SQLite embebida (`pide base_datos`)

Configura automáticamente `PRAGMA journal_mode = WAL`, `PRAGMA foreign_keys = ON` y `PRAGMA busy_timeout = 5000`. Todas las consultas aceptan parámetros posicionales (`?`) mediante `lista<texto>` para prevenir SQL Injection.

| Función | Descripción |
| :--- | :--- |
| `db_abrir(ruta: texto) -> entero` | Abre una base SQLite (archivo en disco o `":memory:"`) y devuelve su ID |
| `db_ejecutar(db_id: entero, sql: texto, params: lista<texto>) -> entero` | Ejecuta DDL/DML (`CREATE`, `INSERT`, `UPDATE`, `DELETE`) y devuelve las filas afectadas |
| `db_consultar(db_id: entero, sql: texto, params: lista<texto>) -> texto` | Ejecuta un `SELECT` y devuelve las filas serializadas como arreglo JSON |
| `db_consultar_uno(db_id: entero, sql: texto, params: lista<texto>) -> mapa<texto>` | Devuelve la primera fila del `SELECT` como `mapa<texto>` (mapa vacío si no hay resultados) |
| `db_ultimo_id(db_id: entero) -> entero` | Devuelve el `last_insert_rowid()` de la conexión |
| `db_iniciar(db_id: entero)` | Inicia una transacción ACID (`BEGIN TRANSACTION`) |
| `db_confirmar(db_id: entero)` | Confirma la transacción activa (`COMMIT`) |
| `db_revertir(db_id: entero)` | Revierte la transacción activa (`ROLLBACK`) |
| `db_cerrar(db_id: entero)` | Cierra la conexión SQLite |

### Estado persistente, Hot-Swapping y Enjambre (`pide estado`)

El estado vive en `EstadoHost` fuera de la memoria lineal del módulo WASM, por lo que sobrevive a recargas en caliente (`lux vigilar`) y viaja firmado en migraciones (`enjambre_migrar`).

| Función | Capacidad | Descripción |
| :--- | :--- | :--- |
| `estado_guardar(clave: texto, valor: texto)` | `pide estado` | Guarda o actualiza un par clave-valor persistente en el host |
| `estado_leer(clave: texto) -> texto` | `pide estado` | Recupera el valor asociado a `clave` (devuelve `""` si no existe) |
| `estado_existe(clave: texto) -> booleano` | `pide estado` | Comprueba si la clave existe en el estado persistente |
| `estado_borrar(clave: texto) -> booleano` | `pide estado` | Elimina la clave y devuelve `verdadero` si existía |
| `recarga_pendiente() -> booleano` | `pide estado` | Devuelve `verdadero` cuando `lux vigilar` compiló una nueva versión lista para recargar |
| `enjambre_migrar(destino: texto, clave: texto) -> texto` | `pide estado` y `pide red` | Captura memoria lineal WASM (con SHA-256), estado persistente y `.wasm`, los firma con HMAC-SHA256 y los envía al nodo `"ip:puerto"` sin apagar el origen |

### Servidor HTTP/HTTPS nativo (`pide red`)

| Función | Descripción |
| :--- | :--- |
| `http_escuchar(direccion: texto) -> entero` | Abre un servidor HTTP/1.1 en `"host:puerto"` y devuelve su ID |
| `https_escuchar(direccion: texto, cert_pem: texto, clave_pem: texto) -> entero` | Abre un servidor HTTPS con TLS 1.2/1.3 nativo (**requiere `pide red` y `pide archivos`**) |
| `http_puerto(srv_id: entero) -> entero` | Devuelve el puerto real asignado al servidor HTTP/HTTPS |
| `http_aceptar(srv_id: entero) -> mapa<texto>` | Acepta la siguiente petición, recarga el combustible WASM y devuelve el mapa de solicitud |
| `http_responder(id: texto, estado: entero, cabeceras: mapa<texto>, cuerpo: texto)` | Envía la respuesta HTTP al cliente correspondiente a `req["id"]` |
| `http_cerrar(id: entero)` | Cierra el servidor HTTP/HTTPS |

**Claves del `mapa<texto>` devuelto por `http_aceptar`:** `"id"`, `"metodo"`, `"ruta"`, `"consulta"`, `"cabeceras"` (JSON), `"cuerpo"` e `"ip"`.

### Cliente HTTP/HTTPS nativo (`pide red`)

| Función | Descripción |
| :--- | :--- |
| `http_obtener(url: texto) -> mapa<texto>` | Realiza una petición `GET` sobre `http://` o `https://` y devuelve el mapa de respuesta |
| `http_enviar(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto) -> mapa<texto>` | Envía una petición REST (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`) con cabeceras personalizadas y cuerpo |

**Claves del `mapa<texto>` devuelto por `http_obtener` y `http_enviar`:** `"estado"`, `"cuerpo"` (soporta `chunked`, límite 16 MB), `"cabeceras"` (JSON en minúsculas) y `"url_final"` (hasta 5 redirecciones validadas contra `pide red` y limpiando `Authorization`/`Cookie` entre orígenes).

### WebSockets RFC 6455 (`ws://` y `wss://`, `pide red`)

| Función | Descripción |
| :--- | :--- |
| `ws_escuchar(direccion: texto) -> entero` | Abre un servidor TCP/WebSocket en `"host:puerto"` y devuelve su ID |
| `ws_puerto(srv_id: entero) -> entero` | Devuelve el puerto real asignado al servidor (útil con puerto `0`) |
| `ws_aceptar(srv_id: entero) -> entero` | Espera un cliente, completa el *handshake* (timeout 5 s), recarga combustible WASM y devuelve el ID de conexión |
| `ws_conectar(url: texto) -> entero` | Conecta como cliente a `"ws://..."` (puerto `80`) o `"wss://..."` (TLS 1.2/1.3 nativo, puerto `443`) y devuelve el ID |
| `ws_enviar(id: entero, msg: texto)` | Envía un mensaje de texto WebSocket (timeout escritura 15 s) |
| `ws_recibir(id: entero) -> texto` | Recibe un mensaje de texto WebSocket (timeout lectura 30 s; compatible con `lux vigilar` sin cerrar el socket) |
| `ws_enviar_bytes(id: entero, datos: bytes)` | Envía una trama binaria WebSocket |
| `ws_recibir_bytes(id: entero) -> bytes` | Recibe una trama binaria WebSocket |
| `ws_cerrar(id: entero)` | Envía trama de cierre y cierra el socket o servidor |

### Sockets TCP, TLS 1.2/1.3 y puentes concurrentes (`pide red`)

| Función | Descripción |
| :--- | :--- |
| `tcp_escuchar(direccion: texto) -> entero` | Abre un listener TCP crudo en `"host:puerto"` y devuelve su ID |
| `tcp_puerto(srv_id: entero) -> entero` | Devuelve el puerto real asignado al servidor TCP o TLS |
| `tcp_aceptar(srv_id: entero) -> entero` | Acepta una conexión TCP entrante y recarga combustible WASM |
| `tcp_conectar(direccion: texto) -> entero` | Conecta por TCP a `"host:puerto"` (timeout 5 s) y devuelve su ID |
| `tls_conectar(direccion: texto) -> entero` | Abre una conexión cliente TLS 1.2/1.3 (`rustls` + `webpki-roots`) compatible con `tcp_*` y puentes |
| `tls_escuchar(direccion: texto, cert_pem: texto, clave_pem: texto) -> entero` | Abre un servidor TLS nativo leyendo certificados PEM (**requiere `pide red` y `pide archivos`**) |
| `tls_aceptar(srv_id: entero) -> entero` | Acepta una conexión TLS entrante, recarga combustible WASM y devuelve su ID |
| `tcp_leer(id: entero, max: entero) -> bytes` | Lee hasta `max` bytes crudos de un socket TCP o TLS (tope 1 MB por lectura) |
| `tcp_escribir(id: entero, datos: bytes) -> entero` | Escribe `datos` en el socket TCP o TLS y devuelve los bytes enviados |
| `tcp_timeout(id: entero, seg: entero)` | Configura timeout de lectura/escritura en segundos (`0` = sin límite) |
| `tcp_cerrar(id: entero)` | Cierra un socket o servidor TCP/TLS |
| `tcp_puente(id_a: entero, id_b: entero)` | Transfiere ambos sockets al host Rust para reenvío bidireccional concurrente (máx. 512 puentes) |
| `ws_puente_tcp(id_ws: entero, id_tcp: entero)` | Conecta un WebSocket (`ws://` o `wss://`) con un socket TCP/TLS respondiendo pings automáticamente |

---

## 11. Pruebas unitarias aisladas y ecosistema (`v2.1 – v2.5`)

### Convención de pruebas unitarias (`lux probar`)

Cualquier función cuyo nombre comience con `prueba_` y no reciba parámetros es descubierta automáticamente en archivos `*_prueba.lux`, `*_test.lux`, `prueba_*.lux` o cualquier `.lux` que declare `funcion prueba_*()`. Cada prueba corre en una **instancia WASM completamente aislada**:

```lux
pide estado

funcion multiplicar(a: entero, b: entero) -> entero {
    retorna a * b
}

funcion prueba_multiplicacion() {
    afirmar(multiplicar(3, 4) == 12, "3 * 4 debe ser 12")
    afirmar_igual(multiplicar(7, 6), 42)
}

funcion prueba_estado_limpio() {
    // Cada prueba inicia con un EstadoHost independiente
    afirmar(no estado_existe("sesion"), "no debe filtrarse estado entre pruebas")
    estado_guardar("sesion", "activa")
    afirmar_igual(estado_leer("sesion"), "activa")
}
```

```bash
lux probar                                # Ejecuta todas las pruebas del directorio actual
lux probar calc_prueba.lux --filtro mult  # Filtra por nombre de prueba
lux probar --json --grabar-fallos         # Salida JSON y captura .luxrec en fallos
```

### Estilo canónico y herramientas integradas

* **Formateo determinista (`lux formatear`):** sangría de 4 espacios por defecto (`--sangria N`), llave de apertura en la misma línea, preservación de comentarios e interpolaciones `${...}`, validación CI con `--verificar` y salida a consola con `--stdout`.
* **Plantillas de proyecto (`lux nuevo`):** genera estructura lista en formato canónico (`--plantilla basico`, `api` o `enjambre`).
* **Servidor de lenguaje (`lux lsp`):** JSON-RPC 2.0 sobre `stdin`/`stdout` con diagnósticos en tiempo real (`publishDiagnostics`), formateo (`formatting`), documentación (`hover`) y autocompletado (`completion`).
* **Auto-curación e inmunidad (`lux sanar` / `lux vigilar --auto-sanar`):** valida parches con triple candado (tipado + auditoría de capacidades + replay determinista sobre `.luxrec`).

---

## 12. Ejemplo integrador v2.5.0

API HTTP en caliente con `coincidir`, interpolación, JWT HS256, SQLite embebido y estado persistente listo para `lux vigilar --auto-sanar`, `lux grabar` o `lux probar`:

```lux
pide consola
pide red "127.0.0.1:8080"
pide cripto
pide base_datos ":memory:"
pide estado

sea db = db_abrir(":memory:")
db_ejecutar(db, "CREATE TABLE IF NOT EXISTS eventos (id INTEGER PRIMARY KEY AUTOINCREMENT, req_id TEXT, ruta TEXT)", [])

sea srv = http_escuchar("127.0.0.1:8080")
muestra "Lux v2.5.0 escuchando en http://127.0.0.1:${http_puerto(srv)}"

si no estado_existe("visitas") {
    estado_guardar("visitas", "0")
}

mientras no recarga_pendiente() {
    sea marca = memoria_marca()
    intentar {
        sea req = http_aceptar(srv)
        sea id = req["id"]
        sea req_id = uuid_v4()
        sea n = a_entero(estado_leer("visitas")) + 1
        estado_guardar("visitas", "${n}")
        db_ejecutar(db, "INSERT INTO eventos (req_id, ruta) VALUES (?, ?)", [req_id, req["ruta"]])

        coincidir req["ruta"] {
            "/salud" => {
                sea resp: mapa<texto> = {
                    "ok": "verdadero",
                    "req_id": req_id,
                    "visitas": "${n}"
                }
                http_responder(id, 200, {"Content-Type": "application/json"}, mapa_a_json(resp))
            }
            _ => http_responder(id, 404, {}, "No encontrado")
        }
    } capturar err {
        muestra "Error controlado: ${err}"
    }
    memoria_restaurar(marca)
}
```