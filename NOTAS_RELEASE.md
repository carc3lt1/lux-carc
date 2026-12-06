* **Ejecutor de pruebas nativo (`lux probar`):** descubre automáticamente archivos `*_prueba.lux`, `*_test.lux` o archivos con `funcion prueba_*()` y ejecuta cada prueba en una instancia WASM completamente aislada con reporte de tiempos.
* **Aserciones nativas en el lenguaje:** `afirmar(cond[, msg])` y `afirmar_igual(actual, esperado[, msg])` para `entero`, `decimal`, `booleano` y `texto`, integradas con `intentar/capturar` y documentadas en `lux lsp`.
* **Integración con Caja Negra (`--grabar-fallos`) y filtrado (`--filtro`):** ante un fallo, guarda el `.luxrec` exacto para depurar con `lux rebobinar` o parchear con `lux sanar`.
* **79 pruebas automáticas en verde** (0 warnings, 0 dependencias nuevas).
