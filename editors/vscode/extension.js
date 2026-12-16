"use strict";

const { execFile } = require("child_process");
const path = require("path");
const vscode = require("vscode");
const { LuxLspClient } = require("./lsp_client");

const SELECTOR_LUX = { language: "lux", scheme: "file" };

let cliente = null;
let diagnosticos = null;
let canalLsp = null;
let canalSalida = null;
let terminalLux = null;
let avisoBinarioMostrado = false;

function obtenerConfig() {
  const cfg = vscode.workspace.getConfiguration("lux");
  return {
    rutaBinario: cfg.get("rutaBinario", "lux") || "lux",
    habilitarLsp: cfg.get("habilitarLsp", true),
    trazarLsp: cfg.get("trazarLsp", false),
    diccionarioHabilitado: cfg.get("diccionario.habilitado", true),
    diccionarioSnippets: cfg.get("diccionario.snippets", true),
    auditoriaHabilitada: cfg.get("auditoria.habilitada", true)
  };
}

function aPosicionVsCode(pos) {
  return new vscode.Position(pos?.line ?? 0, pos?.character ?? 0);
}

function aRangoVsCode(range) {
  return new vscode.Range(
    aPosicionVsCode(range?.start),
    aPosicionVsCode(range?.end)
  );
}

function aSeveridadVsCode(sev) {
  switch (sev) {
    case 1: return vscode.DiagnosticSeverity.Error;
    case 2: return vscode.DiagnosticSeverity.Warning;
    case 3: return vscode.DiagnosticSeverity.Information;
    case 4: return vscode.DiagnosticSeverity.Hint;
    default: return vscode.DiagnosticSeverity.Error;
  }
}

function aDiagnosticVsCode(d) {
  const diag = new vscode.Diagnostic(
    aRangoVsCode(d.range),
    d.message || "Error de Lux",
    aSeveridadVsCode(d.severity)
  );
  diag.source = d.source || "lux";
  if (d.code !== undefined) diag.code = d.code;
  return diag;
}

function aEdicionesVsCode(edits) {
  if (!Array.isArray(edits)) return [];
  return edits.map((e) => vscode.TextEdit.replace(aRangoVsCode(e.range), e.newText ?? ""));
}

function aSimboloVsCode(s) {
  const kind = typeof s.kind === "number" && s.kind > 0 ? s.kind - 1 : vscode.SymbolKind.Variable;
  const rango = s.range ? aRangoVsCode(s.range) : aRangoVsCode(s.location?.range);
  const seleccion = s.selectionRange ? aRangoVsCode(s.selectionRange) : rango;
  const sim = new vscode.DocumentSymbol(s.name || "", s.detail || "", kind, rango, seleccion);
  if (Array.isArray(s.children)) {
    sim.children = s.children.map(aSimboloVsCode);
  }
  return sim;
}

function aHoverVsCode(hover) {
  if (!hover || !hover.contents) return null;
  const contents = hover.contents;
  let md;
  if (typeof contents === "string") {
    md = new vscode.MarkdownString(contents);
  } else if (Array.isArray(contents)) {
    md = contents.map((c) => new vscode.MarkdownString(typeof c === "string" ? c : c.value || ""));
  } else {
    md = new vscode.MarkdownString(contents.value || "");
  }
  return new vscode.Hover(md, hover.range ? aRangoVsCode(hover.range) : undefined);
}

function aUbicacionVsCode(res) {
  if (!res) return null;
  const convertir = (loc) => new vscode.Location(vscode.Uri.parse(loc.uri), aRangoVsCode(loc.range));
  return Array.isArray(res) ? res.map(convertir) : convertir(res);
}

function aCompletacionesVsCode(res) {
  const items = Array.isArray(res) ? res : (res && Array.isArray(res.items) ? res.items : []);
  return items.map((it) => {
    const kind = typeof it.kind === "number" && it.kind > 0 ? it.kind - 1 : undefined;
    const item = new vscode.CompletionItem(it.label, kind);
    if (it.detail) item.detail = it.detail;
    if (it.documentation) {
      item.documentation = typeof it.documentation === "string"
        ? new vscode.MarkdownString(it.documentation)
        : new vscode.MarkdownString(it.documentation.value || "");
    }
    if (it.sortText) item.sortText = it.sortText;
    if (it.insertText) {
      item.insertText = it.insertTextFormat === 2
        ? new vscode.SnippetString(it.insertText)
        : it.insertText;
    }
    return item;
  });
}

function aSignatureHelpVsCode(res) {
  if (!res || !Array.isArray(res.signatures) || res.signatures.length === 0) return null;
  const help = new vscode.SignatureHelp();
  help.signatures = res.signatures.map((s) => {
    const doc = typeof s.documentation === "string"
      ? new vscode.MarkdownString(s.documentation)
      : (s.documentation && s.documentation.value
        ? new vscode.MarkdownString(s.documentation.value)
        : undefined);
    const info = new vscode.SignatureInformation(s.label || "", doc);
    if (Array.isArray(s.parameters)) {
      info.parameters = s.parameters.map((p) => new vscode.ParameterInformation(p.label || ""));
    }
    return info;
  });
  help.activeSignature = typeof res.activeSignature === "number" ? res.activeSignature : 0;
  help.activeParameter = typeof res.activeParameter === "number" ? res.activeParameter : 0;
  return help;
}

function aAccionesVsCode(actions) {
  if (!Array.isArray(actions)) return [];
  return actions.map((a) => {
    const kind = a.kind === "quickfix" ? vscode.CodeActionKind.QuickFix : undefined;
    const accion = new vscode.CodeAction(a.title || "Corrección de Lux", kind);
    if (a.isPreferred) accion.isPreferred = true;
    if (a.edit && a.edit.changes) {
      const wsEdit = new vscode.WorkspaceEdit();
      for (const [uriStr, edits] of Object.entries(a.edit.changes)) {
        const uri = vscode.Uri.parse(uriStr);
        for (const e of edits) {
          wsEdit.replace(uri, aRangoVsCode(e.range), e.newText ?? "");
        }
      }
      accion.edit = wsEdit;
    }
    return accion;
  });
}

function manejarNotificacion(method, params) {
  if (method === "textDocument/publishDiagnostics" && params && params.uri && diagnosticos) {
    const uri = vscode.Uri.parse(params.uri);
    const lista = Array.isArray(params.diagnostics)
      ? params.diagnostics.map(aDiagnosticVsCode)
      : [];
    diagnosticos.set(uri, lista);
  }
}

function sincronizarDocumentoAbierto(doc) {
  if (!cliente || !cliente.iniciado || doc.languageId !== "lux") return;
  cliente.notificar("textDocument/didOpen", {
    textDocument: {
      uri: doc.uri.toString(),
      languageId: "lux",
      version: doc.version,
      text: doc.getText()
    }
  });
}

async function iniciarLsp() {
  const cfg = obtenerConfig();
  if (!cfg.habilitarLsp) return;

  if (cliente) {
    await cliente.detener();
    cliente = null;
  }

  const carpeta = vscode.workspace.workspaceFolders?.[0];
  const nuevoCliente = new LuxLspClient({
    rutaBinario: cfg.rutaBinario,
    cwd: carpeta ? carpeta.uri.fsPath : undefined,
    onNotificacion: manejarNotificacion,
    onLog: (linea) => {
      if (cfg.trazarLsp && canalLsp) {
        canalLsp.appendLine(linea);
      }
    },
    onSalida: (code, signal) => {
      if (canalLsp) {
        canalLsp.appendLine(`[lux-lsp] proceso finalizado (code=${code}, signal=${signal})`);
      }
    }
  });

  try {
    const info = await nuevoCliente.iniciar({
      rootUri: carpeta ? carpeta.uri.toString() : null,
      snippetSupport: cfg.diccionarioSnippets,
      initializationOptions: {
        diccionario: cfg.diccionarioHabilitado,
        snippets: cfg.diccionarioSnippets,
        auditoria: cfg.auditoriaHabilitada
      }
    });
    cliente = nuevoCliente;
    avisoBinarioMostrado = false;
    if (canalLsp) {
      const v = info?.serverInfo?.version || "?";
      canalLsp.appendLine(`[lux-lsp] conectado (v${v}) usando '${cfg.rutaBinario}'`);
    }
    for (const doc of vscode.workspace.textDocuments) {
      sincronizarDocumentoAbierto(doc);
    }
  } catch (err) {
    if (canalLsp) {
      canalLsp.appendLine(`[lux-lsp] error al iniciar '${cfg.rutaBinario}': ${err.message}`);
    }
    if (!avisoBinarioMostrado) {
      avisoBinarioMostrado = true;
      const elegir = await vscode.window.showWarningMessage(
        `No se pudo iniciar '${cfg.rutaBinario} lsp'. Verifica que Lux esté instalado o ajusta 'lux.rutaBinario'.`,
        "Abrir configuración"
      );
      if (elegir === "Abrir configuración") {
        vscode.commands.executeCommand("workbench.action.openSettings", "lux.rutaBinario");
      }
    }
  }
}

async function obtenerArchivoLuxActivo() {
  const editor = vscode.window.activeTextEditor;
  if (!editor || editor.document.languageId !== "lux") {
    vscode.window.showInformationMessage("Abre un archivo .lux para ejecutar este comando.");
    return null;
  }
  if (editor.document.isDirty) {
    await editor.document.save();
  }
  return editor.document.uri.fsPath;
}

function ejecutarCliEnCanal(subcomando, rutaArchivo, titulo) {
  const { rutaBinario } = obtenerConfig();
  const cwd = path.dirname(rutaArchivo);
  canalSalida.clear();
  canalSalida.appendLine(`$ ${rutaBinario} ${subcomando} ${rutaArchivo}\n`);
  canalSalida.show(true);

  return new Promise((resolve) => {
    execFile(rutaBinario, [subcomando, rutaArchivo], { cwd }, (err, stdout, stderr) => {
      if (stdout) canalSalida.append(stdout);
      if (stderr) canalSalida.append(stderr);
      if (err) {
        canalSalida.appendLine(`\n[${titulo}] Error (código ${err.code ?? 1})`);
        vscode.window.showErrorMessage(`Lux (${subcomando}) terminó con errores. Revisa el panel 'Lux'.`);
      } else {
        canalSalida.appendLine(`\n[${titulo}] Completado.`);
      }
      resolve(!err);
    });
  });
}

async function activate(context) {
  diagnosticos = vscode.languages.createDiagnosticCollection("lux");
  canalLsp = vscode.window.createOutputChannel("Lux LSP");
  canalSalida = vscode.window.createOutputChannel("Lux");

  context.subscriptions.push(
    diagnosticos,
    canalLsp,
    canalSalida,

    vscode.workspace.onDidOpenTextDocument((doc) => {
      sincronizarDocumentoAbierto(doc);
    }),

    vscode.workspace.onDidChangeTextDocument((ev) => {
      if (!cliente || !cliente.iniciado || ev.document.languageId !== "lux") return;
      cliente.notificar("textDocument/didChange", {
        textDocument: {
          uri: ev.document.uri.toString(),
          version: ev.document.version
        },
        contentChanges: [{ text: ev.document.getText() }]
      });
    }),

    vscode.workspace.onDidSaveTextDocument((doc) => {
      if (!cliente || !cliente.iniciado || doc.languageId !== "lux") return;
      cliente.notificar("textDocument/didSave", {
        textDocument: { uri: doc.uri.toString() }
      });
    }),

    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (doc.languageId !== "lux") return;
      diagnosticos.delete(doc.uri);
      if (cliente && cliente.iniciado) {
        cliente.notificar("textDocument/didClose", {
          textDocument: { uri: doc.uri.toString() }
        });
      }
    }),

    vscode.workspace.onDidChangeConfiguration((ev) => {
      if (ev.affectsConfiguration("lux")) {
        iniciarLsp();
      }
    }),

    vscode.languages.registerHoverProvider(SELECTOR_LUX, {
      async provideHover(doc, pos) {
        if (!cliente || !cliente.iniciado) return null;
        try {
          const res = await cliente.solicitar("textDocument/hover", {
            textDocument: { uri: doc.uri.toString() },
            position: { line: pos.line, character: pos.character }
          });
          return aHoverVsCode(res);
        } catch {
          return null;
        }
      }
    }),

    vscode.languages.registerCompletionItemProvider(
      SELECTOR_LUX,
      {
        async provideCompletionItems(doc, pos) {
          if (!cliente || !cliente.iniciado) return [];
          try {
            const res = await cliente.solicitar("textDocument/completion", {
              textDocument: { uri: doc.uri.toString() },
              position: { line: pos.line, character: pos.character }
            });
            return aCompletacionesVsCode(res);
          } catch {
            return [];
          }
        }
      },
      ".",
      "_",
      "\"",
      " "
    ),

    vscode.languages.registerSignatureHelpProvider(
      SELECTOR_LUX,
      {
        async provideSignatureHelp(doc, pos) {
          if (!cliente || !cliente.iniciado) return null;
          try {
            const res = await cliente.solicitar("textDocument/signatureHelp", {
              textDocument: { uri: doc.uri.toString() },
              position: { line: pos.line, character: pos.character }
            });
            return aSignatureHelpVsCode(res);
          } catch {
            return null;
          }
        }
      },
      "(",
      ","
    ),

    vscode.languages.registerDefinitionProvider(SELECTOR_LUX, {
      async provideDefinition(doc, pos) {
        if (!cliente || !cliente.iniciado) return null;
        try {
          const res = await cliente.solicitar("textDocument/definition", {
            textDocument: { uri: doc.uri.toString() },
            position: { line: pos.line, character: pos.character }
          });
          return aUbicacionVsCode(res);
        } catch {
          return null;
        }
      }
    }),

    vscode.languages.registerDocumentSymbolProvider(SELECTOR_LUX, {
      async provideDocumentSymbols(doc) {
        if (!cliente || !cliente.iniciado) return [];
        try {
          const res = await cliente.solicitar("textDocument/documentSymbol", {
            textDocument: { uri: doc.uri.toString() }
          });
          return Array.isArray(res) ? res.map(aSimboloVsCode) : [];
        } catch {
          return [];
        }
      }
    }),

    vscode.languages.registerDocumentFormattingEditProvider(SELECTOR_LUX, {
      async provideDocumentFormattingEdits(doc, options) {
        if (!cliente || !cliente.iniciado) return [];
        try {
          const res = await cliente.solicitar("textDocument/formatting", {
            textDocument: { uri: doc.uri.toString() },
            options: {
              tabSize: options?.tabSize ?? 4,
              insertSpaces: options?.insertSpaces ?? true
            }
          });
          return aEdicionesVsCode(res);
        } catch {
          return [];
        }
      }
    }),

    vscode.languages.registerCodeActionsProvider(SELECTOR_LUX, {
      async provideCodeActions(doc, range, ctx) {
        if (!cliente || !cliente.iniciado) return [];
        try {
          const diags = (ctx?.diagnostics || []).map((d) => ({
            message: d.message,
            range: {
              start: { line: d.range.start.line, character: d.range.start.character },
              end: { line: d.range.end.line, character: d.range.end.character }
            }
          }));
          const res = await cliente.solicitar("textDocument/codeAction", {
            textDocument: { uri: doc.uri.toString() },
            range: {
              start: { line: range.start.line, character: range.start.character },
              end: { line: range.end.line, character: range.end.character }
            },
            context: { diagnostics: diags }
          });
          return aAccionesVsCode(res);
        } catch {
          return [];
        }
      }
    }),

    vscode.commands.registerCommand("lux.ejecutar", async () => {
      const ruta = await obtenerArchivoLuxActivo();
      if (!ruta) return;
      const { rutaBinario } = obtenerConfig();
      if (!terminalLux || terminalLux.exitStatus !== undefined) {
        terminalLux = vscode.window.createTerminal("Lux");
      }
      terminalLux.show(true);
      terminalLux.sendText(`"${rutaBinario}" ejecutar "${ruta}"`);
    }),

    vscode.commands.registerCommand("lux.compilar", async () => {
      const ruta = await obtenerArchivoLuxActivo();
      if (!ruta) return;
      await ejecutarCliEnCanal("compilar", ruta, "Compilación");
    }),

    vscode.commands.registerCommand("lux.auditar", async () => {
      const ruta = await obtenerArchivoLuxActivo();
      if (!ruta) return;
      await ejecutarCliEnCanal("auditar", ruta, "Auditoría WASM");
    }),

    vscode.commands.registerCommand("lux.reiniciarLsp", async () => {
      await iniciarLsp();
      vscode.window.showInformationMessage("Servidor Lux LSP reiniciado.");
    })
  );

  await iniciarLsp();
}

async function deactivate() {
  if (cliente) {
    await cliente.detener();
    cliente = null;
  }
}

module.exports = { activate, deactivate };
