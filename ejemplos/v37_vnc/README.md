# LUX-PAINT — Mini VNC (`LVNC/1`) sobre Microkernel y LuxNet

Ejemplo completo de `v3.7.0`: una app gráfica WASM aislada (`lux://proc/app_vnc`, sin permisos de red ni disco) escribe sobre un framebuffer compartido de `80x24` celdas (`lux://mem/vnc_fb`) con permiso estricto de solo escritura (`"w"`). El servidor lee deltas binarios `LMDF` con `Condvar` y los transmite cifrados por `LXP/1` full-duplex al visor `lux vnc`.

## Ejecutar en local

```bash
# Terminal 1 (servidor LVNC/1)
lux ejecutar ejemplos/v37_vnc/servidor.lux

# Terminal 2 (visor ANSI raw)
lux vnc 127.0.0.1:9443
```

## Controles en `lux vnc`

- **Toque / arrastre (ratón SGR):** dibuja directo en el lienzo o selecciona herramientas en la barra superior.
- **Flechas + `Espacio`/`Enter`:** dibuja desde teclado.
- **`1`-`6`:** cambia de color (`Ver`, `Cia`, `Azu`, `Mag`, `Roj`, `Lim`).
- **`7` o `Backspace`:** borrador.
- **`B`:** alterna entre bloque sólido y trazo `#`.
- **`C`:** limpia el lienzo en un solo fotograma.
- **`Ctrl+Q` o `Ctrl+C`:** cierra el visor restaurando la terminal.
