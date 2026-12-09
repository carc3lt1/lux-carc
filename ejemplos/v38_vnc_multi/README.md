# LUX-PAINT Colaborativo (LVNC/1 Multi-cliente + Relay)

Servidor `LVNC/1` multi-visor sobre `luxnet_sala_*`: permite conectar varios visores `lux vnc` en paralelo (directo o vía `relay://` detrás de NAT) con entrega automática de cabecera + keyframe inicial y difusión de deltas `LMDF` sin bloqueo entre clientes.

## Uso

```bash
# Servidor local (o define LUX_VNC_BIND=relay://host:puerto)
lux ejecutar ejemplos/v38_vnc_multi/servidor.lux

# Conectar uno o varios visores en paralelo
lux vnc 127.0.0.1:9443
```
