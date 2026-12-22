"use strict";

const assert = require("assert");
const fs = require("fs");
const Module = require("module");
const os = require("os");
const path = require("path");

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

const bin = localizarBinario();
const cfgOverride = { rutaBinario: bin, descargaAutomatica: false, usarWasmRespaldo: true };

// Harness mínimo de la API de VS Code para validar extension.js contra `lux` real
const hooks = {
  providers: {},
  commands: {},
  events: {},
  diags: new Map(),
  salidas: {},
  diagResolvers: []
};

class Position { constructor(line, character) { this.line = line; this.character = character; } }
class Range { constructor(start, end) { this.start = start; this.end = end; } }
class Location { constructor(uri, range) { this.uri = uri; this.range = range; } }
class MarkdownString { constructor(value) { this.value = value; } }
class Hover { constructor(contents, range) { this.contents = contents; this.range = range; } }
class Diagnostic { constructor(range, message, severity) { this.range = range; this.message = message; this.severity = severity; } }
class CompletionItem { constructor(label, kind) { this.label = label; this.kind = kind; } }
class SnippetString { constructor(value) { this.value = value; } }
class ParameterInformation { constructor(label) { this.label = label; } }
class SignatureInformation { constructor(label, documentation) { this.label = label; this.documentation = documentation; this.parameters = []; } }
class SignatureHelp { constructor() { this.signatures = []; this.activeSignature = 0; this.activeParameter = 0; } }
class DocumentSymbol { constructor(name, detail, kind, range, selectionRange) { Object.assign(this, { name, detail, kind, range, selectionRange, children: [] }); } }
class CodeAction { constructor(title, kind) { this.title = title; this.kind = kind; } }
class WorkspaceEdit {
  constructor() { this.ops = []; }
  replace(uri, range, newText) { this.ops.push({ uri: uri.toString(), range, newText }); }
}

const Uri = {
  parse: (s) => ({ toString: () => s, fsPath: s.replace(/^file:\/\//, "") }),
  file: (p) => ({ toString: () => `file://${p}`, fsPath: p })
};

const vscodeMock = {
  Position,
  Range,
  Location,
  MarkdownString,
  Hover,
  Diagnostic,
  CompletionItem,
  SnippetString,
  ParameterInformation,
  SignatureInformation,
  SignatureHelp,
  DocumentSymbol,
  CodeAction,
  WorkspaceEdit,
  Uri,
  DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
  SymbolKind: { Variable: 12 },
  CodeActionKind: { QuickFix: "quickfix" },
  TextEdit: { replace: (range, newText) => ({ range, newText }) },
  languages: {
    createDiagnosticCollection: () => ({
      set(uri, list) {
        hooks.diags.set(uri.toString(), list);
        while (hooks.diagResolvers.length) hooks.diagResolvers.shift()(list);
      },
      delete(uri) { hooks.diags.delete(uri.toString()); },
      dispose() {}
    }),
    registerHoverProvider: (_sel, p) => { hooks.providers.hover = p; return { dispose() {} }; },
    registerCompletionItemProvider: (_sel, p) => { hooks.providers.completion = p; return { dispose() {} }; },
    registerSignatureHelpProvider: (_sel, p) => { hooks.providers.signatureHelp = p; return { dispose() {} }; },
    registerDefinitionProvider: (_sel, p) => { hooks.providers.definition = p; return { dispose() {} }; },
    registerDocumentSymbolProvider: (_sel, p) => { hooks.providers.symbols = p; return { dispose() {} }; },
    registerDocumentFormattingEditProvider: (_sel, p) => { hooks.providers.formatting = p; return { dispose() {} }; },
    registerCodeActionsProvider: (_sel, p) => { hooks.providers.codeActions = p; return { dispose() {} }; }
  },
  workspace: {
    workspaceFolders: [],
    textDocuments: [],
    getConfiguration: () => ({
      get: (k, def) => (Object.prototype.hasOwnProperty.call(cfgOverride, k) ? cfgOverride[k] : def)
    }),
    onDidOpenTextDocument: (fn) => { hooks.events.open = fn; return { dispose() {} }; },
    onDidChangeTextDocument: (fn) => { hooks.events.change = fn; return { dispose() {} }; },
    onDidSaveTextDocument: (fn) => { hooks.events.save = fn; return { dispose() {} }; },
    onDidCloseTextDocument: (fn) => { hooks.events.close = fn; return { dispose() {} }; },
    onDidChangeConfiguration: (fn) => { hooks.events.config = fn; return { dispose() {} }; }
  },
  window: {
    activeTextEditor: null,
    createOutputChannel: (nombre) => {
      hooks.salidas[nombre] = "";
      return {
        append: (s) => { hooks.salidas[nombre] += s; },
        appendLine: (s) => { hooks.salidas[nombre] += s + "\n"; },
        clear: () => { hooks.salidas[nombre] = ""; },
        show: () => {},
        dispose: () => {}
      };
    },
    createTerminal: () => ({ show() {}, sendText() {}, exitStatus: undefined }),
    showInformationMessage: () => {},
    showWarningMessage: async () => undefined,
    showErrorMessage: () => {}
  },
  commands: {
    registerCommand: (id, fn) => { hooks.commands[id] = fn; return { dispose() {} }; },
    executeCommand: () => {}
  }
};

const origLoad = Module._load;
Module._load = function (request, parent, isMain) {
  if (request === "vscode") return vscodeMock;
  return origLoad.apply(this, arguments);
};

const ext = require("./extension");

function esperarDiag() {
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error("Timeout esperando diagnóstico en extension.js")), 5000);
    hooks.diagResolvers.push((list) => {
      clearTimeout(t);
      resolve(list);
    });
  });
}

(async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "lux-vscode-test-"));
  const archivo = path.join(tmpDir, "demo.lux");

  try {
    const context = { subscriptions: [] };
    await ext.activate(context);

    // 1) Abrir documento con error de permiso y validar Diagnostics + CodeAction
    const doc = {
      uri: Uri.file(archivo),
      languageId: "lux",
      version: 1,
      isDirty: false,
      _texto: 'muestra "hola"\n',
      getText() { return this._texto; },
      async save() {}
    };
    const p1 = esperarDiag();
    hooks.events.open(doc);
    const d1 = await p1;
    assert(d1.length === 1 && d1[0].severity === 0, "Debe marcar Error (severity=0)");
    const acciones = await hooks.providers.codeActions.provideCodeActions(doc, d1[0].range, { diagnostics: d1 });
    assert(acciones.length >= 1 && acciones[0].edit.ops.length >= 1, "Debe ofrecer QuickFix con WorkspaceEdit");
    console.log("OK extension Diagnostics + QuickFix:", acciones[0].title);

    // 2) Cambiar a programa válido y validar Hover, Completion, Symbols, Definition y Formatting
    doc.version = 2;
    doc._texto = "pide consola\nfuncion doble(n: entero) -> entero {\nretorna n * 2\n}\nmuestra a_texto(doble(21))\n";
    fs.writeFileSync(archivo, doc._texto, "utf8");
    const p2 = esperarDiag();
    hooks.events.change({ document: doc });
    const d2 = await p2;
    assert.strictEqual(d2.length, 0);

    const hover = await hooks.providers.hover.provideHover(doc, new Position(4, 2));
    assert(hover && hover.contents.value.includes("muestra"));

    const comp = await hooks.providers.completion.provideCompletionItems(doc, new Position(4, 0));
    assert(comp.length > 50);

    const sims = await hooks.providers.symbols.provideDocumentSymbols(doc);
    assert(sims.some((s) => s.name === "doble"));

    const def = await hooks.providers.definition.provideDefinition(doc, new Position(4, 17));
    assert(def && def.range.start.line === 1);

    const edits = await hooks.providers.formatting.provideDocumentFormattingEdits(doc, { tabSize: 4, insertSpaces: true });
    assert(edits.length > 0);

    const sig = await hooks.providers.signatureHelp.provideSignatureHelp(doc, new Position(4, 22));
    assert(sig && sig.signatures.length >= 1 && sig.signatures[0].label.includes("doble"), "signatureHelp debe resolver 'doble'");

    // 2b) Autocompletado contextual tras `pide ` y auditoría amarilla de coherencia
    doc.version = 3;
    doc._texto = "pide consola\npide cripto\nsea sin_usar = 1\nmuestra \"ok\"\n";
    const p3 = esperarDiag();
    hooks.events.change({ document: doc });
    const d3 = await p3;
    assert(d3.some((d) => d.severity === 1 && d.code === "pide-sin-uso"), "Debe advertir 'pide-sin-uso'");
    assert(d3.some((d) => d.severity === 1 && d.code === "variable-sin-uso"), "Debe advertir 'variable-sin-uso'");

    const compPide = await hooks.providers.completion.provideCompletionItems(doc, new Position(0, 5));
    assert(compPide.some((c) => c.label === "consola") && !compPide.some((c) => c.label === "http_peticion"), "Tras 'pide ' solo debe sugerir capacidades");
    console.log("OK extension Providers (hover/completion/signatureHelp/auditoria/symbols/definition/formatting)");

    // 3) Comando lux.auditar real sobre archivo .lux
    vscodeMock.window.activeTextEditor = { document: doc };
    await hooks.commands["lux.auditar"]();
    assert(hooks.salidas["Lux"].includes("consola"), "lux.auditar debe mostrar permiso 'consola'");
    console.log("OK comando lux.auditar");

    // 4) Respaldo WASM offline (sin binario nativo configurado)
    cfgOverride.rutaBinario = path.join(tmpDir, "lux-inexistente");
    await hooks.commands["lux.reiniciarLsp"]();

    const archivoWasmTest = path.join(tmpDir, "offline.lux");
    const docOffline = {
      uri: Uri.file(archivoWasmTest),
      languageId: "lux",
      version: 1,
      isDirty: false,
      _texto: 'pide consola\nmuestra "Hola desde WASM " + a_texto(21 * 2)\n',
      getText() { return this._texto; },
      async save() {}
    };
    fs.writeFileSync(archivoWasmTest, docOffline._texto, "utf8");
    vscodeMock.window.activeTextEditor = { document: docOffline };

    await hooks.commands["lux.ejecutar"]();
    assert(hooks.salidas["Lux"].includes("Hola desde WASM 42"), `ejecutar WASM fallo: ${hooks.salidas["Lux"]}`);

    await hooks.commands["lux.compilar"]();
    const outWasm = path.join(tmpDir, "offline.wasm");
    assert(fs.existsSync(outWasm), "compilar WASM debe generar offline.wasm");
    assert.deepStrictEqual(Array.from(fs.readFileSync(outWasm).subarray(0, 4)), [0x00, 0x61, 0x73, 0x6d]);

    await hooks.commands["lux.auditar"]();
    assert(hooks.salidas["Lux"].includes("consola"), `auditar WASM sin consola: ${hooks.salidas["Lux"]}`);
    assert(hooks.salidas["Lux"].includes("wasi_snapshot_preview1.fd_write"), `auditar WASM sin import: ${hooks.salidas["Lux"]}`);

    await hooks.commands["lux.estadoMotor"]();
    assert(hooks.salidas["Lux"].includes("no instalado") && hooks.salidas["Lux"].includes("disponible"), hooks.salidas["Lux"]);
    console.log("OK respaldo WASM offline (ejecutar / compilar / auditar / estadoMotor)");

    await ext.deactivate();
    console.log("=== EXTENSION.JS E2E COMPLETO EN VERDE ===");
  } catch (err) {
    await ext.deactivate().catch(() => {});
    console.error("FALLO extension.js E2E:", err);
    process.exit(1);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
})();
