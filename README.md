<p align="center">
  <img src="https://raw.githubusercontent.com/carc3lt1/lux-lang/main/assets/logo.svg" alt="Lux Logo" width="220" />
</p>

<h1 align="center">Lux</h1>

<p align="center">
  <a href="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml"><img src="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://crates.io/crates/lux-compiler"><img src="https://img.shields.io/crates/v/lux-compiler.svg" alt="Crates.io" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT" /></a>
</p>

**Lux** es un lenguaje de programación con sintaxis en español que compila directamente a **WebAssembly (WASM)** nativo con seguridad basada en capacidades explícitas (`pide`), persistencia SQLite embebida y herramientas de producción sin dependencias externas (**Caja Negra WASM**, **Hot-Swapping en caliente** y **State Migration / Enjambre**).

Cada binario `.wasm` generado por Lux es auditable antes de ejecutarse: si un programa no declara `pide`, se compila como una **caja cerrada pura con 0 imports del sistema operativo** y sus permisos quedan incrustados en la sección personalizada `lux.permisos` (junto con la firma `lux.firma` del compilador).

---

📖 **Referencia del lenguaje:** consulta el [Diccionario completo de sintaxis y funciones nativas (`SINTAXIS.md`)](https://github.com/carc3lt1/lux-lang/blob/main/SINTAXIS.md).

## Instalación rápida

### Desde crates.io (recomendado)

```bash
cargo install lux-compiler
```

### Binarios precompilados

Descarga el binario estático para Linux (`x86_64` / `aarch64`), macOS (`x86_64` / `aarch64`) o Windows (`x86_64`) desde la página de [GitHub Releases](https://github.com/carc3lt1/lux-lang/releases/latest) (incluye `SHA256SUMS.txt`).

### Desde el código fuente

```bash
git clone https://github.com/carc3lt1/lux-lang.git
cd lux-lang
cargo build --release
```

---

## Características principales (v2.0.0)

* **Seguridad por capacidades (`pide`) y sandbox granular:**
  * `pide consola`, `pide teclado`, `pide tiempo`, `pide cripto`, `pide estado`
  * `pide archivos "./datos"` — acceso restringido por ruta con protección anti *path-traversal* y validación de *symlinks*.
  * `pide sistema "git"` — lista blanca por comando (bloquea `ejecutar_shell` cuando está restringido).
  * `pide entorno "API_KEY"` — lectura restringida de variables de entorno.
  * `pide red "api.github.com:443"` — lista blanca `host:puerto` para conexiones salientes, redirecciones HTTP, servidores y migración de nodos.
  * `pide base_datos "./app.db"` o `pide base_datos ":memory:"` — acceso granular a bases de datos SQLite.
* **Caja Negra WASM — Time-Travel Debugging (`lux grabar` / `lux rebobinar`):**
  * Graba en formato binario `.luxrec` el módulo `.wasm`, cada interacción no determinista en la frontera del host (`http_*`, `db_*`, `uuid_v4`, `ahora_ms`, `aleatorio_bytes`) y snapshots de memoria lineal verificados con **SHA-256**.
  * Reproduce fallos de producción **100% offline y deterministas**, o detiene la ejecución antes del fallo con `--hasta N`.
* **Hot-Swapping en caliente (`lux vigilar` + `pide estado`):**
  * Recompila y recarga servidores `.lux` en ejecución sin cerrar sockets HTTP/WebSocket activos ni conexiones SQLite.
  * Conserva sesiones, contadores y JWTs en el host mediante `estado_guardar`, `estado_leer`, `estado_existe`, `estado_borrar` y `recarga_pendiente()`, con **rollback automático** si el nuevo código contiene errores de compilación.
* **State Migration / Enjambre (`lux nodo`, `lux migrar`, `enjambre_migrar`):**
  * Empaqueta memoria lineal WASM (con verificación SHA-256), estado persistente y binario `.wasm` en un protocolo binario firmado con **HMAC-SHA256 (`ring`)** para migrar instancias vivas entre nodos sin apagar el servidor origen.
* **Persistencia nativa con SQLite embebido (`pide base_datos`):**
  * Cero dependencias externas (`rusqlite` compilado estáticamente), modo WAL, `foreign_keys = ON` y consultas parametrizadas (`?`) anti-SQL Injection: `db_abrir`, `db_ejecutar`, `db_consultar`, `db_consultar_uno`, `db_ultimo_id`, `db_cerrar`.
  * Transacciones ACID explícitas: `db_iniciar`, `db_confirmar` y `db_revertir`.
* **Criptografía nativa (`pide cripto`, basada en `ring`):**
  * `sha256`, `sha256_bytes`, `hmac_sha256`, `hmac_sha256_bytes`, `pbkdf2_sha256`, `aleatorio_bytes`, `uuid_v4`, `comparar_constante`, `base64_codificar/decodificar`, `base64url_codificar/decodificar` y `hex_codificar/decodificar`.
* **Stack de red completo con TLS 1.2/1.3 nativo (`rustls` + `ring` + `webpki-roots`):**
  * **Servidor HTTP/HTTPS nativo:** `http_escuchar`, `https_escuchar`, `http_puerto`, `http_aceptar`, `http_responder`, `http_cerrar`.
  * **Cliente HTTP/HTTPS:** `http_obtener` y `http_enviar` con soporte REST, `chunked`, redirecciones validadas (anti-SSRF) y limpieza de credenciales entre orígenes.
  * **WebSockets `ws://` y `wss://` (RFC 6455):** cliente y servidor integrados.
  * **TCP/TLS crudos y puentes 24/7:** `tcp_*`, `tls_*`, `tcp_puente` y `ws_puente_tcp` sin copias por WASM.
* **Ergonomía y runtime WebAssembly puro (0 imports del SO):**
  * Interpolación de cadenas (`"Hola ${usuario}"`), `coincidir` (*pattern matching*), `intentar / capturar / lanzar`, `importar` multiarchivo y estructuras.
  * JSON nativo (`json_a_mapa`, `json_a_lista`, `json_ruta`, `mapa_a_json`, `lista_a_json`), batería UTF-8, mapas $O(1)$ (FNV-1a) y arena determinística (`memoria_marca`, `memoria_usada`, `memoria_restaurar`).

---

## Ejemplos reales

### 1. API Full-Stack en un solo binario (HTTP + JWT + SQLite)

Consulta `ejemplos/v19_api_fullstack.lux` para el flujo completo de registro, login JWT HS256 y consultas SQLite parametrizadas:

```lux
pide consola
pide red "127.0.0.1:8080"
pide cripto
pide base_datos ":memory:"

sea db = db_abrir(":memory:")
db_ejecutar(db, "CREATE TABLE notas (id INTEGER PRIMARY KEY AUTOINCREMENT, texto TEXT)", [])

sea srv = http_escuchar("127.0.0.1:8080")
muestra "API escuchando en http://127.0.0.1:${http_puerto(srv)}"
```

### 2. Caja Negra WASM — Grabar y rebobinar un fallo offline (`ejemplos/v20_caja_negra.lux`)

```bash
# 1. Graba la ejecución real (incluso si el programa falla)
lux grabar --salida fallo.luxrec ejemplos/v20_caja_negra.lux

# 2. Inspecciona la línea de tiempo y reproduce el fallo 100% offline
lux rebobinar fallo.luxrec --reproducir

# 3. Detente justo antes de la petición que provocó el fallo
lux rebobinar fallo.luxrec --hasta 5
```

### 3. Hot-Swapping en caliente (`ejemplos/v20_hot_swap.lux`)

```bash
lux vigilar ejemplos/v20_hot_swap.lux
```

Al guardar cambios en el archivo `.lux`, Lux recompila en segundo plano (haciendo rollback automático si hay errores) y transfiere el puerto, las conexiones activas, SQLite y las claves de `pide estado` a la nueva instancia WASM.

### 4. State Migration / Enjambre entre nodos (`ejemplos/v20_enjambre.lux`)

```bash
# Nodo receptor (VPS B)
lux nodo 127.0.0.1:9443 --clave mi-secreto-cluster

# Nodo origen (VPS A): envía memoria WASM + estado firmado con HMAC-SHA256
lux ejecutar ejemplos/v20_enjambre.lux

# O directamente desde el CLI:
lux migrar ejemplos/v20_enjambre.lux 127.0.0.1:9443 --clave mi-secreto-cluster
```

### 5. Auditoría de fuentes y binarios WASM

```bash
lux auditar ejemplos/v19_api_fullstack.lux
lux compilar ejemplos/puro.lux puro.wasm
lux inspeccionar puro.wasm
```

```text
=== Auditoría de seguridad WASM: puro.wasm ===
Tamaño: 19907 bytes
Firma del compilador: CARC3LT
Metadatos lux.permisos: ninguno (caja cerrada pura)
Imports reales del SO: NINGUNO (100% caja cerrada)
Exports (4):
  - memory (memoria)
  - _start (funcion)
  - fibonacci (funcion)
  - factorial (funcion)
```

---

## Comandos del CLI

| Comando | Descripción |
| :--- | :--- |
| `lux ejecutar [--max-memoria MB] [--max-pasos N] <archivo.lux\|.wasm> [args...]` | Ejecuta en sandbox WASM con límites de RAM y combustible |
| `lux vigilar <archivo.lux> [args...]` | Hot-Swapping en caliente preservando sockets, SQLite y estado |
| `lux grabar [--salida f.luxrec] <archivo.lux\|.wasm>` | Ejecuta grabando eventos del host y snapshots WASM (Caja Negra) |
| `lux rebobinar <archivo.luxrec> [--reproducir] [--hasta N]` | Inspecciona la línea de tiempo o reproduce la ejecución offline |
| `lux nodo <ip:puerto> --clave <secreto>` | Inicia un nodo receptor de Enjambre autenticado con HMAC-SHA256 |
| `lux migrar <archivo.lux\|.wasm> <ip:puerto> --clave <secreto>` | Envía un programa y su estado firmado a un nodo remoto |
| `lux auditar <archivo.lux> [--json]` | Evalúa nivel de riesgo, permisos `pide` y advertencias sin ejecutar |
| `lux probar [ruta] [--json]` | Ejecuta archivos `test_*.lux` / `prueba_*.lux` en sandbox |
| `lux compilar <archivo.lux> [salida.wasm]` | Compila a WebAssembly nativo |
| `lux web <archivo.lux>` | Compila y genera un `index.html` autocontenido para navegador |
| `lux inspeccionar <archivo.wasm>` | Audita firma, permisos `lux.permisos`, imports reales y exports |
| `lux --version` | Muestra la versión instalada |
| `lux ayuda` | Muestra la ayuda del compilador |

### Batería de pruebas

El compilador incluye **69 pruebas automáticas** que cubren tipos, sandbox granular, JSON/texto en WASM puro, tabla hash, arena de memoria, criptografía, SQLite ACID, HTTP/HTTPS, WebSockets/WSS, TLS, Caja Negra WASM, Hot-Swapping y Enjambre:

```bash
cargo test
```

---

## Arquitectura

* **Parser:** gramática formal en `pest` (`src/lux.pest` y `src/parser.rs`).
* **Verificador estático:** chequeo de tipos, ámbitos y capacidades (`src/verificador.rs`).
* **Generador WASM:** emisión directa de bytecode WebAssembly con `wasm-encoder` (`src/codegen.rs`, `src/runtime*.rs`).
* **Motor de ejecución, red, cripto y BD:** host seguro sobre `wasmi`, red nativa con `rustls`/`ring`, criptografía y SQLite embebido (`src/ejecutor.rs`, `src/red.rs`, `src/cripto.rs`, `src/bd.rs`).
* **Diagnóstico y ciclo de vida v2.0:** motor de snapshots/replay determinista y protocolo de migración firmado (`src/caja_negra.rs`, `src/enjambre.rs`).

## Licencia

MIT — creado por **CARC3LT**.