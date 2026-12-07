### Endurecimiento de Seguridad (*Security Hardening*)

* **Protección Anti-DNS-Rebinding y SSRF (`src/red.rs`):** validación de todas las IPs resueltas antes de abrir el socket TCP, bloqueando rangos internos (*loopback*, RFC 1918, *link-local* `169.254.169.254`, CGNAT y ULA IPv6) cuando un dominio externo intenta apuntar a la red interna.
* **Protección Anti-TOCTOU en archivos (`src/ejecutor.rs`):** apertura de archivos con `O_NOFOLLOW` en Linux, Android y macOS para impedir sustitución por enlaces simbólicos entre la validación y la operación de E/S.
* **Protección Anti-Replay en Enjambre (`src/enjambre.rs`):** ventana de frescura de ±60 s sobre `timestamp_ms` y caché de firmas HMAC-SHA256 consumidas para bloquear ataques de repetición.
* **Límites de concurrencia (`src/ejecutor.rs`):** topes explícitos de `MAX_COLAS = 64` y `MAX_TAREAS_CRON = 32` para prevenir agotamiento de hilos del sistema operativo.
* **111 pruebas automáticas en verde** (incluyendo 4 pruebas adversariales de seguridad y 0 warnings en `cargo clippy --all-targets -- -D warnings`).
