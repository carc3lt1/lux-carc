* **Edge KV Atómico (`kv_poner`, `kv_obtener`, `kv_incrementar`, `kv_cas`, `kv_borrar`, `kv_estadisticas`):** almacén clave-valor *thread-safe* compartido entre workers WASM con TTL automático, evicción LRU acotada y operaciones atómicas (sin *race conditions*).
* **Caché HTTP de Borde Zero-WASM (`http_cache_activar`, `http_responder_cache`, `cache_invalidar`, `cache_invalidar_prefijo`, `http_cache_estadisticas`):** sirve `GET`/`HEAD` vigentes directo desde RAM al socket (`X-Lux-Cache: HIT`) sin despertar `wasmi`, respetando el firewall `v2.6`.
* **Colas Asíncronas con DLQ (`cola_crear`, `cola_enviar`, `cola_consumir_con`, `cola_dlq_leer`, `cola_estadisticas`):** colas acotadas con *backpressure*, reintentos con *backoff* exponencial y *Dead Letter Queue* en JSON.
* **Tareas Cron WASM (`tarea_cada`, `tarea_detener`):** ejecución periódica aislada con presupuesto de combustible propio y apagado ordenado.
* **Observabilidad Nativa Unificada (`metricas_prometheus`, `traza_otlp_enviar`):** exportación Prometheus (`lux_*`) unificando todos los subsistemas Edge más envío de trazas OTLP/HTTP JSON.
* **107 pruebas automáticas en verde** (0 warnings, 0 dependencias externas nuevas).
