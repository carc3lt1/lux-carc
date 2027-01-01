## [5.7.0] - 2027-01-01

### Añadido
- `pide` agrupado en una sola línea (ej. `pide consola, teclado, cripto`).
- `muestra` con múltiples argumentos sin concatenación manual con `a_texto(...)`.
- `leer("mensaje")`, `leer_entero("mensaje")` y `leer_decimal("mensaje")` con prompt opcional.
- Operador tubería `|>` para encadenar transformaciones de izquierda a derecha.
- Sugerencias amigables en errores del verificador para nombres comunes (`leer_linea`, `len`, `imprimir`, `print`, `int`, `str`, `trim`, etc.).
- Compilador embebido actualizado a Lux `v5.7.0`.

## [5.6.0] - 2026-12-28

### Paridad completa en motor Cranelift (179/179 hostcalls)
- **100 % de paridad `wasmi` ↔ Cranelift (`--turbo` JIT y `--aot` `LXZ1`):** soporte completo para `pide base_datos` (SQLite), `pide red` (62 hostcalls HTTP/HTTPS/TCP/TLS/WS/MQTT/Edge), `pide estado` (18 hostcalls KV/colas/DLQ/Prometheus/enjambre), `pide kernel` (24 hostcalls microkernel/IPC/memoria compartida), `pide luxnet` (17 hostcalls LXP/1 y salas), `pide puente` (7), `pide docker` (5) y `pide cronos` (4).
- **Ayuda CLI sincronizada:** `lux --help` documenta `--turbo`, `--zstd`, `--aot`, `--nivel <1-19>` y artefactos `.lxz` en `construir`, `ejecutar`, `auditar` e `inspeccionar`.

## [5.5.0] - 2026-12-28

### Motor nativo, rendimiento y compresión
- **Sincronización con `lux-compiler v5.5.0`:** soporte de CLI para contenedores comprimidos `LXZ1` (Zstd + SHA-256), motor nativo **Cranelift** (`--turbo` JIT y precompilación AOT `LXA1` con `--aot`) y auditoría `lux inspeccionar` / `lux auditar` sobre `LXZ1`.
- **Asignador global `mimalloc` por defecto** en el binario CLI nativo (`cli`), manteniendo `lux_playground.wasm` 100 % libre de `mimalloc`.

## [5.4.0] - 2026-12-28

### Nuevo en el lenguaje y LSP
- **Métodos en `estructura` con receptor `yo`**: soporte implícito y explícito, llamadas encadenadas, propagación de `lanzar`, símbolos de método y autocompletado tras `.` en el LSP.
- **Importaciones con alias (`importar "mod.lux" como m`)**: resolución estática por espacio de nombres para funciones, constantes, variables y estructuras/tipos calificados (`m.Tipo`) sin colisiones y con cero sobrecarga en WASM, eBPF y Kernel-C.
- **Identificadores Unicode en español**: soporte completo para `ñ` y tildes (`áéíóúü`) en gramática, parser, formateador, LSP, sanitización Kernel-C y resaltado TextMate.
- **Ergonomía moderna**: comentarios de bloque `/* ... */`, rangos inclusivos `..=`, asignación compuesta (`+=`, `-=`, `*=`, `/=`, `%=`) y comas finales en todos los backends.

### Extensión VS Code
- **Circuit-breaker de autodescarga**: protección frente a bloqueos de antivirus y enfriamiento automático ante fallos de red.

## [5.3.1] - 2026-12-22

- Descarga automática del binario oficial `lux` desde GitHub Releases con verificación obligatoria `SHA-256` (`binario_manager.js`).
- Motor WebAssembly offline integrado (`lux_playground.wasm` + `wasm_fallback.js`) para ejecutar en sandbox, compilar `.lux` a `.wasm` y auditar `lux.permisos` / `lux.firma` sin binario nativo.
- Nuevos comandos `Lux: Descargar o actualizar binario nativo (lux)` y `Lux: Ver estado del motor (binario nativo / WASM)`.
- Nuevos ajustes `lux.descargaAutomatica` y `lux.usarWasmRespaldo`.
- Corrección de comillas al lanzar `lux ejecutar` desde PowerShell en Windows.

# Registro de cambios — Lux para VS Code

## 5.2.1

- Endurecimiento de cadena de suministro en CI (`@vscode/vsce@4.1.1`, `ovsx@1.5.0`, `actions/checkout@v7`) y sincronización con `lux 5.2.1`.

## 5.2.0


- Soporte completo para **Lux Cronos** (`pide cronos`): resaltado TextMate para la capacidad `cronos` y las 4 funciones nativas (`cronos_elegir`, `cronos_exigir`, `cronos_puntuar`, `cronos_universo`).
- Nuevos snippets interactivos (`cronos`, `cronos_elegir`, `cronos_exigir`, `cronos_puntuar`, `cronos_universo`) y lista actualizada de 15 capacidades en el snippet `pide`.
- Integración LSP y diccionario sincronizados con `lux 5.2.0`.

## 5.1.1

- Sugerencias Levenshtein integradas en el CLI principal y en `lux espectro` (subcomandos, perfiles acústicos y banderas) y sincronización de `SINTAXIS.md` / `README.md`.

## 5.1.0

- Soporte de ecosistema para **Lux v5.1.0** con **Lux Espectro v4.1** (`lux espectro emitir|pulso|escuchar|escuchar-vivo`), capa física acústica OFDM/M-FSK + RLNC GF(256) y verificación Ed25519 en recepción.

## 5.0.5
- Publicación oficial en Visual Studio Code Marketplace (`CARC3LT.lux-wasm`).
- Soporte para el diccionario interno de Lux (`lux.diccionario.habilitado` y `lux.diccionario.snippets`) con 230 entradas y snippets interactivos.
- Auditoría en vivo (`lux.auditoria.habilitada`): capacidades `pide` duplicadas o sin uso, código inalcanzable, variables sin uso y Quick-Fixes en un clic.
- `signatureHelp` para funciones nativas y locales, autocompletado contextual y precisión UTF-8/UTF-16.

## 5.0.4
- Hardening del cliente LSP y pruebas E2E automatizadas.
- Comandos integrados: ejecutar, compilar a WASM, auditar permisos y reiniciar LSP.
