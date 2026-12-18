# Lux para Visual Studio Code

Extensión oficial del lenguaje **Lux** (WebAssembly en español con sandbox por capacidades `pide`).

## Características

* **Resaltado de sintaxis TextMate** completo para archivos `.lux` (incluyendo interpolación `${...}`, `coincidir`, rangos `..` y las 15 capacidades de `pide`).
* **Snippets** listos para usar (`luxmain`, `pide`, `fn`, `est`, `si`, `coincidir`, `para`, `mientras`, `intentar`, `cronos`).
* **Servidor LSP nativo (`lux lsp`)** sin dependencias externas:
  * Diagnósticos de sintaxis, tipos y permisos en tiempo real.
  * Quick-fixes (`Agregar 'pide ...'`).
  * Documentación al pasar el cursor (`hover`), autocompletado, ir a definición, esquema de símbolos y formateo automático.
* **Comandos integrados** desde la paleta o el menú contextual:
  * `Lux: Ejecutar archivo actual`
  * `Lux: Compilar a WebAssembly (.wasm)`
  * `Lux: Auditar permisos WASM`
  * `Lux: Reiniciar servidor de lenguaje (LSP)`

## Requisitos

Tener instalado el compilador `lux` en tu `PATH` (o configurar la ruta en `lux.rutaBinario`):

```bash
cargo install lux-compiler
```

## Instalación desde `.vsix`

```bash
code --install-extension CARC3LT.lux-wasm
```

O en VS Code: **Extensiones (`Ctrl+Shift+X`) → menú `...` → Install from VSIX...**.

## Configuración

| Ajuste | Valor por defecto | Descripción |
| --- | --- | --- |
| `lux.rutaBinario` | `"lux"` | Ruta al ejecutable de Lux. |
| `lux.habilitarLsp` | `true` | Inicia automáticamente `lux lsp`. |
| `lux.trazarLsp` | `false` | Registra la traza JSON-RPC en el canal `Lux LSP`. |
