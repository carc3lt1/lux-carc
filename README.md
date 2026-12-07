<p align="center">
  <img src="https://raw.githubusercontent.com/carc3lt1/lux-lang/main/assets/logo.svg" alt="Lux Logo" width="220" />
</p>

<h1 align="center">Lux</h1>

<p align="center">
  <a href="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml"><img src="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
  <a href="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml"><img src="https://img.shields.io/badge/pruebas-111%20en%20verde-brightgreen.svg" alt="107 pruebas en verde" /></a>
  <a href="https://crates.io/crates/lux-compiler"><img src="https://img.shields.io/crates/v/lux-compiler.svg" alt="Crates.io" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="License: MIT" /></a>
</p>

**Lux** es un lenguaje de programación con sintaxis en español que compila directamente a **WebAssembly (WASM)** nativo con seguridad basada en capacidades explícitas (`pide`).

Cada binario `.wasm` generado por Lux es auditable antes de ejecutarse: si un programa no declara `pide`, se compila como una **caja cerrada pura con 0 imports del sistema operativo** y sus permisos quedan incrustados en la sección personalizada `lux.permisos` (junto con la firma `lux.firma` del compilador).

---

📖 **Referencia del lenguaje:** consulta el [Diccionario completo de sintaxis y funciones nativas (`SINTAXIS.md`)](https://github.com/carc3lt1/lux-lang/blob/main/SINTAXIS.md).

## Instalación rápida

### Desde crates.io (recomendado)

```bash
cargo install lux-compiler
```

### Binarios precompilados

Descarga el binario para tu plataforma desde [Releases en GitHub](https://github.com/carc3lt1/lux-lang/releases).

### Desde el código fuente

```bash
git clone https://github.com/carc3lt1/lux-lang.git
cd lux-lang
cargo build --release
```

---

## Características principales (v3.0.0)

* **Plataforma Edge Autónoma (`v2.6 – v3.0`, 0 dependencias externas nuevas):**
  * **Firewall WASM / eBPF-Light (`v2.6`):** filtrado de conexiones TCP/HTTP en instancias WASM aisladas antes del bucle de aplicación, con baneo temporal automático por IP y métricas en vivo (`ejemplos/v26_firewall.lux`).
  * **Workers HTTP Multi-Núcleo (`v2.7`):** pool concurrente de workers WASM aislados (`http_servir_con`, `http_servir_detener`) con memoria independiente por hilo y drenado limpio (`ejemplos/v27_workers.lux`).
  * **Edge Router L7 con SNI Passthrough y Circuit Breaker (`v2.8`):** enrutamiento programable en WASM, inspección de TLS ClientHello SNI sin descifrar y disyuntor automático ante fallos de *upstream* (`ejemplos/v28_enrutador.lux`).
  * **Edge KV Atómico y Caché HTTP Zero-WASM (`v2.9`):** almacén clave-valor *thread-safe* compartido entre workers con TTL, evicción LRU y operaciones atómicas (`kv_incrementar`, `kv_cas`), más caché HTTP en RAM que responde `GET`/`HEAD` vigentes (`X-Lux-Cache: HIT`) sin despertar `wasmi` (`ejemplos/v29_cache_edge.lux`).
  * **Colas Asíncronas (DLQ), Tareas Cron WASM y Observabilidad (`v3.0`):** colas acotadas con *backpressure*, reintentos exponenciales y *Dead Letter Queue* inspeccionable en JSON (`cola_crear`, `cola_enviar`, `cola_consumir_con`, `cola_dlq_leer`), cron aislado con presupuesto de combustible (`tarea_cada`, `tarea_detener`), exportación nativa **Prometheus** (`metricas_prometheus`, formato `lux_*`) y envío de trazas **OTLP/HTTP JSON** (`traza_otlp_enviar`) (`ejemplos/v30_plataforma_edge.lux`).

* **Seguridad por capacidades (`pide`) y sandbox granular:**
  * `pide consola`, `pide teclado`, `pide tiempo`, `pide cripto`, `pide estado`
  * `pide archivos "./datos"` — restringe acceso a rutas autorizadas con protección anti *path-traversal* y validación de *symlinks*.
  * `pide sistema "git"` — lista blanca por comando (bloquea `ejecutar_shell` cuando el permiso está restringido).
  * `pide red "api.github.com:443"` — restringe conexiones salientes, redirecciones HTTP y puertos de escucha por `host:puerto`.
  * `pide base_datos "app.db"` (o `":memory:"`) — SQLite embebido nativo con consultas preparadas (`db_abrir`, `db_ejecutar`, `db_consultar`, `db_cerrar`).
* **TLS 1.2/1.3 nativo sin OpenSSL (`rustls` + `ring` + `webpki-roots`):**
  * **Cliente y servidor TLS (`tls_conectar`, `tls_escuchar`, `tls_aceptar`):** terminación TLS nativa con certificados raíz embebidos en el binario estático y doble candado de capacidades (`pide red` para el puerto y `pide archivos` para los archivos PEM). Compatible directamente con `tcp_leer`, `tcp_escribir`, `tcp_timeout`, `tcp_cerrar`, `tcp_puente` y `ws_puente_tcp`.
  * **WebSockets `ws://` y `wss://` (RFC 6455):** cliente y servidor integrados (`ws_escuchar`, `ws_puerto`, `ws_aceptar`, `ws_conectar`, `ws_enviar`, `ws_recibir`, `ws_enviar_bytes`, `ws_recibir_bytes`, `ws_cerrar`), con soporte nativo para `wss://` y *timeouts* en *handshake* (5 s) y lectura/escritura (30 s / 15 s).
* **HTTP/HTTPS cliente y servidor nativo (`pide red`) + Criptografía (`pide cripto`):**
  * Cliente `http_obtener(url)` y `http_enviar(metodo, url, cabeceras, cuerpo)` devolviendo un `mapa<texto>` con `"estado"`, `"cuerpo"`, `"cabeceras"` (JSON) y `"url_final"`, con soporte REST completo, `Transfer-Encoding: chunked`, hasta 5 redirecciones validadas contra `pide red` (protección anti-SSRF) y limpieza automática de `Authorization` y `Cookie` al cambiar de origen.
  * Primitivas de servidor HTTP (`http_servidor`, `http_aceptar`, `http_responder`) preservadas durante recargas en caliente, más criptografía nativa sobre `ring` (`uuid_v4`, `sha256`, `hmac_sha256`, firma y verificación de tokens).
* **Sockets TCP crudos y puentes concurrentes 24/7 (`pide red`):** primitivas de bajo nivel (`tcp_escuchar`, `tcp_puerto`, `tcp_aceptar`, `tcp_conectar`, `tcp_leer`, `tcp_escribir`, `tcp_timeout`, `tcp_cerrar`) y reenvío bidireccional en el host Rust (`tcp_puente`, `ws_puente_tcp`) para túneles HTTP-101, TLS y proxies WebSocket sin copias por WASM (hasta 512 puentes simultáneos y recarga automática de combustible en `tcp_aceptar`, `ws_aceptar` y `tls_aceptar`).
* **Caja Negra WASM, Hot-Swapping y Enjambre (v2.0):**
  * **Caja Negra determinista (`lux grabar` / `lux rebobinar`):** captura ejecuciones reales (incluso fallos) en un archivo `.luxrec` para inspeccionarlas y reproducirlas 100% offline, paso a paso (`--hasta-evento`).
  * **Hot-Swapping en caliente (`lux vigilar`):** recompila y reemplaza el binario WASM al guardar, preservando el estado en memoria del host (`pide estado`: `estado_guardar`, `estado_leer`, `estado_existe`, `estado_borrar`) y los sockets activos.
  * **Enjambre / State Migration (`lux nodo` / `lux migrar` / `enjambre_migrar`):** transfiere el módulo WASM y el estado persistente vivo entre nodos remotos con firma HMAC-SHA256.
* **Auto-curación e inmunidad en vivo (v2.1 – v2.2):**
  * **Auto-curación determinista (`lux sanar`):** evalúa parches contra una grabación `.luxrec` con un **triple candado de verificación**: compilación y tipado limpios, auditoría de capacidades (bloquea escaladas de privilegios ocultas) y reproducción determinista de la Caja Negra para verificar que el fallo desapareció.
  * **Inmunidad en vivo (`lux vigilar --auto-sanar`):** combina vigilancia Hot-Swap con auto-curación automática ante fallos en caliente.
* **Ecosistema de desarrollo integrado (v2.3 – v2.5, 0 dependencias externas):**
  * **Scaffolding (`lux nuevo`):** genera proyectos listos en formato canónico con plantillas `basico`, `api` (SQLite + `pide estado`) y `enjambre`.
  * **Formateador canónico (`lux formatear`):** determinista e idempotente, respeta comentarios e interpolaciones `${...}`, con modos `--verificar` (CI), `--stdout` y `--sangria`.
  * **Servidor LSP integrado (`lux lsp`):** JSON-RPC 2.0 sobre `stdin`/`stdout` para Neovim, VS Code y Helix con diagnósticos en tiempo real (`publishDiagnostics`), formateo (`formatting`), documentación (`hover`) y autocompletado (`completion`).
  * **Pruebas unitarias aisladas (`lux probar`) y aserciones nativas:** descubre `*_prueba.lux`, `*_test.lux` o funciones `funcion prueba_*()` y corre cada prueba en su propia instancia WASM limpia con `afirmar(...)`, `afirmar_igual(...)`, `--filtro`, `--json` y `--grabar-fallos` (genera `.luxrec` automático al fallar).
* **Runtime WebAssembly puro (0 imports del SO):**
  * **JSON nativo:** `json_a_mapa`, `json_a_lista`, `json_ruta` (navegación por rutas como `"usuario.roles.0"`), `mapa_a_json`, `lista_a_json`.
  * **Batería de texto UTF-8 e interpolación:** `"Hola ${nombre}"`, `contiene_texto`, `empieza_con`, `termina_con`, `recortar`, `a_mayusculas`, `a_minusculas`, `subcadena`, `reemplazar`, `dividir`, `unir`.
  * **Mapas $O(1)$:** `mapa<T>` implementado como tabla hash **FNV-1a** con sondeo lineal, *tombstones* y *rehash* automático.
  * **Arena de memoria determinística:** `memoria_marca()`, `memoria_usada()` y `memoria_restaurar(marca)` para reciclar memoria temporal en servidores y bucles largos con 0 fugas de RAM y sin GC.
* **Sistema de tipos y control completo:** `entero`, `decimal`, `booleano`, `texto`, `bytes`, `lista<T>`, `mapa<T>`, `estructura`, `coincidir` (*pattern matching*), `importar` multiarchivo, operadores de bits y manejo de excepciones (`intentar / capturar / lanzar`) conectado tanto al runtime WASM como a errores del host.
* **Ejecución en cualquier lugar:** motor integrado sobre `wasmi`, generación de binarios `.wasm` estándar y exportación a HTML autocontenido (`lux web`).

---

## Ejemplos reales

### 1. Cliente HTTPS nativo con sandbox estricto (`ejemplos/v17_cliente_https.lux`)

```lux
pide consola
pide red "api.github.com:443"

sea cabeceras: mapa<texto> = {
    "Accept": "application/vnd.github+json",
    "User-Agent": "Lux-v2.5"
}

sea resp = http_enviar("GET", "https://api.github.com/repos/carc3lt1/lux-lang", cabeceras, "")
muestra "Estado HTTP : " + resp["estado"]
muestra "Repositorio : " + json_ruta(resp["cuerpo"], "full_name")
muestra "Descripción : " + json_ruta(resp["cuerpo"], "description")
muestra "Estrellas   : " + json_ruta(resp["cuerpo"], "stargazers_count")
```

### 2. Servidor WebSocket con JSON y Arena de memoria

Probado en producción comunicando un cliente Lux en **Android (Termux / ARM64)** con un servidor Lux en **Debian (VPS / x86_64)** (consulta también `ejemplos/v17_tunel_tls.lux` para terminación TLS nativa):

```lux
pide consola
pide red "127.0.0.1:8080"

sea srv = ws_escuchar("127.0.0.1:8080")
muestra "Servidor Lux v2.5 [CARC3LT] escuchando en ws://127.0.0.1:" + ws_puerto(srv)

mientras verdadero {
    sea marca_srv = memoria_marca()
    intentar {
        sea cli = ws_aceptar(srv)
        muestra "Cliente conectado (id=" + cli + ")"

        sea activo = verdadero
        mientras activo {
            sea marca = memoria_marca()
            intentar {
                sea msg = recortar(ws_recibir(cli))
                sea resp: mapa<texto> = {}
                resp["eco"] = a_mayusculas(msg)
                resp["servidor"] = "Lux v2.5"
                resp["firma"] = "CARC3LT"
                ws_enviar(cli, mapa_a_json(resp))
            } capturar err {
                muestra "Cliente desconectado: " + err
                activo = falso
            }
            memoria_restaurar(marca)
        }
        ws_cerrar(cli)
    } capturar err_srv {
        muestra "Conexión rechazada o expirada: " + err_srv
    }
    memoria_restaurar(marca_srv)
}
```

### 3. Caja Negra WASM, Auto-curación e Inmunidad en vivo

```bash
# 1. Graba la ejecución real (incluso si el programa falla)
lux grabar --salida fallo.luxrec ejemplos/v20_caja_negra.lux

# 2. Inspecciona y reproduce el fallo 100% offline (o detente antes del fallo)
lux rebobinar fallo.luxrec
lux rebobinar --hasta-evento 2 fallo.luxrec

# 3. Auto-curación con triple candado (tipado + capacidades + replay determinista)
lux sanar fallo.luxrec --fuente app.lux --parche app_parche.lux

# 4. Hot-Swapping con inmunidad automática en vivo
lux vigilar --auto-sanar app.lux
```

### 4. State Migration / Enjambre entre nodos (`ejemplos/v20_enjambre.lux`)

```bash
# Nodo receptor (VPS B)
lux nodo --escuchar 0.0.0.0:9000 --secreto mi_clave_compartida

# Nodo origen (VPS A): envía memoria WASM + estado firmado con HMAC-SHA256
lux ejecutar ejemplos/v20_enjambre.lux

# O directamente desde el CLI:
lux migrar ejemplos/v20_enjambre.lux --destino 127.0.0.1:9000 --secreto mi_clave_compartida
```

### 5. Pruebas unitarias aisladas en WASM (`lux probar` + `afirmar` / `afirmar_igual`)

```lux
pide estado

funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}

funcion prueba_suma() {
    afirmar(sumar(2, 3) == 5, "la suma debe dar 5")
    afirmar_igual(sumar(10, 20), 30)
}

funcion prueba_estado_aislado() {
    // Cada función prueba_*() corre en una instancia WASM independiente
    afirmar(no estado_existe("clave"), "el estado debe arrancar vacío")
    estado_guardar("clave", "ok")
    afirmar_igual(estado_leer("clave"), "ok")
}
```

```bash
lux probar
lux probar calc_prueba.lux --filtro suma
lux probar --json --grabar-fallos
```

### 6. Proyectos, formateo y servidor LSP (`lux nuevo`, `lux formatear`, `lux lsp`)

```bash
# Crear proyecto nuevo (plantillas: basico, api, enjambre)
lux nuevo mi_api --plantilla api
cd mi_api && lux ejecutar main.lux

# Formateo canónico y verificación en CI
lux formatear main.lux
lux formatear --verificar .

# Servidor LSP sobre stdio (Neovim / VS Code / Helix)
lux lsp
```

Configuración mínima para **Neovim** (Lua):

```lua
vim.api.nvim_create_autocmd("FileType", {
  pattern = "lux",
  callback = function()
    vim.lsp.start({
      name = "lux-lsp",
      cmd = { "lux", "lsp" },
      root_dir = vim.fs.dirname(vim.fs.find({ ".git", "main.lux" }, { upward = true })[1]),
    })
  end,
})
```

### 7. Auditoría de fuentes y binarios WASM

```bash
lux auditar ejemplos/v17_cliente_https.lux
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

### 8. Plataforma Edge Autónoma y Observabilidad (`ejemplos/v30_plataforma_edge.lux`)

Combina workers multi-núcleo, caché HTTP Zero-WASM, colas asíncronas con DLQ, tareas Cron y métricas Prometheus en un único archivo:

```bash
lux ejecutar ejemplos/v30_plataforma_edge.lux
curl -X POST -d '{"evento":"compra","monto":45}' http://127.0.0.1:8080/evento
curl http://127.0.0.1:8080/metrics
```

**Rendimiento medido (`--release`, 4 workers, 12 clientes concurrentes sin *Keep-Alive* en ARM64):**

| Escenario | Rendimiento | Latencia p50 | Latencia p95 |
| :--- | :---: | :---: | :---: |
| WASM + Edge KV (`GET /miss`) | 654 req/s | 17.39 ms | 24.83 ms |
| Caché HTTP Zero-WASM (`GET /hit`) | 847 req/s (**1.30x**) | 13.02 ms | 23.18 ms |
| Encolado HTTP → Cola (`POST /cola`) | 1,111 req/s | 10.31 ms | 14.83 ms |
| Drenado 400 mensajes (4 consumidores WASM) | ~1,096 msg/s | — | 365 ms total |

---

## Comandos del CLI

| Comando | Descripción |
| :--- | :--- |
| `lux ejecutar <archivo.lux\|.wasm> [args...]` | Compila (si es `.lux`) y ejecuta directo con el motor WASM integrado |
| `lux compilar <archivo.lux> [salida.wasm]` | Compila a WebAssembly nativo |
| `lux nuevo <nombre> [--plantilla tipo]` | Crea un proyecto nuevo (`basico`, `api`, `enjambre`) en formato canónico |
| `lux formatear [ruta] [--verificar] [--stdout]` | Formatea código `.lux` de forma determinista e idempotente |
| `lux probar [ruta] [--filtro txt] [--json] [--grabar-fallos]` | Ejecuta pruebas en sandbox y funciones `prueba_*()` aisladas en WASM |
| `lux lsp` | Inicia el servidor de lenguaje LSP (JSON-RPC 2.0 sobre `stdin`/`stdout`) |
| `lux vigilar [--auto-sanar] <archivo.lux>` | Recarga en caliente (Hot-Swap) con inmunidad automática opcional |
| `lux grabar [--salida fallo.luxrec] <archivo.lux>` | Graba una ejecución real en formato Caja Negra |
| `lux rebobinar [--hasta-evento N] <archivo.luxrec>` | Reproduce y depura una Caja Negra 100% offline |
| `lux sanar <archivo.luxrec> [opciones]` | Valida y aplica auto-curación con triple candado de verificación |
| `lux nodo --escuchar <host:puerto> --secreto <clave>` | Inicia un nodo receptor de migraciones en Enjambre |
| `lux migrar <archivo.lux> --destino <host:puerto>` | Migra módulo WASM y estado persistente firmado con HMAC-SHA256 |
| `lux auditar <archivo.lux> [--json]` | Evalúa nivel de riesgo, permisos `pide` y advertencias antes de ejecutar |
| `lux web <archivo.lux>` | Compila y genera un `index.html` autocontenido para navegador |
| `lux inspeccionar <archivo.wasm>` | Audita firma, permisos `lux.permisos`, imports reales y exports |
| `lux ayuda` | Muestra la ayuda del compilador |

### Ejecutar la batería de pruebas

El compilador incluye **111 pruebas automáticas** que cubren tipos, sandbox granular, JSON/texto en WASM puro, tabla hash, arena de memoria, WebSocket/WSS, TLS 1.2/1.3, cliente HTTP/HTTPS anti-SSRF, SQLite embebido, Caja Negra, Hot-Swap, Enjambre, auto-curación (`lux sanar`), `lux formatear`, `lux nuevo`, `lux lsp`, `lux probar`, Firewall WASM (`v2.6`), Workers Multi-Núcleo (`v2.7`), Edge Router con SNI y Circuit Breaker (`v2.8`), Edge KV/Caché Zero-WASM (`v2.9`) y Colas con DLQ, Cron WASM y Prometheus/OTLP (`v3.0`):

```bash
cargo test
```

---

## Arquitectura

* **Parser y cargador:** gramática formal en `pest` y resolución de módulos (`src/lux.pest`, `src/parser.rs`, `src/cargador.rs`).
* **Verificador estático:** chequeo de tipos, ámbitos y capacidades (`src/verificador.rs`).
* **Generador WASM:** emisión directa de bytecode WebAssembly con `wasm-encoder`, runtime embebido y aserciones (`src/codegen.rs`, `src/runtime*.rs`).
* **Motor de ejecución, red y datos:** host seguro sobre `wasmi`, SQLite embebido y capa de red nativa sobre `rustls` (`ring` + `webpki-roots`) para TCP, TLS 1.2/1.3, WebSockets `ws://`/`wss://` y HTTP/HTTPS (`src/ejecutor.rs`, `src/red.rs`, `src/bd.rs`).
* **Resiliencia y distribución:** Caja Negra determinista, auto-curación con triple candado y migración de estado en Enjambre (`src/caja_negra.rs`, `src/sanador.rs`, `src/enjambre.rs`).
* **Plataforma Edge Autónoma (`v2.6 – v3.0`):** Firewall WASM (`src/firewall.rs`), pool de workers multi-núcleo (`src/workers.rs`), Edge Router L7/SNI con Circuit Breaker (`src/enrutador.rs`), Edge KV atómico y caché HTTP Zero-WASM (`src/cache.rs`), colas asíncronas con DLQ y tareas Cron (`src/colas.rs`) y observabilidad Prometheus/OTLP (`src/observabilidad.rs`).
* **Herramientas de desarrollo:** formateador canónico, generador de proyectos, servidor LSP JSON-RPC y ejecutor de pruebas aislado (`src/formateador.rs`, `src/plantillas.rs`, `src/lsp.rs`, `src/probador.rs`).

## Licencia

MIT — creado por **CARC3LT**.