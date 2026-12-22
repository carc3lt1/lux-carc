"use strict";

const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");
const {
  rutaWasmIntegrado,
  wasmDisponible,
  compilarArchivo,
  auditarCodigo,
  ejecutarCodigo
} = require("./wasm_fallback");

async function run() {
  assert.strictEqual(wasmDisponible(), true, `Falta lux_playground.wasm en ${rutaWasmIntegrado()}`);

  // 1. Compilar y ejecutar programa válido en sandbox WASM
  const codigoOk = [
    "pide consola",
    "funcion doble(n: entero) -> entero {",
    "  retorna n * 2",
    "}",
    'muestra "Hola " + a_texto(doble(21))'
  ].join("\n");

  const ej = await ejecutarCodigo(codigoOk);
  assert.strictEqual(ej.ok, true, `Compilación falló: ${ej.errorTexto}`);
  assert.strictEqual(ej.ejecutado, true);
  assert.strictEqual(ej.runtimeError, null);
  assert.ok(ej.stdout.includes("Hola 42"), `stdout inesperado: ${ej.stdout}`);
  console.log("OK ejecutarCodigo:", JSON.stringify(ej.stdout.trim()), "| meta keys:", Object.keys(ej.meta));

  // 2. Verificar rechazo de capacidad en compilación (sin `pide consola`)
  const sinPermiso = await ejecutarCodigo('muestra "bloqueado"\n');
  assert.strictEqual(sinPermiso.ok, false);
  assert.ok(/consola/i.test(sinPermiso.errorTexto || ""), `error esperado sobre consola: ${sinPermiso.errorTexto}`);
  console.log("OK rechazo sin pide consola");

  // 3. Verificar bloqueo del host WASM si se deshabilita una capacidad
  const bloqueado = await ejecutarCodigo(codigoOk, { permisos: { consola: false } });
  assert.strictEqual(bloqueado.ok, true);
  assert.strictEqual(bloqueado.ejecutado, false);
  assert.strictEqual(bloqueado.bloqueadoPorHost, true);
  assert.ok(bloqueado.importsBloqueados.includes("wasi_snapshot_preview1.fd_write"));
  console.log("OK bloqueo por host WASM:", bloqueado.importsBloqueados);

  // 4. Auditoría WASM
  const aud = await auditarCodigo(codigoOk, { nombreArchivo: "demo.lux" });
  assert.strictEqual(aud.ok, true);
  assert.ok(aud.informe.includes("wasi_snapshot_preview1.fd_write"), aud.informe);
  console.log("OK auditarCodigo");

  // 5. Compilar archivo .lux a .wasm en disco
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "lux-wasm-fb-"));
  try {
    const srcPath = path.join(tmpDir, "prueba.lux");
    fs.writeFileSync(srcPath, codigoOk, "utf8");
    const resComp = await compilarArchivo(srcPath);
    assert.strictEqual(resComp.ok, true);
    assert.ok(fs.existsSync(resComp.rutaSalida));
    const magic = fs.readFileSync(resComp.rutaSalida).subarray(0, 4);
    assert.deepStrictEqual(Array.from(magic), [0x00, 0x61, 0x73, 0x6d], "Debe generar cabecera WASM \\0asm");
    console.log("OK compilarArchivo:", path.basename(resComp.rutaSalida), resComp.tamano, "bytes");
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }

  console.log("=== WASM_FALLBACK TEST COMPLETO EN VERDE ===");
}

run().catch((err) => {
  console.error("FALLO test_wasm_fallback:", err);
  process.exit(1);
});
