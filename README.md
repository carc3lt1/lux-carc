<p align="center">
  <img src="https://raw.githubusercontent.com/carc3lt1/lux-lang/main/assets/logo.svg" alt="Lux Logo" width="220" />
</p>

<h1 align="center">Lux</h1>

<p align="center">
  <a href="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml"><img src="https://github.com/carc3lt1/lux-lang/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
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

### Desde el código fuente

```bash
git clone https://github.com/carc3lt1/lux-lang.git
cd lux-lang
cargo build --release
```

---

## Características principales

* **Seguridad por capacidades (`pide`) y sandbox granular:**
  * `pide consola`, `pide teclado`, `pide tiempo`
  * `pide archivos "./datos"` — restringe acceso a rutas autorizadas con protección anti *path-traversal* y validación de *symlinks*.
  * `pide sistema "git"` — lista blanca por comando (bloquea `ejecutar_shell` cuando el permiso está restringido).
  * `pide red "127.0.0.1:8080"` — restringe conexiones y puertos de escucha por `host:puerto`.
* **WebSockets RFC 6455 en Rust puro (`pide red`):** cliente y servidor integrados sobre `std::net` sin crates de red externas ni OpenSSL (`ws_escuchar`, `ws_puerto`, `ws_aceptar`, `ws_conectar`, `ws_enviar`, `ws_recibir`, `ws_enviar_bytes`, `ws_recibir_bytes`, `ws_cerrar`), con *timeouts* integrados en *handshake* (5 s) y lectura/escritura (30 s / 15 s) contra conexiones silenciosas.
* **Sockets TCP crudos y puentes concurrentes 24/7 (`pide red`):** primitivas de bajo nivel (`tcp_escuchar`, `tcp_puerto`, `tcp_aceptar`, `tcp_conectar`, `tcp_leer`, `tcp_escribir`, `tcp_timeout`, `tcp_cerrar`) y reenvío bidireccional en el host Rust (`tcp_puente`, `ws_puente_tcp`) para túneles HTTP-101 y proxies WebSocket RFC 6455 sin copias por WASM (hasta 512 puentes simultáneos y recarga automática de combustible en `tcp_aceptar` / `ws_aceptar`).
* **Runtime WebAssembly puro (0 imports del SO):**
  * **JSON nativo:** `json_a_mapa`, `json_a_lista`, `json_ruta` (navegación por rutas como `"usuario.roles.0"`), `mapa_a_json`, `lista_a_json`.
  * **Batería de texto UTF-8:** `contiene_texto`, `empieza_con`, `termina_con`, `recortar`, `a_mayusculas`, `a_minusculas`, `subcadena`, `reemplazar`, `dividir`, `unir`.
  * **Mapas $O(1)$:** `mapa<T>` implementado como tabla hash **FNV-1a** con sondeo lineal, *tombstones* y *rehash* automático.
  * **Arena de memoria determinística:** `memoria_marca()`, `memoria_usada()` y `memoria_restaurar(marca)` para reciclar memoria temporal en servidores y bucles largos con 0 fugas de RAM y sin GC.
* **Sistema de tipos y control completo:** `entero`, `decimal`, `booleano`, `texto`, `bytes`, `lista<T>`, `mapa<T>`, `estructura`, `importar` multiarchivo, operadores de bits y manejo de excepciones (`intentar / capturar / lanzar`) conectado tanto al runtime WASM como a errores del host.
* **Ejecución en cualquier lugar:** motor integrado sobre `wasmi`, generación de binarios `.wasm` estándar y exportación a HTML autocontenido (`lux web`).

---

## Ejemplo real: Servidor WebSocket con JSON y Arena de memoria

Probado en producción comunicando un cliente Lux en **Android (Termux / ARM64)** con un servidor Lux en **Debian (VPS / x86_64)**:

```lux
pide consola
pide red "127.0.0.1:8080"

sea srv = ws_escuchar("127.0.0.1:8080")
muestra "Servidor Lux v1.6 [CARC3LT] escuchando en ws://127.0.0.1:" + ws_puerto(srv)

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
                resp["servidor"] = "Lux v1.5"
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

### Auditoría de binarios WASM

```bash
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
| `lux ejecutar <archivo.lux\|.wasm> [args...]` | Compila (si es `.lux`) y ejecuta directo con el motor WASM integrado |
| `lux compilar <archivo.lux> [salida.wasm]` | Compila a WebAssembly nativo |
| `lux web <archivo.lux>` | Compila y genera un `index.html` autocontenido para navegador |
| `lux inspeccionar <archivo.wasm>` | Audita firma, permisos `lux.permisos`, imports reales y exports |
| `lux ayuda` | Muestra la ayuda del compilador |

### Ejecutar la batería de pruebas

El compilador incluye **35 pruebas automáticas** que cubren tipos, sandbox granular, JSON/texto en WASM puro, tabla hash, arena de memoria y comunicación WebSocket cliente-servidor:

```bash
cargo test
```

---

## Arquitectura

* **Parser:** gramática formal en `pest` (`src/lux.pest` y `src/parser.rs`).
* **Verificador estático:** chequeo de tipos, ámbitos y capacidades (`src/verificador.rs`).
* **Generador WASM:** emisión directa de bytecode WebAssembly con `wasm-encoder` (`src/codegen.rs`, `src/runtime*.rs`).
* **Motor de ejecución y red:** host seguro sobre `wasmi` y capa WebSocket RFC 6455 en Rust puro (`src/ejecutor.rs`, `src/red.rs`).

## Licencia

MIT — creado por **CARC3LT**.