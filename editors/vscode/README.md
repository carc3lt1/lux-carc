# Lux — WebAssembly en Español (`CARC3LT.lux-wasm`)

Soporte oficial para el lenguaje **Lux** en Visual Studio Code y editores compatibles con Open VSX.

## Qué incluye esta extensión

- **Sintaxis, snippets y cierre de bloques** para archivos `.lux`.
- **Motor WebAssembly offline integrado (`lux_playground.wasm`)**: permite ejecutar en sandbox, compilar `.lux → .wasm` y auditar `lux.permisos` / `lux.firma` / imports reales sin instalar nada y sin conexión.
- **Descarga automática del binario nativo `lux` (verificado con SHA-256)**: si `lux` no está en el `PATH` ni en `lux.rutaBinario`, la extensión descarga automáticamente el ejecutable oficial para Linux (`x64`/`arm64`), macOS (`x64`/`arm64`), Windows (`x64`/`arm64`) o Android (`arm64`) hacia el almacenamiento interno de VS Code. Con el binario nativo quedan activos **`lux lsp`** (diagnósticos, hover, autocompletado, firmas, definiciones, formateo y *Quick Fix*) y la ejecución completa en terminal integrada (`red`, `espectro`, `LVNC/1`, `LUX-PAINT`, `LUX-PIXEL`).

## Comandos (`Ctrl + Shift + P` → `Lux`)

- `Lux: Ejecutar archivo actual` (terminal nativa si hay binario; sandbox WASM integrado si no)
- `Lux: Compilar a WebAssembly (.wasm)`
- `Lux: Auditar permisos WASM`
- `Lux: Reiniciar servidor de lenguaje (LSP)`
- `Lux: Descargar o actualizar binario nativo (lux)`
- `Lux: Ver estado del motor (binario nativo / WASM)`

## Ajustes principales

- `lux.rutaBinario` (`"lux"`): ruta personalizada al ejecutable.
- `lux.descargaAutomatica` (`true`): descarga y verifica `SHA256SUMS.txt` al faltar `lux`.
- `lux.usarWasmRespaldo` (`true`): usa `lux_playground.wasm` cuando no hay binario nativo.
- `lux.habilitarLsp` (`true`): inicia automáticamente `lux lsp`.

Más información y playground web PWA: https://lux.carc3lt.com
