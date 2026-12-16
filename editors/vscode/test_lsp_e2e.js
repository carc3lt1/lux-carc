"use strict";

const assert = require("assert");
const fs = require("fs");
const path = require("path");
const { LuxLspClient } = require("./lsp_client");

function localizarBinario() {
  const candidatos = [
    process.env.LUX_BIN,
    path.resolve(__dirname, "../../target/release/lux"),
    path.resolve(__dirname, "../../target/debug/lux"),
    "lux"
  ].filter(Boolean);

  for (const c of candidatos) {
    if (c === "lux" || fs.existsSync(c)) return c;
  }
  return "lux";
}

(async () => {
  const bin = localizarBinario();
  console.log("Probando LSP con binario:", bin);

  const colaDiags = [];
  let esperarDiag = null;

  const cliente = new LuxLspClient({
    rutaBinario: bin,
    onNotificacion(method, params) {
      if (method === "textDocument/publishDiagnostics") {
        if (esperarDiag) {
          const fn = esperarDiag;
          esperarDiag = null;
          fn(params);
        } else {
          colaDiags.push(params);
        }
      }
    }
  });

  function siguienteDiag() {
    if (colaDiags.length > 0) return Promise.resolve(colaDiags.shift());
    return new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error("Timeout esperando publishDiagnostics")), 5000);
      esperarDiag = (p) => {
        clearTimeout(t);
        resolve(p);
      };
    });
  }

  try {
    const init = await cliente.iniciar();
    assert.strictEqual(init.serverInfo.name, "lux-lsp");
    assert.strictEqual(init.capabilities.hoverProvider, true);
    console.log("OK initialize:", init.serverInfo);

    const uri = "file:///prueba_vscode.lux";

    // 1) Abrir archivo con error de capacidad (falta 'pide consola')
    const pDiagErr = siguienteDiag();
    cliente.notificar("textDocument/didOpen", {
      textDocument: {
        uri,
        languageId: "lux",
        version: 1,
        text: "muestra \"hola con acento: áéíóú ñ\"\n"
      }
    });
    const diagErr = await pDiagErr;
    assert(diagErr.diagnostics.length > 0, "Debe reportar error por falta de 'pide consola'");
    console.log("OK publishDiagnostics (error):", diagErr.diagnostics[0].message);

    // 2) CodeAction (quick-fix para agregar 'pide consola')
    const actions = await cliente.solicitar("textDocument/codeAction", {
      textDocument: { uri },
      range: diagErr.diagnostics[0].range,
      context: { diagnostics: diagErr.diagnostics }
    });
    assert(Array.isArray(actions), "codeAction debe devolver un arreglo");
    console.log("OK codeAction:", actions.length, actions[0] ? actions[0].title : "(vacío)");

    // 3) Actualizar a código válido pero sin sangría
    const codigoValido = [
      "pide consola",
      "funcion sumar(a: entero, b: entero) -> entero {",
      "retorna a + b",
      "}",
      "muestra a_texto(sumar(20, 22))",
      ""
    ].join("\n");

    const pDiagOk = siguienteDiag();
    cliente.notificar("textDocument/didChange", {
      textDocument: { uri, version: 2 },
      contentChanges: [{ text: codigoValido }]
    });
    const diagOk = await pDiagOk;
    assert.strictEqual(diagOk.diagnostics.length, 0, "El código válido no debe tener diagnósticos");
    console.log("OK publishDiagnostics (limpio): 0 errores");

    // 4) Hover, Completion, DocumentSymbol, Definition y Formatting
    const hover = await cliente.solicitar("textDocument/hover", {
      textDocument: { uri },
      position: { line: 4, character: 2 }
    });
    assert(hover && hover.contents, "hover debe devolver documentación");
    console.log("OK hover:", typeof hover.contents === "string" ? hover.contents.slice(0, 50) : hover.contents.value.slice(0, 50));

    const comp = await cliente.solicitar("textDocument/completion", {
      textDocument: { uri },
      position: { line: 4, character: 0 }
    });
    const items = Array.isArray(comp) ? comp : comp.items;
    assert(items.length > 0, "completion debe devolver sugerencias");
    console.log("OK completion:", items.length, "ítems");

    const simbolos = await cliente.solicitar("textDocument/documentSymbol", {
      textDocument: { uri }
    });
    assert(simbolos.some((s) => s.name === "sumar"), "documentSymbol debe listar 'sumar'");
    console.log("OK documentSymbol:", simbolos.map((s) => s.name));

    const def = await cliente.solicitar("textDocument/definition", {
      textDocument: { uri },
      position: { line: 4, character: 17 }
    });
    assert(def && def.range && def.range.start.line === 1, "definition debe apuntar a línea 1");
    console.log("OK definition: línea", def.range.start.line);

    const edits = await cliente.solicitar("textDocument/formatting", {
      textDocument: { uri },
      options: { tabSize: 4, insertSpaces: true }
    });
    assert(Array.isArray(edits) && edits.length > 0, "formatting debe devolver ediciones");
    console.log("OK formatting:", edits.length, "edición(es)");

    cliente.notificar("textDocument/didClose", { textDocument: { uri } });
    await cliente.detener();
    console.log("=== E2E LSP COMPLETO EN VERDE ===");
  } catch (err) {
    await cliente.detener().catch(() => {});
    console.error("FALLO E2E LSP:", err);
    process.exit(1);
  }
})();
