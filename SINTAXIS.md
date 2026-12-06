# Diccionario de Sintaxis — Lux v1.7.0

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
| **Control de flujo** | `si`, `sino`, `mientras`, `para`, `en`, `retorna`, `romper`, `continuar` |
| **Excepciones** | `intentar`, `capturar`, `lanzar` |
| **Lógica y booleanos** | `verdadero`, `falso`, `y`, `o`, `no` |
| **Tipos integrados** | `entero`, `decimal`, `booleano`, `texto`, `bytes`, `vacio`, `lista`, `mapa` |

> **Nota:** Los nombres `_start` y `memory` también están reservados por WebAssembly y no pueden usarse para definir funciones.

---

## 2. Tipos de datos y literales

| Tipo | Descripción | Ejemplos de literal |
| :--- | :--- | :--- |
| `entero` | Número entero (base 10 o hexadecimal) | `42`, `0`, `0xFF`, `0X1A` |
| `decimal` | Número de punto flotante | `3.14`, `0.5` |
| `booleano` | Valor lógico | `verdadero`, `falso` |
| `texto` | Cadena UTF-8 entre comillas dobles (soporta escapes `\n`, `\"`, `\\`, etc.) | `"Hola Lux"` |
| `bytes` | Búfer binario crudo | `crear_bytes(16)`, `a_bytes("hola")` |
| `vacio` | Sin valor de retorno (en funciones) | *(implícito si se omite `-> tipo`)* |
| `lista<T>` | Arreglo dinámico tipado | `[1, 2, 3]`, `["a", "b"]` |
| `mapa<T>` | Tabla hash $O(1)$ de claves `texto` a valores `T` | `{"clave": "valor"}` |
| `MiEstructura` | Tipo definido con `estructura` | `Usuario { nombre: "Ana", edad: 25 }` |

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
sea version: texto = "1.7.0"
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
    muestra "Hola, " + nombre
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

Captura tanto errores lanzados por tu código con `lanzar` (siempre de tipo `texto`) como errores del runtime (JSON, red, TLS, HTTP, archivos, sistema).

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
    muestra "Error capturado: " + err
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
| `pide archivos` | Acceso general a archivos | Todas las funciones de archivos, bytes en disco y lectura de PEM en `tls_escuchar` |
| `pide archivos "./datos"` | **Sandbox granular** | Restringe operaciones de disco y carga de certificados PEM a esa ruta (con protección anti *path-traversal*) |
| `pide sistema` | Sistema operativo completo | `ejecutar_comando`, `ejecutar_shell`, `var_entorno`, `argumentos` |
| `pide sistema "git"` | **Sandbox granular** | Lista blanca de comandos permitidos (bloquea `ejecutar_shell`) |
| `pide red` | Red abierta | Todas las funciones `ws_*`, `tcp_*`, `tls_*`, `http_*`, `tcp_puente` y `ws_puente_tcp` |
| `pide red "api.github.com:443"` | **Sandbox granular** | Restringe conexiones salientes, redirecciones HTTP y puertos de escucha a los `host:puerto` declarados (admite múltiples líneas `pide red`) |

> **Doble candado en `tls_escuchar`:** requiere simultáneamente `pide red` (para el puerto de escucha) y `pide archivos` (para leer los archivos `cert.pem` y `clave.pem`).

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
| `a_bytes(x) -> bytes` | Convierte un `texto` a su representación UTF-8 en `bytes` |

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

### Sistema Operativo (`pide sistema`)

| Función | Descripción |
| :--- | :--- |
| `ejecutar_comando(programa, args) -> texto` | Ejecuta un binario con una `lista<texto>` de argumentos y devuelve su salida |
| `ejecutar_shell(cmd: texto) -> texto` | Ejecuta un comando en el shell (deshabilitado si hay `pide sistema` granular) |
| `var_entorno(nombre: texto) -> texto` | Lee una variable de entorno |
| `argumentos() -> lista<texto>` | Devuelve los argumentos pasados al programa desde la CLI |

### WebSockets RFC 6455 (`ws://` y `wss://`, `pide red`)

| Función | Descripción |
| :--- | :--- |
| `ws_escuchar(direccion: texto) -> entero` | Abre un servidor TCP/WebSocket en `"host:puerto"` y devuelve su ID |
| `ws_puerto(srv_id: entero) -> entero` | Devuelve el puerto real asignado al servidor (útil con puerto `0`) |
| `ws_aceptar(srv_id: entero) -> entero` | Espera un cliente, completa el *handshake* (timeout 5 s), recarga combustible WASM y devuelve el ID de conexión |
| `ws_conectar(url: texto) -> entero` | Conecta como cliente a `"ws://..."` (puerto por defecto `80`) o `"wss://..."` (TLS 1.2/1.3 nativo, puerto por defecto `443`) y devuelve el ID de conexión |
| `ws_enviar(id: entero, msg: texto)` | Envía un mensaje de texto WebSocket (timeout escritura 15 s) |
| `ws_recibir(id: entero) -> texto` | Recibe un mensaje de texto WebSocket (timeout lectura 30 s) |
| `ws_enviar_bytes(id: entero, datos: bytes)` | Envía una trama binaria WebSocket |
| `ws_recibir_bytes(id: entero) -> bytes` | Recibe una trama binaria WebSocket |
| `ws_cerrar(id: entero)` | Envía trama de cierre y cierra el socket o servidor |

### Sockets TCP, TLS 1.2/1.3 y puentes concurrentes (`pide red`)

| Función | Descripción |
| :--- | :--- |
| `tcp_escuchar(direccion: texto) -> entero` | Abre un listener TCP crudo en `"host:puerto"` y devuelve su ID |
| `tcp_puerto(srv_id: entero) -> entero` | Devuelve el puerto real asignado al servidor TCP o TLS (útil con puerto `0`) |
| `tcp_aceptar(srv_id: entero) -> entero` | Acepta una conexión TCP entrante y recarga el combustible WASM para servidores 24/7 |
| `tcp_conectar(direccion: texto) -> entero` | Conecta por TCP a `"host:puerto"` (timeout de conexión 5 s) y devuelve su ID |
| `tls_conectar(direccion: texto) -> entero` | Abre una conexión cliente TLS 1.2/1.3 (`rustls` + `webpki-roots`) hacia `"host:puerto"` y devuelve un ID compatible con `tcp_*` y puentes |
| `tls_escuchar(direccion: texto, cert_pem: texto, clave_pem: texto) -> entero` | Abre un servidor con terminación TLS nativa leyendo certificados PEM (**requiere `pide red` y `pide archivos`**) |
| `tls_aceptar(srv_id: entero) -> entero` | Acepta una conexión TLS entrante, completa el *handshake*, recarga el combustible WASM y devuelve un ID compatible con `tcp_*` y puentes |
| `tcp_leer(id: entero, max: entero) -> bytes` | Lee hasta `max` bytes crudos de un socket TCP o TLS (tope 1 MB por lectura) |
| `tcp_escribir(id: entero, datos: bytes) -> entero` | Escribe `datos` en el socket TCP o TLS y devuelve la cantidad de bytes enviados |
| `tcp_timeout(id: entero, seg: entero)` | Configura timeout de lectura/escritura en segundos sobre un socket TCP, TLS o WS (`0` = sin límite) |
| `tcp_cerrar(id: entero)` | Cierra un socket o servidor TCP/TLS |
| `tcp_puente(id_a: entero, id_b: entero)` | Transfiere ambos sockets (TCP o TLS) al host Rust para reenvío bidireccional concurrente sin copias por WASM (máx. 512 puentes) |
| `ws_puente_tcp(id_ws: entero, id_tcp: entero)` | Conecta un WebSocket (`ws://` o `wss://`) con un socket TCP/TLS en el host Rust respondiendo pings automáticamente |

### Cliente HTTP/HTTPS nativo (`pide red`)

| Función | Descripción |
| :--- | :--- |
| `http_obtener(url: texto) -> mapa<texto>` | Realiza una petición `GET` sobre `http://` o `https://` y devuelve el mapa de respuesta |
| `http_enviar(metodo: texto, url: texto, cabeceras: mapa<texto>, cuerpo: texto) -> mapa<texto>` | Envía una petición REST (`GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `HEAD`, `OPTIONS`) con cabeceras personalizadas y cuerpo |

**Estructura del `mapa<texto>` devuelto por `http_obtener` y `http_enviar`:**

* `"estado"` — código de estado HTTP en texto (ej. `"200"`, `"201"`, `"404"`).
* `"cuerpo"` — cuerpo decodificado de la respuesta (soporta `Content-Length` y `Transfer-Encoding: chunked`, límite 16 MB).
* `"cabeceras"` — objeto JSON con todas las cabeceras de respuesta en minúsculas (listo para `json_a_mapa(resp["cabeceras"])`).
* `"url_final"` — URL final tras seguir redirecciones (hasta 5 saltos, cada uno validado contra `pide red` para bloquear escapes SSRF y limpiando `Authorization`/`Cookie` al cambiar de origen).

---

## 11. Plantilla rápida todo-en-uno

```lux
pide consola
pide tiempo

estructura Tarea {
    titulo: texto,
    hecha: booleano
}

funcion describir(t: Tarea) -> texto {
    si t.hecha {
        retorna "[OK] " + t.titulo
    }
    retorna "[..] " + t.titulo
}

sea marca = memoria_marca()
sea lista_tareas = [
    Tarea { titulo: "Compilar a WASM", hecha: verdadero },
    Tarea { titulo: "Publicar en crates.io", hecha: verdadero }
]

para tarea en lista_tareas {
    muestra describir(tarea)
}

sea resumen: mapa<texto> = {}
resumen["total"] = a_texto(longitud(lista_tareas))
resumen["timestamp"] = a_texto(ahora_ms())
muestra mapa_a_json(resumen)

memoria_restaurar(marca)
```

---

## Ejemplo integrador

Programa completo que combina capacidades (`pide`), `estructura`, `funcion`, `mapa`, JSON en WASM puro, manejo de errores (`intentar`/`capturar`/`lanzar`), cliente HTTPS y liberación determinística de arena:

```lux
pide consola
pide red "api.github.com:443"

estructura Consulta {
    repo: texto,
    agente: texto,
}

funcion consultar_repo(c: Consulta) -> texto {
    si longitud(c.repo) == 0 {
        lanzar "el repositorio no puede estar vacío"
    }
    sea cabeceras: mapa<texto> = {
        "Accept": "application/vnd.github+json",
        "User-Agent": c.agente
    }
    sea resp = http_enviar("GET", "https://api.github.com/repos/" + c.repo, cabeceras, "")
    si resp["estado"] != "200" {
        lanzar "HTTP " + resp["estado"]
    }
    retorna json_ruta(resp["cuerpo"], "description")
}

sea marca = memoria_marca()

intentar {
    sea q = Consulta { repo: "carc3lt1/lux-lang", agente: "Lux-v1.7" }
    muestra "Descripción: " + consultar_repo(q)
} capturar err {
    muestra "Error controlado: " + err
}

memoria_restaurar(marca)
```