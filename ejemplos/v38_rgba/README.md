# LUX-PIXEL TrueColor 24-bit (`LVNC1:RGBA:64x40`)

Lienzo por píxel RGBA (`64x40`, 10,240 bytes) ejecutado en una app WASM aislada con permiso solo-escritura (`"w"`) sobre el framebuffer y renderizado en TrueColor 24-bit con medios bloques Unicode (`▀`) sobre `lux vnc`.

## Uso y controles

```bash
lux ejecutar ejemplos/v38_rgba/servidor.lux
lux vnc 127.0.0.1:9444
```

- **Toque / arrastre:** selecciona color en la barra superior o pinta directo sobre el degradado.
- **`1`-`8`:** cambia entre los 8 colores TrueColor (8 = borrador).
- **`B`:** alterna pincel `1x1` / `2x2`.
- **Flechas:** pinta paso a paso desde teclado; **`Ctrl+Q`** sale limpiamente.
