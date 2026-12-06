* **Servidor de Lenguaje integrado (`lux lsp`):** implementa JSON-RPC 2.0 sobre `stdin`/`stdout` con 0 dependencias nuevas, compatible con Neovim, VS Code y Helix.
* **Diagnósticos en tiempo real (`publishDiagnostics`):** valida sintaxis (`pest`), tipos y capacidades `pide` mientras escribes con línea y columna exactas.
* **Asistencia en editor:** formateo directo (`textDocument/formatting`), documentación al pasar el cursor (`textDocument/hover`) y autocompletado (`textDocument/completion`) de palabras clave, capacidades, funciones nativas y símbolos locales.
* **77 pruebas automáticas en verde** (0 warnings).
