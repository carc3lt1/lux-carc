# Lux (`lux-compiler`)

[![Crates.io](https://img.shields.io/crates/v/lux-compiler.svg)](https://crates.io/crates/lux-compiler)
[![Licencia: MIT](https://img.shields.io/badge/licencia-MIT-blue.svg)](LICENSE)
[![Pruebas](https://img.shields.io/badge/pruebas-79%20en%20verde-brightgreen.svg)](#batería-de-pruebas)

**Lux** es un lenguaje de programación compilado con sintaxis en español escrito en Rust que compila directamente a **WebAssembly (WASM)** con seguridad basada en capacidades (`pide`), SQLite embebido, servidores HTTP/HTTPS/WebSocket nativos, Caja Negra determinista, auto-curación, Hot-Swapping, migración de estado en Enjambre, servidor LSP y ejecutor de pruebas aislado en un solo binario.

---

## Instalación rápida

### Desde crates.io (recomendado)

```bash
cargo install lux-compiler
```

### Binarios precompilados

Descarga el binario para tu plataforma desde la sección de [Releases en GitHub](https://github.com/carc3lt1/lux-lang/releases).

### Desde el código fuente

```bash
git clone https://github.com/carc3lt1/lux-lang.git
cd lux-lang
cargo install --path .
```

Verifica la instalación:

```bash
lux --version
```

---

## Características principales (v2.5.0)

### Núcleo y Runtime WASM (v1.8 – v2.0)
* **Seguridad basada en capacidades (`pide`):** todo programa corre en un sandbox WASM estricto con límites de memoria y combustible (`--max-memoria`, `--max-pasos`). Cada permiso es explícito y granular (`pide consola`, `pide archivos "ruta"`, `pide red "host"`, `pide base_datos "app.db"`, `pide cripto`, `pide estado`, `pide sistema`).
* **Full-Stack sin dependencias externas:** servidor y cliente HTTP/HTTPS, WebSockets, criptografía basada en `ring` (`uuid_v4`, `sha256`, `hmac_sha256`, JWT) y SQLite embebido (`db_abrir`, `db_ejecutar`, `db_consultar`).
* **Caja Negra WASM (`lux grabar` / `lux rebobinar`):** graba ejecuciones reales (incluyendo fallos) en archivos `.luxrec` y permite reproducirlas de forma 100% determinista y offline, incluso deteniéndote paso a paso antes del fallo.
* **Hot-Swapping en caliente (`lux vigilar`):** recarga el código recompilado preservando el estado (`pide estado`) y los sockets activos sin cortar el servicio.
* **Enjambre / State Migration (`lux nodo` / `lux migrar`):** transfiere la memoria WASM y el estado vivo entre nodos remotos con verificación HMAC-SHA256.

### Auto-curación e inmunidad (v2.1 – v2.2)
* **Auto-curación determinista (`lux sanar`):** toma una grabación de Caja Negra (`.luxrec`) con un fallo, aplica o valida un parche candidato y lo somete a un **triple candado de verificación**:
  1. Compilación y verificación de tipos limpia.
  2. Auditoría de capacidades (impide escaladas de privilegios ocultas en el parche).
  3. Reproducción determinista contra el `.luxrec` original para comprobar que el fallo desapareció sin romper la salida esperada.
* **Inmunidad en vivo (`lux vigilar --auto-sanar`):** combina vigilancia Hot-Swap con auto-curación automática; si un servicio falla en caliente, captura la Caja Negra, valida la corrección con los tres candados y aplica el reemplazo sin detener el proceso.

### Suite completa de desarrollo (v2.3 – v2.5)
* **Generador de proyectos (`lux nuevo`):** crea proyectos listos para ejecutar en formato canónico con plantillas `basico`, `api` (SQLite + estado persistente) y `enjambre` (trabajador migrable).
* **Formateador canónico (`lux formatear`):** formateador determinista e idempotente que preserva comentarios e interpolaciones `${...}`, con soporte para `--verificar` (ideal para CI), `--stdout` y `--sangria`.
* **Servidor de Lenguaje integrado (`lux lsp`):** servidor JSON-RPC 2.0 sobre `stdin`/`stdout` (0 dependencias externas) compatible con Neovim, VS Code y Helix:
  * Diagnósticos en tiempo real (`textDocument/publishDiagnostics`) de sintaxis, tipos y permisos `pide`.
  * Formateo directo desde el editor (`textDocument/formatting`).
  * Documentación al pasar el cursor (`textDocument/hover`) y autocompletado (`textDocument/completion`) de palabras clave, capacidades, funciones nativas y símbolos locales.
* **Ejecutor de pruebas aislado (`lux probar`) y aserciones nativas:** descubre archivos `*_prueba.lux`, `*_test.lux` o funciones `funcion prueba_*()` y corre cada prueba en su propia instancia WASM limpia, con `afirmar(...)`, `afirmar_igual(...)`, filtrado (`--filtro`), salida `--json` y grabación automática de fallos en Caja Negra (`--grabar-fallos`).

---

## Ejemplos reales

### 1. API Full-Stack en un solo binario (HTTP + Cripto + SQLite)

```lux
pide consola
pide estado
pide cripto
pide base_datos ":memory:"

sea db = db_abrir(":memory:")
db_ejecutar(db, "CREATE TABLE IF NOT EXISTS eventos (id TEXT, detalle TEXT)", [])

si no estado_existe("arranques") {
    estado_guardar("arranques", "1")
} sino {
    sea n = a_entero(estado_leer("arranques")) + 1
    estado_guardar("arranques", a_texto(n))
}

sea req_id = uuid_v4()
db_ejecutar(db, "INSERT INTO eventos (id, detalle) VALUES (?, ?)", [req_id, "inicio"])
muestra "Servicio listo (arranque #${estado_leer("arranques")}, id=${req_id})"
```

### 2. Caja Negra WASM — Grabar y rebobinar un fallo offline (`ejemplos/v20_caja_negra.lux`)

```bash
# 1. Graba la ejecución real (incluso si el programa falla)
lux grabar --salida fallo.luxrec ejemplos/v20_caja_negra.lux

# 2. Inspecciona la línea de tiempo y reproduce el fallo 100% offline
lux rebobinar fallo.luxrec

# 3. Detente justo antes del evento que provocó el fallo
lux rebobinar --hasta-evento 2 fallo.luxrec
```

### 3. Auto-curación e inmunidad en vivo (`lux sanar` y `lux vigilar --auto-sanar`)

```bash
# Validar y aplicar un parche contra una grabación Caja Negra usando el triple candado
lux sanar fallo.luxrec --fuente app.lux --parche app_parche.lux

# Mantener un servicio vivo con Hot-Swapping e inmunidad automática ante fallos
lux vigilar --auto-sanar app.lux
```

### 4. Hot-Swapping en caliente (`ejemplos/v20_hot_swap.lux`)

```bash
lux vigilar ejemplos/v20_hot_swap.lux
```

Al guardar cambios en el archivo `.lux`, el compilador verifica tipos y permisos, recompila a WASM y transfiere automáticamente el mapa de `pide estado` y los servidores HTTP activos a la nueva instancia.

### 5. State Migration / Enjambre entre nodos (`ejemplos/v20_enjambre.lux`)

```bash
# Nodo receptor (VPS B)
lux nodo --escuchar 0.0.0.0:9000 --secreto mi_clave_compartida

# Nodo origen (VPS A): envía memoria WASM + estado firmado con HMAC-SHA256
lux ejecutar ejemplos/v20_enjambre.lux

# O directamente desde el CLI:
lux migrar ejemplos/v20_enjambre.lux --destino 127.0.0.1:9000 --secreto mi_clave_compartida
```

### 6. Pruebas unitarias aisladas en WASM (`lux probar` + `afirmar` / `afirmar_igual`)

Crea un archivo `aritmetica_prueba.lux`:

```lux
pide estado

funcion sumar(a: entero, b: entero) -> entero {
    retorna a + b
}

funcion prueba_suma_basica() {
    afirmar(sumar(2, 3) == 5, "la suma debe dar 5")
    afirmar_igual(sumar(10, 20), 30)
}

funcion prueba_estado_aislado() {
    // Cada función prueba_* corre en una instancia WASM completamente limpia
    afirmar(no estado_existe("tmp"), "el estado debe iniciar vacío")
    estado_guardar("tmp", "ok")
    afirmar_igual(estado_leer("tmp"), "ok")
}
```

Ejecuta la suite desde el CLI:

```bash
# Ejecutar todas las pruebas descubiertas
lux probar

# Filtrar por nombre, exportar en JSON o grabar fallos en Caja Negra (.luxrec)
lux probar aritmetica_prueba.lux --filtro suma
lux probar --json
lux probar --grabar-fallos
```

### 7. Scaffolding, formateador y LSP (`lux nuevo`, `lux formatear`, `lux lsp`)

```bash
# Crear un proyecto nuevo (plantillas: basico, api, enjambre)
lux nuevo mi_servicio --plantilla api
cd mi_servicio && lux ejecutar main.lux

# Formatear código o verificar formato en CI
lux formatear main.lux
lux formatear --verificar .

# Iniciar el servidor LSP (JSON-RPC sobre stdio)
lux lsp
```

Ejemplo rápido para conectar `lux lsp` en **Neovim** (Lua):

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

### 8. Auditoría de fuentes y binarios WASM

```bash
# Auditar capacidades declaradas y nivel de riesgo de un archivo .lux
lux auditar programa.lux
lux auditar programa.lux --json

# Inspeccionar un módulo .wasm compilado
lux inspeccionar salida.wasm
```

---

## Comandos del CLI

| Comando | Descripción |
| :--- | :--- |
| `lux ejecutar <archivo.lux> [-- args...]` | Compila y ejecuta un programa `.lux` en el sandbox WASM. |
| `lux compilar <archivo.lux> [-o salida.wasm]` | Compila un programa `.lux` a binario WebAssembly. |
| `lux nuevo <nombre> [--plantilla tipo]` | Crea un proyecto nuevo (`basico`, `api`, `enjambre`). |
| `lux formatear [ruta] [--verificar] [--stdout]` | Formatea archivos `.lux` en estilo canónico e idempotente. |
| `lux probar [ruta] [--filtro txt] [--json] [--grabar-fallos]` | Ejecuta pruebas unitarias aisladas en WASM (`funcion prueba_*()`). |
| `lux lsp` | Inicia el servidor de lenguaje LSP (JSON-RPC 2.0 sobre `stdin`/`stdout`). |
| `lux vigilar [--auto-sanar] <archivo.lux>` | Recarga en caliente (Hot-Swap) con inmunidad automática opcional. |
| `lux grabar [--salida fallo.luxrec] <archivo.lux>` | Graba una ejecución real en formato Caja Negra. |
| `lux rebobinar [--hasta-evento N] <archivo.luxrec>` | Reproduce una grabación Caja Negra 100% offline. |
| `lux sanar <archivo.luxrec> [opciones]` | Valida y aplica auto-curación con triple candado de verificación. |
| `lux nodo --escuchar <host:puerto> --secreto <clave>` | Levanta un nodo receptor del Enjambre. |
| `lux migrar <archivo.lux> --destino <host:puerto>` | Migra memoria WASM y estado persistente hacia otro nodo. |
| `lux auditar <archivo.lux> [--json]` | Audita capacidades `pide` y calcula el perfil de riesgo. |
| `lux inspeccionar <archivo.wasm>` | Inspecciona secciones, exportaciones e imports de un binario WASM. |
| `lux web <archivo.lux>` | Genera artefactos listos para ejecución web. |
| `lux --version` | Muestra la versión instalada del compilador. |

### Batería de pruebas

El compilador incluye **79 pruebas automáticas** (unitarias y E2E: parser, verificador, codegen WASM, capacidades, SQLite, Caja Negra, Enjambre, `lux sanar`, Hot-Swap, `lux formatear`, `lux nuevo`, `lux lsp` y `lux probar`):

```bash
cargo test
```

---

## Arquitectura

* **`src/gramatica.pest` y `src/cargador.rs`**: gramática PEG en español y resolución de módulos `importar`.
* **`src/ast.rs` y `src/verificador.rs`**: AST tipado, inferencia/verificación estática y auditoría estricta de permisos `pide`.
* **`src/codegen.rs`**: emisión directa a WebAssembly (`wasm-encoder`), runtime embebido de memoria, cadenas, listas, mapas, estructuras, manejo de errores (`intentar`/`capturar`) y aserciones (`afirmar`/`afirmar_igual`).
* **`src/ejecutor.rs`, `src/bd.rs`, `src/red.rs`, `src/cripto.rs`**: host WASM (`wasmi`) con límites de combustible/memoria, SQLite embebido, red HTTP/HTTPS/WS y primitivas criptográficas `ring`.
* **`src/caja_negra.rs`, `src/sanador.rs` y `src/enjambre.rs`**: grabación/rebobinado determinista, auto-curación con triple candado y migración de estado firmada.
* **`src/formateador.rs`, `src/plantillas.rs`, `src/lsp.rs` y `src/probador.rs`**: herramientas de productividad (formateo canónico, scaffolding, servidor LSP JSON-RPC y runner de pruebas aislado).

---

## Licencia

Distribuido bajo licencia **MIT**. Consulta el archivo `LICENSE` para más detalles.