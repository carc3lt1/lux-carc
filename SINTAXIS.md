# Diccionario de Sintaxis — Lux v5.5.0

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
| **Declaraciones** | `sea`, `fijo`, `funcion`, `estructura` |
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

### Interpolación de cadenas (`${expr}`, `v4.4.0`)

Los literales `texto` entre comillas dobles permiten interpolar expresiones `${expr}` directamente, verificando tipos y capacidades `pide` en compilación y desazucarando a las primitivas WASM de conversión/concatenación sin cambios en la ABI:

* **Tipos permitidos:** `texto`, `entero`, `decimal` y `booleano` (incluyendo expresiones compuestas, llamadas a funciones, accesos a listas/mapas/campos y comillas/llaves balanceadas dentro de `${...}`).
* **Tipos rechazados:** `vacio`, `bytes`, `lista<T>`, `mapa<T>` y estructuras no se interpolan implícitamente; deben convertirse o extraer un campo escalar (`a_texto(...)`).
* **Escape y `$` literal:** usa `\${` para imprimir literalmente `${` sin interpolar (por ejemplo, `"precio \${x}"` produce `precio ${x}`). Un `$` que no vaya seguido inmediatamente de `{` (como `"$100"` o `"total $"`) permanece literal al 100%.

```lux
sea usuario = "admin"
sea puerto = 8080
sea ok = verdadero
sea datos = {"clave": "gw-01"}
muestra "Nodo ${datos["clave"]} (${usuario}) en 127.0.0.1:${puerto + 1} activo=${ok}"
muestra "Literal: \${usuario} cuesta $100"
```

> **Colecciones vacías:** Una lista vacía `[]` o mapa vacío `{}` **siempre** requiere anotación de tipo explícita:
> ```lux
> sea numeros: lista<entero> = []
> sea datos: mapa<texto> = {}
> ```

---

## 3. Variables, constantes (`fijo`) y asignaciones

```lux
// Declaración mutable con inferencia de tipo
sea nombre = "Lux"
sea contador = 0

// Declaración mutable con tipo explícito
sea version: texto = "3.5.0"
sea activos: lista<booleano> = []

// Declaración inmutable (v3.4.0): bloquea reasignación, mutación y redeclaración
fijo PUERTO = 8080
fijo FIRMA: texto = "CARC3LT"

// Reasignación simple (solo variables declaradas con `sea`)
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

Captura tanto errores lanzados por tu código con `lanzar` (siempre de tipo `texto`) o fallos de `afirmar` / `afirmar_igual`, como errores del runtime (JSON, red, TLS, HTTP, criptografía, SQLite, archivos, sistema, Enjambre o Microkernel `kernel_*`).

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
| `pide tiempo` | Reloj y pausas | `ahora_ms()`, `dormir()`, `tarea_cada()`, `tarea_detener()` |
| `pide cronos` | Multiversos y backtracking determinista (`v5.2.0`) | `cronos_elegir()`, `cronos_exigir()`, `cronos_puntuar()`, `cronos_universo()` |
| `pide cripto` | Criptografía (`ring`) | `sha256*`, `hmac_sha256*`, `hex_*`, `base64*`, `aleatorio_bytes`, `uuid_v4`, `comparar_constante` |
| `pide estado` | Estado persistente en host | `estado_*`, `kv_*`, `cola_*`, `metricas_prometheus`, `recarga_pendiente` (y `enjambre_migrar` junto con `pide red`) |
| `pide kernel` | Microkernel completo (`v3.5.0`) | Todas las 15 primitivas `kernel_*` sobre cualquier dirección `lux://` o `@pid` |
| `pide kernel "lux://proc/*"` | **Sandbox granular** (`v3.5.0`) | Restringe operaciones del microkernel a direcciones `lux://...`, `@pid` o comodines de prefijo; aplica atenuación estricta a procesos hijos |
| `pide entorno` | Variables de entorno | `var_entorno` sin restricción |
| `pide entorno "API_KEY"` | **Sandbox granular** | Restringe `var_entorno` a las variables declaradas |
| `pide archivos` | Acceso general a archivos | Funciones de archivos, bytes en disco y lectura PEM en `tls_escuchar` / `https_escuchar` |
| `pide archivos "./datos"` | **Sandbox granular** | Restringe operaciones de disco y carga de certificados PEM a esa ruta (protección anti *path-traversal* y validación de *symlinks*) |
| `pide archivos "enlaces:<ruta>"` | **Sandbox granular + symlinks internos** (`v4.2.0`) | Igual que el sandbox granular (p. ej. `"enlaces:./datos"`), pero permite seguir *symlinks* relativos internos únicamente en lectura e inspección (`leer_archivo`, `leer_bytes`, `listar_carpeta`, `existe_archivo`, `info_archivo`) |
| `pide base_datos` | SQLite sin restricción | Todas las funciones `db_*` sobre cualquier ruta permitida |
| `pide base_datos "./app.db"` / `":memory:"` | **Sandbox granular** | Restringe `db_abrir` a las bases de datos declaradas |
| `pide sistema` | Sistema operativo completo | `ejecutar_comando`, `ejecutar_shell`, `var_entorno`, `argumentos` |
| `pide sistema "git"` | **Sandbox granular** | Lista blanca de comandos permitidos (bloquea `ejecutar_shell`) |
| `pide red` | Internet pública (seguro por defecto: equivale a `"*"`, bloquea destinos internos y solo escucha en loopback) | Todas las funciones `ws_*`, `tcp_*`, `tls_*`, `http_*`, `https_escuchar`, `mqtt_*`, puentes, migración y `lux://red/*` |
| `pide red "api.github.com:443"` | **Sandbox granular** | Restringe conexiones salientes, clientes MQTT, redirecciones HTTP, puertos de escucha y nodos remotos de `enjambre_migrar` o `lux://red/*` a los `host:puerto` declarados |
| `pide red "vpn"` | **Modo VPN/túnel explícito** | Quita el filtro de destinos internos y de escucha (túneles WebSocket/TCP, proxies, VPN). Requiere autorización explícita: `permisos_permitidos = ["red", "vpn"]` en `lux.toml`; `lux auditar` lo advierte |
| `pide luxnet` | Red soberana LXP/1 (`v3.7.0`) | Habilita sesiones cifradas `luxnet_*`, salas multi-cliente `luxnet_sala_*` y conexiones vía *relay* ciego |
| `pide luxnet "127.0.0.1:9443"` | **Sandbox granular** (`v3.7.0`) | Restringe las sesiones y *relays* `luxnet_*` a los destinos autorizados |
| `pide puente` | Puente políglota abierto (`v4.0.0`) | Permite invocar cualquier binario del sistema mediante `puente_*` (riesgo ALTO) |
| `pide puente "python3"` | **Sandbox granular** (`v4.0.0`) | Lista blanca estricta por binario (`python3`, `php`, `bash`, `java`); ejecución directa sin *shell* con entorno depurado |
| `pide docker` | Docker Engine API libre (`v4.0.0`) | Permite gestionar cualquier imagen OCI mediante `docker_*` (riesgo ALTO) |
| `pide docker "alpine:*"` | **Sandbox granular** (`v4.0.0`) | Restringe `docker_ejecutar` a las imágenes o patrones de prefijo declarados |

> **Doble candado:**
> * `tls_escuchar` y `https_escuchar` requieren simultáneamente `pide red` y `pide archivos`.
> * `enjambre_migrar` requiere simultáneamente `pide estado` y `pide red`.
> * `kernel_lanzar` al cargar un archivo `.lux` desde disco requiere simultáneamente `pide kernel` y `pide archivos` (el código *inline* solo exige `pide kernel`).
> * `kernel_enviar` y `kernel_llamar` hacia `lux://red/<host:puerto>/*` requieren simultáneamente `pide kernel` y `pide red` autorizado para ese nodo.
> * `puente_lanzar`, `puente_llamar` y `puente_detener` registran *workers* NDJSON sobre `NucleoLux` y respetan la atenuación estricta de capacidades.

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
| `json_ruta(json: texto, ruta: texto) -> texto` | Extrae un valor anidado por ruta (ej. `"usuario.roles.0"`); decodifica escapes Unicode `\uXXXX` y pares sustitutos UTF-16 a UTF-8 en WASM puro (`v4.1.0`) |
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
| `info_archivo(ruta: texto) -> mapa<texto>` | Inspecciona metadatos de una ruta de forma Zero-TOCTOU con protección anti-FIFO (compatible con `enlaces:<ruta>`, `v4.2.0`) |

**Claves del `mapa<texto>` devuelto por `info_archivo`:** `"existe"` (`"verdadero"`/`"falso"`), `"tipo"` (`"archivo"`, `"carpeta"`, `"inexistente"`), `"tamano"` (bytes), `"modificado_ms"` (Unix epoch en milisegundos) y `"solo_lectura"` (`"verdadero"`/`"falso"`).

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
| `http_enviar(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto [, timeout_ms: entero]) -> mapa<texto>` | Envía una petición REST (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`) con cabeceras, cuerpo y límite opcional `timeout_ms` en milisegundos (`30000` por defecto, `v4.1.0`) |
| `http_peticion(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto [, timeout_ms: entero]) -> mapa<texto>` | Variante resiliente para servicios continuos (`v4.5.0`): nunca aborta ante *timeouts* o errores de red; devuelve siempre un mapa estructurado con `"ok"` (`"verdadero"`/`"falso"`) y `"error"` |

**Claves del `mapa<texto>` devuelto por `http_obtener` y `http_enviar`:** `"estado"`, `"cuerpo"` (soporta `chunked`, límite 16 MB), `"cabeceras"` (JSON en minúsculas) y `"url_final"` (hasta 5 redirecciones validadas contra `pide red` y limpiando `Authorization`/`Cookie` entre orígenes). `http_peticion` añade `"ok"` (`"verdadero"` o `"falso"`) y `"error"` (vacío si fue exitosa o mensaje de fallo).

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

### Cliente MQTT 3.1.1 nativo y MQTT 5.0 opcional (`pide red`, `v4.3.0 – v4.6.0`)

Implementa el protocolo **MQTT 3.1.1** por defecto (`0x04`) y soporte opcional de **MQTT 5.0 *User Properties*** (`0x05` / `0x26`) en `src/mqtt.rs`, con validación anti-SSRF contra `pide red`, hasta 32 clientes simultáneos, lectura resiliente ante fragmentación TCP (incluso byte a byte e `ErrorKind::Interrupted`), rechazo temprano de tramas que superen `MAX_PAQUETE_MQTT` (`4 MiB`), cola interna con contrapresión estricta de hasta `MAX_COLA_MENSAJES` (`1024`) mensajes entrantes, LWT (*Last Will & Testament*), keepalive automático en espera y reconexión con estado.

**Formatos de URL aceptados por `mqtt_conectar` y `mqtt_conectar_opciones`:**

| Formato | Transporte | Puerto por defecto |
| :--- | :--- | :---: |
| `mqtt://host[:puerto]` | TCP plano | `1883` |
| `mqtts://host[:puerto]` / `tls://host[:puerto]` | TLS 1.2/1.3 nativo (`rustls` + `webpki-roots`) | `8883` |
| `host:puerto` | TCP plano sin esquema (soporta IPv6 `[::1]:puerto`) | *(explícito)* |

> **Nota:** Las URLs `mqtt://`, `mqtts://` y `tls://` no admiten rutas después del puerto (p. ej. `/ruta`). Si `cliente_id` es vacío `""`, se autogenera un identificador único `lux-...`. Si se indica `clave` sin `usuario`, la conexión se rechaza.

| Función | Firma exacta (`src/verificador.rs`) | Descripción |
| :--- | :--- | :--- |
| `mqtt_conectar` | `(url: texto, cliente_id: texto, usuario: texto, clave: texto) -> entero` | Conecta con opciones por defecto (`keepalive_seg: 60`, `sesion_limpia: verdadero`, sin LWT), valida `CONNACK` y devuelve el ID del cliente |
| `mqtt_conectar_opciones` | `(url: texto, cliente_id: texto, usuario: texto, clave: texto, opciones_json: texto) -> entero` | Conecta aplicando `opciones_json` (LWT, `keepalive_seg`, `sesion_limpia`) y codificación MQTT 3.1.1 §3.1.3 |
| `mqtt_publicar` | `(id: entero, tema: texto, mensaje: texto) -> booleano` | Publica un mensaje con QoS 0 y `retenido = falso` |
| `mqtt_publicar_opciones` | `(id: entero, tema: texto, mensaje: texto, qos: entero, retenido: booleano) -> booleano` | Publica un mensaje con `qos` (`0` o `1`, esperando `PUBACK` si es `1`) y bandera `retenido` (no admite comodines `+` ni `#` en `tema`) |
| `mqtt_suscribir` | `(id: entero, filtro_tema: texto, qos: entero) -> booleano` | Envía `SUBSCRIBE` (`qos` `0` o `1`) y espera `SUBACK`; encola cualquier `PUBLISH` previo al `SUBACK` y registra la suscripción activa para `mqtt_reconectar` |
| `mqtt_desuscribir` | `(id: entero, filtro_tema: texto) -> booleano` | Envía `UNSUBSCRIBE`, espera `UNSUBACK` y elimina el tópico de las suscripciones activas |
| `mqtt_recibir` | `(id: entero, timeout_ms: entero) -> texto` | Extrae el siguiente mensaje o espera hasta `timeout_ms`; si `keepalive_seg > 0`, envía `PINGREQ` automáticamente al 75% de inactividad y consume `PINGRESP` sin cortar la espera |
| `mqtt_ping` | `(id: entero) -> booleano` | Envía `PINGREQ` y espera `PINGRESP` |
| `mqtt_reconectar` | `(id: entero) -> booleano` | Revalida `pide red`/allowlist/anti-SSRF, reabre socket + `CONNECT` (LWT/credenciales/keepalive) y re-suscribe tópicos activos; devuelve `falso` si el broker sigue caído sin perder la sesión |
| `mqtt_cerrar` | `(id: entero) -> booleano` | Envía `DISCONNECT` limpio y cierra el socket |

**Esquema de `opciones_json` en `mqtt_conectar_opciones` (`""` o `"{}"` usa valores por defecto):**

| Clave | Tipo JSON | Defecto | Validación |
| :--- | :--- | :---: | :--- |
| `keepalive_seg` | entero | `60` | Rango `0..=65535` (`0` desactiva keepalive automático) |
| `sesion_limpia` | booleano | `true` | Mapea al bit `Clean Session` de `CONNECT` |
| `lwt_topico` | cadena | *(ninguno)* | Tópico no vacío y sin comodines `+`/`#` (activa `Will Flag`) |
| `lwt_mensaje` | cadena | `""` | Requiere `lwt_topico` definido y no vacío |
| `lwt_qos` | entero | `0` | Solo `0` o `1`; requiere `lwt_topico` |
| `lwt_retenido` | booleano | `false` | Requiere `lwt_topico` |
| `version` | cadena o entero | `"3.1.1"` (`4`) | `"3.1.1"`, `"3.1"`, `"4"`/`4` (defecto) o `"5.0"`, `"5"`/`5` (activa sesión MQTT 5.0) |
| `propiedades` | objeto (`mapa<texto>`) | `{}` | Pares clave-valor codificados como *User Properties* (`0x26`) en `CONNECT` (requiere `version: "5.0"`) |

**JSON devuelto por `mqtt_recibir(id, timeout_ms)` cuando llega un mensaje:**

```json
{"tema":"sensores/sala1/temperatura","mensaje":"23.5","qos":1,"retenido":true}
```

En sesiones MQTT 5.0 (`version: "5.0"`), si el paquete `PUBLISH` entrante incluye *User Properties* (`0x26`), el JSON añade `"propiedades":{"clave":"valor",...}`; adicionalmente el cliente interno en `src/mqtt.rs` expone `publicar_con_propiedades` para adjuntar propiedades de usuario `0x26` al publicar en sesiones 5.0. Si vence `timeout_ms` sin mensajes disponibles, `mqtt_recibir` devuelve una cadena vacía `""`.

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
* **Servidor de lenguaje (`lux lsp`):** JSON-RPC 2.0 sobre `stdin`/`stdout` con diagnósticos en tiempo real (`publishDiagnostics`), formateo (`formatting`), documentación (`hover`), *Quick Fixes* de capacidades y autocompletado (`completion`).
* **Auto-curación e inmunidad (`lux sanar` / `lux vigilar --auto-sanar`):** valida parches con triple candado (tipado + auditoría de capacidades + replay determinista sobre `.luxrec`).

---

## 12. Plataforma Edge Autónoma (`v2.6 – v3.0`)

### Firewall WASM / eBPF-Light (`v2.6`, `pide red`)

| Primitiva | Descripción |
| :--- | :--- |
| `red_filtrar_con(srv: entero, filtro: fn(texto, texto) -> booleano)` | Vincula un filtro de firewall en bytecode WASM aislado (eBPF-Light) a un servidor HTTP/HTTPS/WS/TCP/TLS. |

### Workers HTTP Multi-Núcleo (`v2.7`, `pide red`)

| Primitiva | Descripción |
| :--- | :--- |
| `http_servir_con(srv: entero, manejador: fn(mapa<texto>) -> vacio, workers: entero)` | Arranca un pool multi-núcleo de N instancias WASM aisladas para atender peticiones HTTP/HTTPS en paralelo real, protegido por el firewall v2.6. |
| `http_servir_detener(srv: entero)` | Detiene ordenadamente un pool activo de workers HTTP/HTTPS tras drenar las peticiones en vuelo. |
| `http_workers_estadisticas(srv: entero) -> mapa<texto>` | Devuelve métricas en tiempo real del pool multi-núcleo: `activo`, `workers`, `procesadas`, `en_vuelo`, `errores` y `cola_rechazadas`. |

### Edge Router L7, SNI Passthrough y Circuit Breaker (`v2.8`, `pide red`)

| Primitiva | Descripción |
| :--- | :--- |
| `red_enrutar_con(srv: entero, enrutador: fn(texto, texto) -> texto, max_conexiones: entero)` | Arranca un Proxy Inverso / Edge Router L4/L7 en bytecode WASM aislado con balanceo Round-Robin, SNI passthrough, circuit breaker pasivo y protección SSRF. |
| `enrutador_balancear(grupo: texto, backends_csv: texto) -> texto` | Selecciona el siguiente backend sano en Round-Robin $O(1)$ dentro de `red_enrutar_con()`, omitiendo destinos con circuito abierto. |
| `enrutador_sni() -> texto` | Extrae el hostname SNI de un paquete TLS ClientHello sin descifrar el tráfico dentro de `red_enrutar_con()`. |
| `enrutador_sano(destino: texto) -> booleano` | Consulta en $O(1)$ si un backend está sano o en enfriamiento del circuit breaker. |
| `enrutador_detener()` | Detiene ordenadamente el Edge Router actual drenando los túneles activos. |

### Edge KV Atómico y Caché HTTP Zero-WASM (`v2.9`, `pide estado` / `pide red`)

| Primitiva | Descripción |
| :--- | :--- |
| `kv_poner(clave: texto, valor: texto, ttl_ms: entero)` | Guarda una clave en el Edge KV compartido con TTL opcional (`0` = sin expiración) y evicción LRU acotada. |
| `kv_obtener(clave: texto) -> texto` | Lee una clave del Edge KV compartido en $O(1)$; devuelve vacío si no existe o expiró. |
| `kv_incrementar(clave: texto, delta: entero, ttl_ms: entero) -> entero` | Incremento o decremento atómico *thread-safe* entre workers WASM sin condiciones de carrera. |
| `kv_cas(clave: texto, esperado: texto, nuevo: texto, ttl_ms: entero) -> booleano` | Compare-And-Swap atómico para locks distribuidos e idempotencia entre workers. |
| `kv_borrar(clave: texto) -> booleano` | Elimina una clave del Edge KV y libera su memoria. |
| `kv_estadisticas() -> mapa<texto>` | Devuelve métricas del Edge KV: `entradas`, `bytes_usados`, `hits`, `misses`, `expiradas` y `evicciones`. |
| `http_cache_activar(srv: entero, max_entradas: entero, max_mb: entero)` | Activa la caché HTTP de borde Zero-WASM acotada por entradas y MiB (LRU) sobre un servidor HTTP/HTTPS. |
| `http_responder_cache(srv: entero, id: texto, estado: entero, cabeceras: mapa<texto>, cuerpo: texto, ttl_ms: entero)` | Responde con `X-Lux-Cache: MISS` y almacena los bytes HTTP en RAM para servir futuros `GET`/`HEAD` en Zero-WASM (`HIT`). |
| `cache_invalidar(srv: entero, ruta: texto) -> entero` | Invalida una ruta exacta en la caché HTTP de borde. |
| `cache_invalidar_prefijo(srv: entero, prefijo: texto) -> entero` | Invalida en bloque todas las rutas cacheadas que empiecen por el prefijo indicado. |
| `http_cache_estadisticas(srv: entero) -> mapa<texto>` | Devuelve métricas de la caché HTTP: `activo`, `entradas`, `bytes_usados`, `hits`, `misses`, `evicciones` e `invalidaciones`. |

### Colas Asíncronas (DLQ), Tareas Cron WASM y Observabilidad (`v3.0`, `pide estado` / `pide tiempo` / `pide red`)

| Primitiva | Descripción |
| :--- | :--- |
| `cola_crear(nombre: texto, max_mensajes: entero, max_reintentos: entero)` | Crea una cola asíncrona acotada en RAM con reintentos exponenciales y Dead Letter Queue automática. |
| `cola_enviar(nombre: texto, carga: texto) -> booleano` | Encola un mensaje en $O(1)$ con *backpressure*; devuelve `falso` si la cola está llena. |
| `cola_consumir_con(nombre: texto, manejador: fn(mapa<texto>) -> vacio, workers: entero)` | Inicia N consumidores WASM en segundo plano con reintentos automáticos y DLQ. |
| `cola_dlq_leer(nombre: texto, limite: entero) -> texto` | Devuelve en JSON los mensajes fallidos retenidos en la Dead Letter Queue. |
| `cola_estadisticas(nombre: texto) -> mapa<texto>` | Devuelve métricas de la cola: `pendientes`, `procesados`, `reintentos`, `dlq`, `rechazados` y `workers`. |
| `tarea_cada(nombre: texto, intervalo_ms: entero, fn: fn() -> vacio) -> entero` | Programa una tarea periódica en instancia WASM aislada y devuelve su ID. |
| `tarea_detener(id: entero)` | Detiene una tarea periódica por su ID. |
| `metricas_prometheus(srv: entero) -> texto` | Exporta métricas unificadas en formato Prometheus (`text/plain; version=0.0.4`) con prefijo `lux_*`. |
| `traza_otlp_enviar(url: texto, servicio: texto, operacion: texto, duracion_ms: entero, attrs: mapa<texto>) -> booleano` | Envía un span en formato OTLP/HTTP JSON al endpoint indicado. |

---

## 13. Microkernel incrustado (`lux://`, `v3.5.0 – v4.6.0`, `pide kernel`)

Al ejecutar un programa con `pide kernel`, el runtime lo registra automáticamente como proceso raíz `lux://proc/init` (`@1`), habilita el bus IPC/RPC, la tabla de montajes y la memoria compartida, y al terminar detiene limpiamente todos los procesos hijos activos.

### Espacios de direccionamiento lógico

| Esquema / Prefijo | Propósito | Ejemplo |
| :--- | :--- | :--- |
| `@<pid>` | Direccionamiento directo por PID monotónico | `@2` |
| `lux://proc/<nombre>` | Procesos WASM aislados con cuota de *fuel* y buzón acotado | `lux://proc/worker` |
| `lux://mem/<nombre>` | Segmentos de memoria compartida acotados con permisos por PID | `lux://mem/config` |
| `lux://servicio/<alias>` | Alias lógicos y montajes por prefijo (soporta *hot-swap* anti-ciclos) | `lux://servicio/activo` |
| `lux://sistema/<vista>` | `/proc` virtual de solo lectura en formato JSON | `lux://sistema/procesos` |
| `lux://red/<host:puerto>/<ruta>` | Puente IPC/RPC remoto cifrado con **ChaCha20-Poly1305** | `lux://red/127.0.0.1:9090/proc/eco` |

### Procesos, montajes y supervisión

| Primitiva | Descripción |
| :--- | :--- |
| `kernel_mi_pid() -> entero` | Devuelve el PID monotónico propio (`1` para `lux://proc/init`). |
| `kernel_lanzar(direccion: texto, codigo_o_ruta: texto, max_fuel: entero, politica: texto) -> entero` | Compila y ejecuta un proceso WASM hijo aislado bajo `lux://proc/*` con cuota de *fuel*, atenuación estricta de capacidades y política de supervisión (`"nunca"`, `"si_falla"`, `"siempre"` con *crash-loop breaker*). |
| `kernel_detener(destino: texto) -> booleano` | Detiene un proceso por dirección lógica o `@pid`, desbloquea RPCs pendientes y reclama sus segmentos `lux://mem/*`. |
| `kernel_montar(alias: texto, destino: texto)` | Monta un alias o prefijo estilo Plan 9 hacia otra dirección `lux://` local o remota (`lux://red/*`), con detección anti-ciclos. |
| `kernel_desmontar(alias: texto) -> booleano` | Elimina un alias montado en la tabla de direccionamiento. |

### Bus IPC asíncrono y RPC síncrono

| Primitiva | Descripción |
| :--- | :--- |
| `kernel_enviar(destino: texto, asunto: texto, carga: texto) -> booleano` | Encola un mensaje asíncrono en el buzón del destino (devuelve `falso` por *backpressure* si está lleno). Soporta `lux://red/*` con `pide red`. |
| `kernel_recibir(timeout_ms: entero) -> mapa<texto>` | Recibe el siguiente mensaje IPC del buzón propio hasta `timeout_ms` (devuelve mapa vacío si expira). |
| `kernel_llamar(destino: texto, asunto: texto, carga: texto, timeout_ms: entero) -> texto` | Ejecuta una llamada RPC síncrona correlacionada con *timeout* y protección anti-deadlock al morir o reiniciarse el destino. Soporta `lux://red/*` con `pide red`. |
| `kernel_responder(corr_id: entero, carga: texto) -> booleano` | Responde a una llamada `kernel_llamar` identificada por `corr_id`. |

**Claves del `mapa<texto>` devuelto por `kernel_recibir` (cuando hay mensaje):** `"ok"`, `"id"`, `"corr_id"`, `"origen_pid"`, `"origen"`, `"destino"`, `"asunto"`, `"carga"` y `"marca_ms"`.

### Memoria compartida acotada (`lux://mem/*`) e introspección (`/proc`)

| Primitiva | Descripción |
| :--- | :--- |
| `kernel_mem_crear(direccion: texto, tamano: entero)` | Crea un segmento binario acotado propiedad del proceso actual en `lux://mem/<nombre>`. |
| `kernel_mem_otorgar(direccion: texto, destino_pid: entero, escritura: booleano)` | Concede lectura (`falso`) o lectura/escritura (`verdadero`) sobre el segmento a otro PID. |
| `kernel_mem_escribir(direccion: texto, offset: entero, datos: bytes) -> entero` | Escribe bytes en un segmento autorizado y devuelve su nueva versión atómica. |
| `kernel_mem_leer(direccion: texto, offset: entero, longitud: entero) -> bytes` | Lee `longitud` bytes desde `offset` en un segmento autorizado. |
| `kernel_mem_liberar(direccion: texto) -> booleano` | Libera explícitamente un segmento propiedad del proceso. |
| `kernel_inspeccionar(direccion: texto) -> texto` | Consulta en JSON el `/proc` virtual del núcleo: `lux://sistema/procesos`, `lux://sistema/montajes`, `lux://sistema/memoria`, `lux://sistema/eventos` o `lux://sistema/resumen`. |

> **Blindaje concurrente IPC/RPC e integridad de memoria (`v4.6.0`):**
> * **Integridad SHA-256 en `lux://mem/*`:** cada escritura o presentación actualiza de forma atómica `version`, `ultimo_escritor_pid`, `digest_sha256` y `frente_digest_sha256`, validando consistencia antes de leer/presentar y exponiendo `integridad_ok` en `lux://sistema/memoria`.
> * **Detección atómica de ciclos RPC:** `NucleoLux` mantiene el grafo activo de llamadas RPC en vuelo (`grafo_rpc`) con guardias RAII; las auto-llamadas (`origen_pid == destino_pid`) y ciclos transitivos (`A -> B -> ... -> A`) fallan de inmediato y pueden capturarse con `intentar { ... } capturar e { ... }`.
> * **Deadlines jerárquicos y Circuit Breaker:** `kernel_recibir` propaga el *deadline* efectivo de la llamada padre al proceso destino hasta `kernel_responder` (evitando esperas mayores al presupuesto del llamador). `ConfigKernel` incorpora disyuntor por destino (`Cerrado`, `Abierto`, `SemiAbierto`; valores por defecto: `circuit_breaker_umbral_fallos = 5`, `circuit_breaker_enfriamiento_ms = 1000`) y descuento punitivo de *fuel* (`penalizacion_fuel_ciclo_ipc = 25000` en `src/ejecutor.rs`) ante ciclos o insistencia contra circuitos abiertos.
> * **Métricas en `lux://sistema/resumen`:** además de procesos, montajes, memoria y RPCs activos, expone `ciclos_rpc_bloqueados`, `deadlines_propagados` y `circuit_breakers_abiertos`.
>
> **Puente remoto cifrado (`lux://red/<host:puerto>/*`):** usa el protocolo binario `LUXKIPC01` con cifrado autenticado **ChaCha20-Poly1305** (AEAD), ventana anti-*replay* de 60 segundos y bloqueo de saltos encadenados `lux://red/.../red/...`. Requiere definir la clave compartida en `LUX_KERNEL_CLAVE` (o `LUX_ENJAMBRE_CLAVE`) y declarar `pide red` autorizado para el nodo destino.

---

## 14. Ecosistema LuxNet soberano (`LXP/1 – LXP/2`, `v3.6.0 – v4.7.0`)

LuxNet añade identidad criptográfica propia, transporte binario cifrado de extremo a extremo, control de flujo por créditos en **`LXP/2`** (con retrocompatibilidad total hacia peers **`LXP/1`**), atravesamiento de NAT mediante *relay* ciego y ejecución auditada de cápsulas WASM sin autoridades certificadoras ni DNS externo.

### Direccionamiento y registros soberanos (`.luxdns`)

| Formato | Significado |
| :--- | :--- |
| `lux://@<clave_ed25519_hex>/ruta` | Dirección directa anclada a la clave pública Ed25519 del nodo |
| `lux://<nombre>.lux/ruta` | Nombre soberano resuelto desde `~/.lux/libreta.luxdns` (firma verificada, anti-suplantación y anti-*rollback*) |
| `host:puerto` / `relay://host:puerto` | Transporte directo TCP o túnel ciego a través de un *relay* `LUXRLY01` |

### Verbos, control de flujo `LXP/2` y códigos de estado (`src/lxp.rs`, `src/relay.rs`)

Cada sesión negocia claves efímeras **X25519** autenticadas con **Ed25519**, deriva claves bidireccionales con **HKDF-SHA256** y cifra cada trama con **ChaCha20-Poly1305** y secuencia monotónica anti-*replay*. En `LXP/2` (`MAGIA_LXP2`), ambos extremos intercambian tramas de control de ventana (`DEFAULT_VENTANA_CREDITOS_LXP = 16`, hasta `4096`) validando cada longitud contra `MAX_TRAMA_LXP` (`4 MiB + 1024 B`) antes de reservar memoria; frente a peers `LXP/1` (`ConfigLxp::v1()` / `MAGIA_LXP`), la negociación degrada limpiamente sin romper compatibilidad. El *relay* ciego (`ConfigRelay`) aplica tope RAII de túneles simultáneos (`MAX_TUNELES_ACTIVOS = 512`), timeouts finitos de inactividad/escritura y buffers por dirección acotados a `16 KiB` para imponer contrapresión real sin crecimiento de RAM (`v4.6.0`).

| Verbo / Estado | Código | Uso |
| :--- | :---: | :--- |
| `OBTENER` | `1` | Solicita páginas `text/lux`, archivos, cápsulas WASM o consultas de bóveda |
| `ENVIAR` | `2` | Envía datos cifrados a una ruta del nodo |
| `SUSCRIBIR` | `3` | Abre un flujo multiplexado de eventos (`Evento=21` hasta `FinFlujo=22`) |
| `INVOCAR` | `4` | Llamada RPC binaria hacia un servicio o proceso del nodo |
| `EstadoLxp::Prohibido` | `43` | Rechazo explícito equivalente a HTTP `403` (`v4.7.0`, usado por `ServidorBovedaLxp` en lista blanca/huella) |

### Política de auditoría de cápsulas WASM (`lux navegar`)

| Nivel de riesgo | Condición | Acción por defecto |
| :--- | :--- | :--- |
| **PURO** | 0 imports del SO (caja cerrada) | Ejecuta en sandbox sin aviso |
| **SEGURO** | Solo `consola`, `tiempo` y/o `cripto` en `lux.permisos` | Muestra auditoría y ejecuta en sandbox |
| **SENSIBLE** | Solicita `archivos`, `red`, `sistema`, `entorno`, `base_datos`, `estado`, `kernel`, `teclado` o carece de metadatos Lux | Bloquea y exige confirmación `[s/N]` (o `--confiar`) |

### Comandos CLI de LuxNet

```bash
lux identidad crear | mostrar | firmar <nombre.lux> <endpoint> [--ttl-horas N]
lux libreta registrar <nombre.lux> <endpoint> | importar <linea> | listar | resolver <lux://...> | borrar <nombre.lux>
lux relay [--escuchar 0.0.0.0:9555]
lux publicar <directorio_o_archivo> [--escuchar host:puerto | --relay host:puerto] [--nombre sitio.lux]
lux navegar <lux://...> [--endpoint host:puerto|relay://...] [--solo-auditar] [--confiar] [--guardar ruta]
```

---

## 15. Primitivas LuxNet, Salas Multi-cliente y LVNC/1 (`v3.7.0 – v3.8.0`)

Requieren `pide luxnet` (o `pide luxnet "<destino>"`). Permiten levantar servidores/clientes `LXP/1` desde código Lux, difundir deltas gráficos `LMDF` en salas multi-cliente y conectarse con el visor `lux vnc` (celdas y TrueColor RGBA 24-bit `▀`).

| Firma |
| :--- |
| `luxnet_mi_id() -> texto` |
| `luxnet_escuchar(texto) -> entero` |
| `luxnet_puerto(entero) -> entero` |
| `luxnet_aceptar(entero, entero) -> entero` |
| `luxnet_conectar(texto) -> entero` |
| `luxnet_enviar(entero, texto, entero, texto, texto, bytes) -> booleano` |
| `luxnet_recibir(entero, entero) -> mapa<texto>` |
| `luxnet_responder(entero, entero, entero, texto, bytes) -> booleano` |
| `luxnet_emitir(entero, entero, texto, bytes) -> booleano` |
| `luxnet_recibir_respuesta(entero, entero) -> mapa<texto>` |
| `luxnet_cuerpo_bytes(entero) -> bytes` |
| `luxnet_cerrar(entero) -> booleano` |
| `luxnet_sala_unir(texto, entero, entero) -> booleano` |
| `luxnet_sala_salir(texto, entero) -> booleano` |
| `luxnet_sala_difundir(texto, texto, bytes) -> entero` |
| `luxnet_sala_recibir(texto, entero) -> mapa<texto>` |
| `luxnet_sala_contar(texto) -> entero` |

```bash
lux vnc 127.0.0.1:9443
lux vnc lux://carc3lt.lux/
lux vnc relay://host:9555/@id_hex
```

---

## 16. Puente Políglota y Workers NDJSON (`v4.0.0 – v4.6.0`, `pide puente`)

Permite orquestar intérpretes externos (**Python 3, PHP, Bash, Java, Node.js**) desde el sandbox WASM sin pasar por un *shell* intermedio, con entorno depurado (`env_clear()` más lista blanca mínima), `current_dir` confinado, *timeout* estricto y *workers* persistentes conectados al microkernel `NucleoLux` mediante NDJSON.

> **Endurecimiento Unix en `pre_exec` (`v4.6.0`, `src/puente.rs`):** usa exclusivamente llamadas *async-signal-safe* de `libc`: `setpgid(0, 0)` para matar todo el árbol hijo (`kill(-pid, SIGKILL)`) al expirar un *timeout* o detener un *worker* sin dejar procesos huérfanos; `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)`; `setrlimit` acotado en `RLIMIT_CORE = 0`, `RLIMIT_FSIZE` (`64 MiB` por defecto) y `RLIMIT_NOFILE` (`256` por defecto respetando el límite duro del sistema, evitando `RLIMIT_AS` agresivo en Termux/Python/Node/JVM); y aislamiento opcional *best-effort* de namespaces Linux (`unshare(CLONE_NEWNET)` y `unshare(CLONE_NEWIPC)`) con degradación segura si el kernel responde `EPERM`/`ENOSYS`/`EINVAL`.

| Función | Firma | Descripción |
| :--- | :--- | :--- |
| `puente_disponible` | `(binario: texto) -> booleano` | Comprueba si un binario autorizado existe en el `PATH` del sistema |
| `puente_ejecutar` | `(binario: texto, args: lista<texto>, entrada: texto, timeout_ms: entero) -> mapa<texto>` | Ejecuta un proceso puntual y devuelve `ok`, `codigo`, `salida`, `error` y `timeout` |
| `puente_lanzar` | `(uri: texto, binario: texto, args: lista<texto> [, politica: texto]) -> entero` | Inicia un *worker* persistente NDJSON y lo registra en `NucleoLux` bajo `lux://proc/...`; admite `politica` opcional (`"si_falla"` por defecto, `"nunca"` o `"siempre"`) con auto-recuperación y *backoff* exponencial cancelable (`v4.2.0`) |
| `puente_llamar` | `(uri: texto, asunto: texto, carga: texto, timeout_ms: entero) -> mapa<texto>` | Envía una petición RPC correlacionada al *worker* y devuelve `ok`, `carga` y `error` |
| `puente_detener` | `(uri: texto) -> booleano` | Detiene el *worker* externo y lo da de baja del microkernel |
| `puente_estado` | `(uri: texto) -> mapa<texto>` | Devuelve el estado de supervisión del *worker* (`existe`, `uri`, `estado`, `activo`, `pid`, `os_pid`, `politica`, `reinicios`, `backoff_ms`, `ultimo_error`) (`v4.2.0`) |

---

## 17. Docker Engine API, Empaquetado OCI y Sidecar Inverso (`v4.0.0`, `pide docker`)

### Primitivas Docker Engine API (HTTP/1.1 nativo sobre `unix://` o `tcp://`)

| Función | Firma | Descripción |
| :--- | :--- | :--- |
| `docker_ping` | `(endpoint: texto) -> booleano` | Verifica disponibilidad del Docker Engine (`unix:///var/run/docker.sock` o `tcp://host:2375`) |
| `docker_listar` | `(endpoint: texto, todos: booleano) -> texto` | Devuelve el JSON de contenedores activos (o todos si `todos = verdadero`) |
| `docker_ejecutar` | `(endpoint: texto, imagen: texto, cmd: lista<texto>, env: lista<texto>, timeout_ms: entero) -> mapa<texto>` | Valida la imagen contra `pide docker`, crea, ejecuta, espera, recoge logs y limpia el contenedor |
| `docker_logs` | `(endpoint: texto, contenedor_id: texto, ultimas: entero) -> texto` | Obtiene `stdout`/`stderr` desempaquetando el *framing* multiplexado de 8 bytes |
| `docker_detener` | `(endpoint: texto, contenedor_id: texto) -> booleano` | Envía orden de detención limpia a un contenedor |

### CLI de empaquetado OCI y Sidecar NDJSON (`lux puente`)

```bash
lux empaquetar --docker app.lux --salida dist-docker --puerto 8080
lux puente                                             # Sidecar NDJSON en stdin/stdout
lux puente --socket /tmp/lux.sock                      # Sidecar NDJSON en socket Unix
lux puente --sdk python|php|bash|java|todos -o lux_sdk # Conectores de cero dependencias
```

Acciones NDJSON soportadas por el *sidecar*: `ping`, `auditar`, `ejecutar`, `luxnet_id` y `luxnet_enviar`.

---

## 18. Manifiesto `lux.toml`, Supervisor `lux servicio`, `lux vigilar`, REPL y CLI (`v4.3.0 – v4.7.0`)

### Manifiesto declarativo `lux.toml` (`src/manifiesto.rs`)

Permite definir metadatos de compilación, límites de sandbox, política de capacidades, sellado o desbloqueo de bóveda `.luxb`, variables de entorno aisladas (sin contaminar `std::env` del proceso padre), perfiles y servicios supervisados. Todas las rutas de archivos del proyecto se validan contra escapes `..`.

| Sección | Claves soportadas | Notas |
| :--- | :--- | :--- |
| `[proyecto]` | `nombre` *(obligatorio)*, `version`, `entrada` *(defecto `"main.lux"`)*, `salida` *(defecto `"<nombre>.wasm"` o `.luxb`)*, `env_archivo`, campos de bóveda (`blindar`, `llave_archivo`, `llave_env`, `frase_env`, `llave_remota`, `servidor_boveda_pub`, `identidad_nodo`, `relay_boveda`) | Define el punto de entrada, artefacto principal y configuración base de bóveda |
| `[construccion]` | `blindar`, `llave_archivo`, `llave_env`, `frase_env` *(y campos remotos heredables si aplica)* | Configura el blindado automático `.luxb` (`v4.7.0`) en `lux construir` |
| `[limites]` | `max_memoria_mb`, `max_combustible` | Límites de memoria lineal y combustible para `wasmi` |
| `[seguridad]` | `permisos_permitidos = [...]`, `permisos_bloqueados = [...]` (`v4.7.0`), `firmar`, `clave_firma`, `autor_firma`, `requerir_sello` (`v4.5.0`, también vía `LUX_FIRMAR`, `LUX_CLAVE_FIRMA`, `LUX_AUTOR_FIRMA`) y campos de bóveda | Lista blanca y lista negra de capacidades evaluadas en `.wasm` y en `permisos_aad` de `.luxb` antes de descifrar |
| `[entorno]` | `CLAVE = "valor"` | Variables inyectadas al entorno del sandbox; precedencia: `env_archivo` < `[entorno]` < `[perfil.<p>.entorno]` < `servicio.env_archivo` |
| `[perfil.<nombre>]` | `entrada`, `salida`, `env_archivo`, `max_memoria_mb`, `max_combustible`, `permisos_permitidos`, `permisos_bloqueados`, campos de bóveda (y subtablas `.limites` / `.entorno`) | Sobrescribe configuración base al pasar `--perfil <nombre>` |
| `[[servicio]]` | `nombre` *(obligatorio)*, `entrada` *(obligatorio, `.lux`, `.wasm` o `.luxb`)*, `salida`, `perfil`, `reiniciar` (`"siempre"`, `"en_fallo"`, `"nunca"`), `salud_url` (`http://...`), `salud_tcp` (`"host:puerto"`), `salud_latido` (ruta archivo), `latido_ttl_ms` *(defecto `15000`, `> 0`)*, `depende_de = [...]`, `espera_dependencia_ms` *(defecto `15000`)*, `gracia_inicio_ms` *(v4.5.0)*, `intervalo_ms`, `env_archivo`, `permisos_permitidos`, `permisos_bloqueados`, campos de bóveda (`blindar`, `llave_archivo`, `llave_env`, `frase_env`, `llave_remota`, `servidor_boveda_pub`, `identidad_nodo`, `relay_boveda`) | `salud_url`, `salud_tcp` y `salud_latido` son mutuamente excluyentes; en `.luxb` remoto, `lux servicio` valida firma y permisos en local antes de lanzar y pasa solo referencias no secretas |

```bash
lux construir [--manifiesto <ruta>] [--perfil <nombre>] [--salida <ruta>] [--verificar] [--firmar|--sin-firma] [--blindar] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>] [--clave <ruta>] [--autor <texto>]
lux ejecutar|correr [--manifiesto <ruta>] [--perfil <nombre>] [--max-memoria MB] [--max-pasos N] [--exigir-firma] [--clave-publica <@hex|ruta>] [--llave-archivo <ruta>|--llave-env <VAR>|--frase-env <VAR>|--llave-remota <h:p> --servidor-pub <@hex|ruta> [--identidad-nodo <key>] [--relay-boveda <h:p>]] [archivo.lux|.wasm|.luxb] [args...]
```

### Supervisor nativo `lux servicio` (`src/servicio.rs`)

Supervisa los servicios declarados en `[[servicio]]` guardando estado atómico en `.lux/servicios/` (`supervisor.pid`, `estado.json`, `control.cmd` y `logs/<servicio>.log`), arrancando en el orden topológico de `depende_de` (esperando que cada dependencia pase a saludable o siga viva hasta `espera_dependencia_ms`) y deteniendo en orden inverso. Incluye *backoff* exponencial (500 ms a 30 000 ms), *healthchecks* no bloqueantes HTTP (`salud_url`), TCP (`salud_tcp`) y archivo de latido con TTL (`salud_latido` + `latido_ttl_ms`, reinicio tras 3 fallos consecutivos tras vencer `gracia_inicio_ms`, limpiando `ultimo_error` al recuperarse), recarga por `SIGHUP`/`recargar`, streaming en vivo `logs --seguir | -f` y validación previa de bóvedas `.luxb` contra `permisos_bloqueados` sin descifrar.

> **Rotación de logs anti-TOCTOU (`v4.6.0`):** en Unix, `EscritorLogRotativo` abre el directorio contenedor con `O_RDONLY | O_DIRECTORY | O_CLOEXEC`, serializa rotaciones mediante `flock(LOCK_EX)`, abre archivos con `openat` (`O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK | O_CREAT | O_APPEND | O_WRONLY`) verificando con `fstat` que sea archivo regular (`S_IFREG`) y rechaza *symlinks*/FIFOs con `fstatat(..., AT_SYMLINK_NOFOLLOW)` antes de rotar atómicamente mediante `renameat` sobre el mismo descriptor de directorio (`5 MiB` y `3` respaldos por defecto).

```bash
lux servicio iniciar   [--manifiesto <ruta>] [--dir-estado <ruta>] [--solo <s1,s2>] [--segundo-plano] [--max-log-bytes N]
lux servicio estado    [--manifiesto <ruta>] [--dir-estado <ruta>] [--json]
lux servicio detener   [--manifiesto <ruta>] [--dir-estado <ruta>] [--servicio <nombre>]
lux servicio reiniciar [--manifiesto <ruta>] [--dir-estado <ruta>] [--servicio <nombre>]
lux servicio recargar  [--manifiesto <ruta>] [--dir-estado <ruta>]
lux servicio logs      <nombre> [--lineas N] [--seguir | -f] [--manifiesto <ruta>] [--dir-estado <ruta>]
```

### Vigilancia unificada (`lux vigilar`) y diagnósticos visuales (`v4.4.0`)

* **Modos de `lux vigilar` (`src/vigilar.rs`):** Hot-Swap en proceso por defecto (`--auto-sanar` opcional), `--reiniciar <archivo.lux>` para reinicio limpio por subproceso Unix aislado, `--probar [ruta] [--filtro txt]` para re-ejecución continua de pruebas, y `--servicio [--manifiesto lux.toml] [--perfil nombre]` para validar proyecto/servicios antes de recargar en verde.
* **Diagnósticos enriquecidos (`src/diagnostico.rs`):** reportes visuales con ubicación exacta, recorte de código fuente alineado en Unicode y sugerencias automáticas por distancia de Levenshtein (controlados vía `NO_COLOR`/`CLICOLOR`).

### REPL interactivo y evaluación rápida (`lux repl`, `src/repl.rs`)

Compila y ejecuta cada turno en el sandbox WASM con detección automática de bloques multilínea (`{}`, `()`, `[]`, `/* ... */`) y *rollback* atómico ante errores de sintaxis, tipos o ejecución.

```bash
lux repl [-e "<codigo>"] [--manifiesto <ruta>] [--perfil <nombre>] [--max-memoria MB] [--max-pasos N] [--pide <cap>]
```

| Meta-comando | Descripción |
| :--- | :--- |
| `:ayuda` / `:h` / `:?` | Muestra la lista de meta-comandos disponibles |
| `:salir` / `:q` | Termina la sesión REPL |
| `:limpiar` / `:reiniciar` | Reinicia definiciones, estado y permisos base de la sesión |
| `:codigo` | Muestra el código `.lux` acumulado en la sesión |
| `:pide <cap>` | Agrega una capacidad a la sesión (ej. `:pide tiempo` o `:pide red("127.0.0.1")`) |
| `:tipo <expr>` | Infiere e imprime el tipo estático real de una expresión sin ejecutar WASM |
| `:cargar <ruta.lux>` | Carga y valida un archivo `.lux` (con *rollback* completo si falla) |
| `:guardar <ruta.lux>` | Exporta el programa limpio acumulado listo para `lux ejecutar` |

### Herramientas nativas de desarrollo (`lux buscar` y `lux parchar`, `v4.5.0`)

Implementadas en `src/herramientas.rs` sin dependencias externas:

```bash
lux buscar <patron> [rutas...] [--ext rs,lux] [-i] [-C N] [-e <patron2>] [--contar] [--json]
lux buscar --lineas <inicio:fin> <archivo...>
lux parchar <archivo> --buscar <txt> --reemplazar <txt> [--esperado N|--todos] [--simular]
lux parchar <archivo> --buscar-archivo <ruta> --reemplazar-archivo <ruta> [--simular]
```

* **`lux buscar`** ignora automáticamente `.git`, `target`, `node_modules`, `.lux` y archivos binarios, y soporta lectura directa de rangos de líneas.
* **`lux parchar`** exige por defecto exactamente 1 coincidencia (configurable con `--esperado N` o `--todos`), escribe de forma atómica y muestra un *diff* compacto recortando prefijo y sufijo común con `--simular`.

---

## 19. Bóveda Binaria `.luxb` (π-AEAD) y Desbloqueo Remoto en RAM (`v4.7.0`)

Implementada sin dependencias externas adicionales en `src/boveda.rs` y `src/boveda_remota.rs` (reutilizando `ring`, `src/luxnet.rs`, `src/lxp.rs` y `src/sello.rs`) para distribuir y ejecutar módulos WebAssembly cifrados en reposo con verificación pública de firma y permisos antes de descifrar.

### Formato binario `.luxb` versión 1 (*Encrypt-then-Sign*, `src/boveda.rs`)

* **Cabecera mágica (`MAGIC_BOVEDA`):** `b"LUX\xCF\x80\x01"` (6 bytes: `LUX` + `π` UTF-8 + versión `0x01`), codificación *little-endian*, validación previa de todas las longitudes antes de reservar RAM y tope duro `MAX_BOVEDA_BYTES = 64 MiB`.
* **Constantes verificables *Nothing-Up-My-Sleeve* (`PI_DOMINIO_64`):** primeros 64 bytes exactos de la expansión hexadecimal fraccionaria de `π` (`243F6A88...B5470917`), verificados independientemente en pruebas unitarias mediante el algoritmo **BBP** (*Bailey–Borwein–Plouffe*). Se emplean como contexto de separación de dominio (nunca como secreto) en HKDF-SHA256, PBKDF2, AAD (`cabecera || PI_DOMINIO_64`) y firma (`DOMINIO_FIRMA_BOVEDA || PI_DOMINIO_64 || payload_hasta_ciphertext`).
* **Estructura de campos:** `magic` (6 B) → `modo` (1 B: `Llave256 = 0x01` o `FrasePbkdf2 = 0x02`) → `iteraciones_pbkdf2` (`u32`, `0` en `Llave256`; defecto `600_000`, rango `100_000..=20_000_000` en `FrasePbkdf2`) → `tamano_bloque_padding` (`u16`, defecto `4096` bytes) → `timestamp_unix` (`u64`) → `salt` (32 B CSPRNG de `SystemRandom`) → `clave_pub_ed25519` (32 B) → `autor` (`u16` + UTF-8 ≤ 128 B) → `permisos_aad` (`u32` + sección `lux.permisos` extraída del `.wasm`, ≤ 64 KiB) → `len_ciphertext` (`u32`) + `ciphertext` (**ChaCha20-Poly1305** con tag de 16 B sobre `[tamano_real_wasm: u32][wasm][padding_CSPRNG]` alineado a bloques de 4 KiB) → `firma_ed25519` (64 B).
* **Orden estricto de apertura (`abrir_boveda` / `inspeccionar_boveda`):** parsea cabecera acotada, verifica **primero** la firma Ed25519 (abortando antes de derivar claves o descifrar si falla o no coincide la clave pública esperada), deriva clave/nonce vía HKDF-SHA256 (o PBKDF2-HMAC-SHA256 + HKDF-SHA256), autentica AAD en ChaCha20-Poly1305, retira *padding* y comprueba que los permisos reales del `.wasm` descifrado coincidan exactamente con `permisos_aad`.
* **Higiene de memoria y archivos llave `0600`:** `BufferSecreto` sobrescribe su contenido con ceros mediante `std::ptr::write_volatile` + `compiler_fence(Ordering::SeqCst)` al ejecutarse `Drop` (al ejecutar `.luxb` se liberan tanto la credencial como el WASM plano justo tras instanciar `wasmi`). Las utilidades `escribir_archivo_llave_seguro` y `leer_archivo_llave_seguro` codifican 64 hex chars, prohíben *symlinks* (`O_NOFOLLOW` en Unix) y verifican por `fstat` archivo regular sin bits de grupo u otros (`(st_mode & 0o077) == 0`, máximo `0600`/`0400`).

### Subcomandos CLI `lux boveda` y desbloqueo remoto en RAM (`LXP/2`, `src/boveda_remota.rs`)

```bash
# Offline: generar llave 0600, blindar al compilar (o sellar .wasm), verificar, auditar y ejecutar
lux boveda generar-llave [-o <ruta>]
lux compilar app.lux --blindar (--llave-archivo <ruta> | --llave-env <VAR> | --frase-env <VAR>) [--clave <identidad.key>] [--autor <txt>] -o app.luxb
lux boveda sellar <app.wasm> -o <app.luxb> (--llave-archivo <ruta> | --llave-env <VAR> | --frase-env <VAR>) [--clave <identidad.key>] [--autor <txt>]
lux verificar app.luxb [--clave-publica <@hex|ruta>]
lux auditar app.luxb [--json]
lux boveda inspeccionar app.luxb [--clave-publica <@hex|ruta>]
lux correr app.luxb --llave-archivo <ruta>

# Remoto en RAM por LXP/2 (X25519 PFS + Ed25519 mutuo, política deny-by-default)
lux boveda servir [--escuchar <host:puerto>] [--relay <host:puerto>] --llave-archivo <ruta> (--permitir <@hex|ruta>)+ [--huella <sha256_hex> | --boveda <app.luxb>] [--clave <identidad_servidor.key>]
lux correr app.luxb --llave-remota <host:puerto> --servidor-pub <@hex|ruta> [--identidad-nodo <ruta.key>] [--relay-boveda <host:puerto>]
```

* **`ServidorBovedaLxp` y `solicitar_llave_remota_lxp`:** el servidor indexa llaves envueltas en `BufferSecreto<[u8; 32]>` por huella SHA-256 del `.luxb` (o `"*"`), autentica la clave pública del peer en el *handshake* LXP/2, responde `EstadoLxp::Prohibido (43)` ante lista vacía, peer no autorizado o huella distinta en `/boveda/v1/llave`, y aplica límites anti-DoS (`DEFAULT_TIMEOUT_BOVEDA_REMOTA = 5 s`, `MAX_SESIONES_BOVEDA_CONCURRENTES = 64`).
* **Regla de seguridad previa a la red:** antes de abrir cualquier socket hacia `--llave-remota` o `--relay-boveda`, tanto `lux ejecutar`/`correr` como `lux servicio` validan localmente la cabecera, firma Ed25519 y `permisos_aad` contra `permisos_permitidos`/`permisos_bloqueados`; si el `.luxb` está alterado o viola la política, abortan sin tocar la red.

---

## 20. Ejemplos integradores

### A. Microkernel incrustado (`v3.5.0`, `ejemplos/v35_microkernel.lux`)

```lux
// Lux v3.5.0 — Microkernel incrustado con direccionamiento propio (lux://)
pide consola
pide kernel

// 1. Segmento de memoria compartida acotado en lux://mem/*
kernel_mem_crear("lux://mem/config", 32)
fijo VERSION_MEM = kernel_mem_escribir("lux://mem/config", 0, a_bytes("LUX-MK-3.5"))

// 2. Lanzar un proceso hijo WASM aislado con cuota de fuel y supervisión 'si_falla'
fijo CODIGO_WORKER = "pide kernel\nsea req = kernel_recibir(3000)\nsi contiene(req, \"asunto\") {\n    sea banner = a_texto(kernel_mem_leer(\"lux://mem/config\", 0, 10))\n    kernel_responder(a_entero(req[\"corr_id\"]), banner + \" -> \" + req[\"carga\"] + \" (@\" + a_texto(kernel_mi_pid()) + \")\")\n}\n"
fijo PID_WORKER = kernel_lanzar("lux://proc/worker", CODIGO_WORKER, 5000000, "si_falla")

// 3. Otorgar solo lectura sobre lux://mem/config y montar alias lógico estilo Plan 9
kernel_mem_otorgar("lux://mem/config", PID_WORKER, falso)
kernel_montar("lux://servicio/activo", "lux://proc/worker")

// 4. RPC síncrono sobre el alias lógico + introspección /proc virtual
sea respuesta = kernel_llamar("lux://servicio/activo", "saludar", "Hola Microkernel", 3000)
muestra "PID raíz     : @" + a_texto(kernel_mi_pid())
muestra "PID worker   : @" + a_texto(PID_WORKER)
muestra "Mem versión  : " + a_texto(VERSION_MEM)
muestra "Respuesta RPC: " + respuesta
muestra "Resumen /proc: " + kernel_inspeccionar("lux://sistema/resumen")
```

### B. Plataforma Edge Autónoma (`v3.0 – v3.5`, `ejemplos/v30_plataforma_edge.lux`)

Plataforma Edge completa con workers multi-núcleo, caché HTTP Zero-WASM, colas asíncronas con DLQ, tarea Cron periódica y endpoint `/metrics` en formato Prometheus:

```lux
// Lux v3.5.0 — Plataforma Edge Autónoma:
// Firewall v2.6 + Workers Multi-Núcleo v2.7 + Edge Router v2.8 + Edge KV/Caché v2.9
// + Colas Asíncronas (DLQ) + Tareas Cron + Prometheus & OTLP v3.0

pide consola
pide red "127.0.0.1:8080"
pide estado
pide tiempo

funcion procesar_webhook(msg: mapa<texto>) -> vacio {
    kv_incrementar("webhooks_procesados", 1, 0)
    sea cola = msg["cola"]
    sea mid = msg["id"]
    sea intento = msg["intento"]
    sea carga = msg["carga"]
    muestra "[COLA ${cola}] id=${mid} intento=${intento} carga=${carga}"
}

funcion latido_borde() -> vacio {
    kv_poner("ultimo_latido_ms", a_texto(ahora_ms()), 30000)
}

funcion manejar(req: mapa<texto>) -> vacio {
    sea id = req["id"]
    sea srv = a_entero(estado_leer("srv_id"))

    coincidir req["ruta"] {
        "/evento" => {
            si cola_enviar("webhooks", req["cuerpo"]) {
                http_responder(id, 202, {}, "Evento encolado")
            } sino {
                http_responder(id, 503, {}, "Cola de webhooks llena")
            }
        }
        "/dlq" => {
            sea dlq = cola_dlq_leer("webhooks", 20)
            http_responder(id, 200, {"Content-Type": "application/json"}, dlq)
        }
        "/metrics" => {
            sea prom = metricas_prometheus(srv)
            http_responder(id, 200, {"Content-Type": "text/plain; version=0.0.4"}, prom)
        }
        "/detener" => {
            http_responder(id, 200, {}, "Apagando Lux v3.5.0...")
            http_servir_detener(srv)
        }
        _ => http_responder(id, 404, {}, "Ruta no encontrada")
    }
}

cola_crear("webhooks", 512, 3)
cola_consumir_con("webhooks", procesar_webhook, 2)
sea cron_id = tarea_cada("latido", 5000, latido_borde)

sea srv = http_escuchar("127.0.0.1:8080")
estado_guardar("srv_id", a_texto(srv))
http_cache_activar(srv, 512, 16)

muestra "Lux v3.5.0 escuchando en http://127.0.0.1:${http_puerto(srv)} (4 workers + 2 consumidores de cola + cron)"
http_servir_con(srv, manejar, 4)

tarea_detener(cron_id)
http_cerrar(srv)
muestra "Lux v3.5.0 detenido limpiamente."
```
---

## Novedades de Sintaxis, Manifiesto y CLI (`v5.0.0`)

### Hot-Swap atómico en Microkernel

| Función | Descripción |
| :--- | :--- |
| `kernel_recargar(destino: texto, nuevo_codigo: texto, fuel: entero) -> entero` | Recarga un proceso preservando IPC FIFO, handles y memoria, con rollback ante fallos. |

### Dependencias con capacidades acotadas

```toml
[dependencias.fechas]
ruta = "libs/fechas.lux"
sha256 = "<hex_64_opcional_en_local>"
permisos = []
```

### Empaquetado autónomo

```bash
lux empaquetar programa.lux
```

### Compilación Edge ESM

```bash
lux compilar programa.lux --target edge
```

### Optimizador AST

- Constant folding.
- Eliminación de ramas muertas.
- Dead Code Elimination (DCE).
- Simplificación de expresiones constantes.

---

## 21. Diccionario LSP, Auditoría en Vivo y Corrector Levenshtein (`v5.0.5 – v5.1.1`)

El compilador, el servidor `lux lsp` y el CLI incorporan detección de errores tipográficos basada en distancia de Levenshtein (`diagnostico::sugerir_cercano` y `diccionario::sugerir_similares`):

* **Código `.lux` y LSP (`v5.0.5`):** autocompletado contextual, `signatureHelp`, auditoría en vivo (capacidades `pide` sin usar, identificadores/funciones mal escritas) y *Quick-Fixes* automáticos en VS Code.
* **CLI y subcomandos (`v5.1.1`):** sugerencias automáticas `¿Quisiste decir '...'?` ante errores de escritura en subcomandos principales (`lux espector` → `lux espectro`), subcomandos de `lux espectro`, perfiles acústicos y banderas (`--exigir-fimra` → `--exigir-firma`).

---

## 22. Lux Espectro v4.1 — Capa Física Acústica (`v5.1.0`)

Transmite y ejecuta cápsulas `.wasm` o pulsos de telemetría por sonido (aire/cable) sin red ni Bluetooth, combinando **OFDM / Ping-Pong M-FSK**, codificación sin tasa **RLNC GF(256)** (sobrecarga 0 %), compresión **LZSS** y verificación de firma **Ed25519** previa al sandbox.

### Perfiles acústicos (`--perfil`)

| Perfil | Modulación y banda | Uso recomendado |
| :--- | :--- | :--- |
| `ultra-turbo` | OFDM π/4-DQPSK ultrasónico | Máxima velocidad en entorno limpio |
| `ultra` | OFDM DBPSK ultrasónico *(defecto)* | Balance velocidad/robustez inaudible |
| `ultra-largo` | Ultrasónico de largo alcance | Mayor alcance y resistencia a ruido |
| `audible` | M-FSK banda audible | Altavoces/micrófonos con recorte en altas frecuencias |
| `piezo` | Ping-Pong M-FSK | Bocinas piezoeléctricas, eco largo y ruido extremo |
| `auto` | Detección automática *(solo recepción)* | Prueba perfiles en orden al escuchar WAV o `stdin` |

### Subcomandos de `lux espectro`

```bash
# 1. Modular cápsula .wasm (o datos binarios) a WAV o flujo PCM s16le 48kHz en stdout
lux espectro emitir <archivo.wasm|datos> [--tipo wasm|datos] [--perfil <banda>] [--red <factor>] (-o <salida.wav> | --stdout)

# 2. Emitir pulso compacto de telemetría (GPS, BPM, temperatura, batería, bandera SOS)
lux espectro pulso [--lat <deg>] [--lon <deg>] [--bpm <N>] [--temp <C>] [--bat <0-100>] [--sos] [--perfil <banda>] [--red <factor>] (-o <salida.wav> | --stdout)

# 3. Decodificar desde archivo WAV con verificación Ed25519 opcional y ejecución en sandbox
lux espectro escuchar <entrada.wav> [--perfil auto|<banda>] [--guardar <ruta>] [--exigir-firma] [--clave-publica <@hex|ruta>] [--ejecutar]

# 4. Recepción en streaming en vivo por stdin (corte temprano al completar K/K bloques)
lux espectro escuchar-vivo [--rate <Hz>] [--canales <1|2>] [--formato s16le|f32le] [--perfil auto|<banda>] [--guardar <ruta>] [--exigir-firma] [--clave-publica <@hex|ruta>] [--ejecutar]
```

### Ejemplo de flujo firmado de extremo a extremo (pipe en vivo)

```bash
lux compilar agente.lux -o agente.wasm
lux firmar agente.wasm --clave mi_llave.key --autor "CARC3LT" --salida agente_firmado.wasm
lux espectro emitir agente_firmado.wasm --perfil ultra-turbo --red 1.8 --stdout \
  | lux espectro escuchar-vivo --rate 48000 --perfil auto --exigir-firma --clave-publica @<hex_ed25519> --ejecutar
```

---

## 23. Lux Cronos — Multiversos y Backtracking Determinista (`v5.2.0`)

**Lux Cronos** añade ejecución no determinista controlada sobre WebAssembly mediante una **cinta de decisiones determinista** (DFS lexicográfico con poda inmediata por *trap* WASM). Requiere declarar `pide cronos` y mantiene aislamiento estricto: `lux cronos` rechaza capacidades con efectos secundarios (`archivos`, `sistema`, `red`, `base_datos`, `estado`, `kernel`, `luxnet`, `puente`, `docker`, `teclado`) para garantizar que las líneas temporales colapsadas nunca alteren el exterior.

### Funciones nativas (`pide cronos`)

| Función | Firma | Comportamiento |
| :--- | :--- | :--- |
| `cronos_elegir` | `cronos_elegir(min: entero, max: entero) -> entero` | Bifurca el universo actual en una rama por cada entero en `[min, max]` |
| `cronos_exigir` | `cronos_exigir(condicion: booleano)` | Colapsa la línea temporal al instante si `condicion` es falsa y retrocede al siguiente universo |
| `cronos_puntuar` | `cronos_puntuar(puntos: entero)` | Asigna puntuación al universo actual para optimización en `--modo mejor` |
| `cronos_universo` | `cronos_universo() -> entero` | Devuelve el ID numérico de la línea temporal en ejecución |

### Subcomando CLI `lux cronos`

```bash
# Primera solución válida (defecto)
lux cronos problema.lux

# Explorar todo el espacio y conservar la mejor puntuación
lux cronos mochila.lux --modo mejor --json

# Recolectar todas las soluciones con límites de seguridad explícitos
lux cronos reinas.wasm --modo todos --max-universos 10000 --max-profundidad 64 --max-pasos 5000000
```

---

## 24. Ergonomía del Lenguaje, Métodos y Módulos con Alias (`v5.4.0`)

* **Métodos en `estructura` con receptor `yo`:** se declaran con `funcion Tipo.metodo(yo, ...)` (con acceso explícito `yo.campo` o implícito a los campos del receptor), soportan encadenamiento y propagación de `lanzar`.
* **Importaciones con alias:** `importar "ruta/modulo.lux" como m` expone funciones, constantes, variables y tipos calificados (`m.MiTipo`) en un espacio de nombres estático con cero sobrecarga en WASM.
* **Identificadores Unicode y sintaxis moderna:** identificadores en español con `ñ` y tildes (`áéíóúü`), comentarios de bloque `/* ... */`, rangos inclusivos `0..=10`, asignación compuesta (`+=`, `-=`, `*=`, `/=`, `%=`) y comas finales en listas, mapas y llamadas.

---

## 25. Motor Cranelift (`--turbo` / AOT `LXA1`), Contenedores `LXZ1` y `mimalloc` (`v5.5.0`)

### Compresión verificada `LXZ1` (Zstd + SHA-256)

`lux construir`, `lux empaquetar` y el precompilador AOT soportan el contenedor binario **`LXZ1`** (Zstd con verificación de huella SHA-256 previa a la descompresión y límites estrictos anti-bomba de descompresión). Tanto `lux inspeccionar` como `lux auditar` aceptan artefactos `LXZ1` (WASM o AOT `LXA1`) sin ejecutar código.

### Motor Cranelift JIT y AOT (`--features turbo`)

Compilando con `--features turbo`, Lux habilita ejecución nativa mediante Cranelift (JIT en memoria con `--turbo` y artefactos precompilados AOT `LXA1` comprimidos en `LXZ1` con `--aot`), manteniendo paridad con `wasmi`, control de combustible (*fuel*) y validación *fail-closed* de `lux.permisos` antes de instanciar.

| Capacidad `pide` | Hostcalls activos en Cranelift (`--turbo` / AOT) |
| :--- | :--- |
| `consola` | `wasi_snapshot_preview1.fd_write` |
| `teclado` | `wasi_snapshot_preview1.fd_read` (`leer`, `leer_todo`) |
| `archivos` | 10 primitivas sobre `sandbox_fs` (Zero-TOCTOU) |
| `sistema` | `argumentos`, `ejecutar_comando` (lista blanca estricta), `ejecutar_shell` (solo permiso libre) |
| `entorno` | `var_entorno` (lista blanca y prioridad de `lux.toml`) |
| `tiempo` | `clock_time_get`, `ahora_ms`, `dormir` (con recarga de combustible) |
| `cripto` | 13 primitivas sobre `ring` (`sha256*`, `hmac_sha256*`, `hex_*`, `base64*`, `aleatorio_bytes`, `uuid_v4`, `comparar_constante`) |

```bash
# Compilar lux con motor Cranelift habilitado
cargo build --release --features turbo

# Generar artefacto WASM comprimido (LXZ1) o precompilado nativo AOT + Zstd (LXA1 en LXZ1)
lux construir --zstd --manifiesto lux.toml
lux construir --aot --manifiesto lux.toml

# Ejecutar en modo Cranelift (JIT para .lux/.wasm o nativo para AOT LXA1)
lux ejecutar --turbo dist/app.wasm

# Auditar e inspeccionar artefactos LXZ1 / LXA1 sin ejecutarlos
lux inspeccionar dist/app.wasm
lux auditar dist/app.wasm --json
```

### Asignador global `mimalloc` por defecto en el CLI

Desde `v5.5.0`, la feature `cli` activa `mimalloc` por defecto en targets nativos para acelerar la compilación concurrente y reducir fragmentación, manteniendo el perfil `--no-default-features --features playground` (WebAssembly) 100 % libre de `mimalloc`.
