* **Proxy Inverso / Edge Router Programable en WASM (`red_enrutar_con`):** enruta tráfico L4/L7 en microsegundos sobre `TcpStream::peek(2048)` dentro de una mini-instancia `wasmi` aislada (250k pasos, 8 MiB, *fail-closed*) con túneles TCP bidireccionales desacoplados.
* **Balanceo Round-Robin $O(1)$ y Circuit Breaker pasivo (`enrutador_balancear`, `enrutador_sano`):** reparte carga entre backends y aísla automáticamente nodos caídos tras 2 fallos consecutivos durante 10 s con recuperación *half-open*.
* **TLS Passthrough por SNI (`enrutador_sni`):** extrae el hostname SNI de paquetes *ClientHello* (TLS 1.0–1.3) sin descifrar certificados ni tocar claves privadas.
* **Protección SSRF por capacidades e integración con Firewall v2.6:** valida cada destino contra `pide red` antes de abrir el túnel y ejecuta *Fast-Path* Nivel 0 + WAF `red_filtrar_con` antes del enrutamiento.
* **Observabilidad y apagado limpio (`red_enrutador_estadisticas`, `enrutador_detener`):** métricas atómicas de conexiones, bloqueos, errores de backend, bytes y latencia en microsegundos.
* **95 pruebas automáticas en verde** (0 warnings, 0 dependencias nuevas).
