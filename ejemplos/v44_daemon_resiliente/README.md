# Ejemplo integrador Lux v4.4.0 — Daemons no-HTTP resilientes y MQTT

Combina las novedades de **Lux v4.4.0** en un proyecto multi-servicio declarado en `lux.toml`:

- **Ordenamiento topológico y salud no-HTTP (`lux.toml` / `lux servicio`):**
  - `recolector` actualiza un archivo de latido (`.lux/latidos/recolector.ts`) vigilado con `salud_latido` y `latido_ttl_ms = 5_000`.
  - `publicador` declara `depende_de = ["recolector"]` (`espera_dependencia_ms = 8_000`) y expone su puerto TCP local vigilado con `salud_tcp = "127.0.0.1:9100"`.
- **Interpolación `"${expr}"`:** formateo conciso de tópicos MQTT, JSON y mensajes de log en `recolector.lux` y `publicador.lux`.
- **Resiliencia MQTT 3.1.1:** `mqtt_conectar_opciones` con LWT (`lwt_topico`, `lwt_mensaje`, `lwt_qos = 1`, `lwt_retenido = true`), `keepalive_seg = 15`, `sesion_limpia = false` y recuperación de sesión y suscripciones con `mqtt_reconectar`.

## Validación estática y formateo

```bash
lux formatear --verificar ejemplos/v44_daemon_resiliente
lux construir --verificar --manifiesto ejemplos/v44_daemon_resiliente/lux.toml
lux construir --verificar --manifiesto ejemplos/v44_daemon_resiliente/lux.toml --perfil prod
lux compilar ejemplos/v44_daemon_resiliente/recolector.lux /tmp/recolector.wasm
lux compilar ejemplos/v44_daemon_resiliente/publicador.lux /tmp/publicador.wasm
```

## Desarrollo vivo y supervisión

```bash
# Validar y recargar servicios automáticamente al guardar cambios en .lux o lux.toml
lux vigilar --servicio --manifiesto ejemplos/v44_daemon_resiliente/lux.toml

# Iniciar ambos servicios en orden topológico (recolector -> publicador)
lux servicio iniciar --manifiesto ejemplos/v44_daemon_resiliente/lux.toml --segundo-plano

# Inspeccionar estado de salud (latido / tcp) y seguir logs en vivo
lux servicio estado --manifiesto ejemplos/v44_daemon_resiliente/lux.toml
lux servicio logs publicador --lineas 20 --seguir --manifiesto ejemplos/v44_daemon_resiliente/lux.toml

# Detener en orden inverso (publicador -> recolector)
lux servicio detener --manifiesto ejemplos/v44_daemon_resiliente/lux.toml
```
