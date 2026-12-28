"use strict";

const { execFile } = require("child_process");
const fs = require("fs");
const path = require("path");
const vscode = require("vscode");
const { LuxLspClient } = require("./lsp_client");
const {
  resolverNombreAsset,
  resolverBinarioLocal,
  descargarBinarioOficial,
  esBloqueoAntivirus,
  limpiarEstadoDescarga,
  registrarFalloDescarga,
  evaluarAutoDescarga
} = require("./binario_manager");
const wasmFallback = require("./wasm_fallback");

const SELECTOR_LUX = { language: "lux", scheme: "file" };

let pkgVersionLocal = "0.0.0";
try {
  pkgVersionLocal = require("./package.json").version || "0.0.0";
} catch {}

let extContext = null;
let cliente = null;
let diagnosticos = null;
let canalLsp = null;
let canalSalida = null;
let terminalLux = null;
let rutaBinarioActiva = null;
let origenBinarioActivo = "ninguno";
let versionBinarioActiva = "";
let descargaEnCurso = null;
let avisoSinBinarioMostrado = false;

function obtenerStorageDir() {
  return extContext?.globalStorageUri?.fsPath || null;
}

function obtenerVersionExtension() {
  return extContext?.extension?.packageJSON?.version || pkgVersionLocal;
}

function esRutaPersonalizada(ruta) {
  const cfg = String(ruta || "").trim();
  return cfg !== "" && cfg !== "lux" && cfg !== "lux.exe";
}

function obtenerConfig() {
  const cfg = vscode.workspace.getConfiguration("lux");
  return {
    rutaBinario: cfg.get("rutaBinario", "lux") || "lux",
    habilitarLsp: cfg.get("habilitarLsp", true),
    trazarLsp: cfg.get("trazarLsp", false),
    diccionarioHabilitado: cfg.get("diccionario.habilitado", true),
    diccionarioSnippets: cfg.get("diccionario.snippets", true),
    auditoriaHabilitada: cfg.get("auditoria.habilitada", true),
    descargaAutomatica: cfg.get("descargaAutomatica", true),
    usarWasmRespaldo: cfg.get("usarWasmRespaldo", true)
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

function logLsp(linea) {
  if (canalLsp) {
    canalLsp.appendLine(linea);
  }
}

function establecerBinarioResuelto(info) {
  if (info && info.ruta) {
    rutaBinarioActiva = info.ruta;
    origenBinarioActivo = info.origen || "desconocido";
    versionBinarioActiva = info.version || "";
  } else {
    rutaBinarioActiva = null;
    origenBinarioActivo = "ninguno";
    versionBinarioActiva = "";
  }
}

async function descargarBinarioConProgreso({ silencioso = false } = {}) {
  if (descargaEnCurso) return descargaEnCurso;

  const storageDir = obtenerStorageDir();
  if (!storageDir) {
    throw new Error("Almacenamiento interno de VS Code no disponible.");
  }
  const asset = resolverNombreAsset();
  if (!asset) {
    throw new Error(`No hay binario precompilado de Lux para ${process.platform}/${process.arch}.`);
  }

  const ejecutarDescarga = async (reportar) => {
    let ultimoPct = -1;
    const res = await descargarBinarioOficial({
      storageDir,
      version: obtenerVersionExtension(),
      onProgreso: (p) => {
        if (typeof reportar === "function" && p.porcentaje !== null && p.porcentaje !== ultimoPct) {
          ultimoPct = p.porcentaje;
          reportar(p.porcentaje);
        }
      }
    });
    establecerBinarioResuelto(res);
    logLsp(
      `[lux-bin] instalado '${res.asset}' en '${res.ruta}' (${res.bytes} B, sha256=${res.sha256.slice(0, 12)}...)`
    );
    if (!silencioso) {
      vscode.window.showInformationMessage(
        `Binario nativo de Lux instalado (${res.version || res.asset}, SHA-256 verificado).`
      );
    }
    return res;
  };

  descargaEnCurso = (async () => {
    if (vscode.window.withProgress) {
      return vscode.window.withProgress(
        {
          location: vscode.ProgressLocation?.Notification ?? 15,
          title: `Descargando compilador Lux (${asset})`,
          cancellable: false
        },
        async (progress) => {
          let previo = 0;
          return ejecutarDescarga((pct) => {
            const inc = Math.max(0, pct - previo);
            previo = pct;
            progress.report({ increment: inc, message: `${pct}%` });
          });
        }
      );
    }
    return ejecutarDescarga(null);
  })();

  try {
    return await descargaEnCurso;
  } finally {
    descargaEnCurso = null;
  }
}

async function asegurarBinarioNativo({ permitirDescarga = true } = {}) {
  const cfg = obtenerConfig();
  const storageDir = obtenerStorageDir();
  const local = await resolverBinarioLocal({
    rutaConfigurada: cfg.rutaBinario,
    storageDir
  });
  if (local) {
    establecerBinarioResuelto(local);
    return local;
  }

  establecerBinarioResuelto(null);

  if (
    permitirDescarga &&
    cfg.descargaAutomatica &&
    !esRutaPersonalizada(cfg.rutaBinario) &&
    storageDir &&
    resolverNombreAsset()
  ) {
    const versionExt = obtenerVersionExtension();
    const politica = evaluarAutoDescarga(storageDir, versionExt);
    if (!politica.permitir) {
      if (politica.motivo === "bloqueo_antivirus") {
        logLsp(
          `[lux-bin] auto-descarga pausada en v${versionExt} por bloqueo de antivirus. Ejecuta 'Lux: Descargar o actualizar binario nativo (lux)' para reintentar.`
        );
      } else {
        const mins = politica.hastaMs ? Math.max(1, Math.ceil((politica.hastaMs - Date.now()) / 60000)) : 0;
        logLsp(
          `[lux-bin] auto-descarga en enfriamiento (${politica.motivo}${mins ? `, ${mins} min restantes` : ""}).`
        );
      }
      return null;
    }

    try {
      return await descargarBinarioConProgreso({ silencioso: true });
    } catch (err) {
      const bloqueoAv =
        Boolean(err && err.bloqueoAntivirus) ||
        esBloqueoAntivirus(err, { archivoExistiaAntes: false });
      registrarFalloDescarga(storageDir, {
        version: versionExt,
        motivo: bloqueoAv ? "bloqueo_antivirus" : "red",
        detalle: err.message
      });
      logLsp(
        `[lux-bin] descarga automática falló (${bloqueoAv ? "bloqueo_antivirus" : "red"}): ${err.message}`
      );
    }
  }

  return null;
}

async function notificarSinBinario(cfg, detalle = "") {
  if (avisoSinBinarioMostrado) return;
  avisoSinBinarioMostrado = true;

  const tieneWasm = cfg.usarWasmRespaldo && wasmFallback.wasmDisponible();
  const msgBase = esRutaPersonalizada(cfg.rutaBinario)
    ? `No se encontró el binario configurado en '${cfg.rutaBinario}'.`
    : `El binario nativo 'lux' no está disponible${detalle ? ` (${detalle})` : ""}.`;
  const msgExtra = tieneWasm
    ? " Ejecutar, Compilar y Auditar seguirán funcionando con el motor WASM offline integrado."
    : "";

  const elegir = await vscode.window.showWarningMessage(
    msgBase + msgExtra,
    "Descargar binario oficial",
    "Abrir configuración"
  );
  if (elegir === "Descargar binario oficial") {
    vscode.commands.executeCommand("lux.instalarBinario");
  } else if (elegir === "Abrir configuración") {
    vscode.commands.executeCommand("workbench.action.openSettings", "lux.rutaBinario");
  }
}

async function iniciarLsp() {
  const cfg = obtenerConfig();

  if (cliente) {
    await cliente.detener();
    cliente = null;
  }

  const binario = await asegurarBinarioNativo({ permitirDescarga: true });
  if (!binario) {
    if (cfg.usarWasmRespaldo && wasmFallback.wasmDisponible()) {
      logLsp("[lux-wasm] motor WASM integrado activo como respaldo offline.");
    }
    await notificarSinBinario(cfg);
    return;
  }

  if (!cfg.habilitarLsp) return;

  const carpeta = vscode.workspace.workspaceFolders?.[0];
  const nuevoCliente = new LuxLspClient({
    rutaBinario: binario.ruta,
    cwd: carpeta ? carpeta.uri.fsPath : undefined,
    onNotificacion: manejarNotificacion,
    onLog: (linea) => {
      if (cfg.trazarLsp) logLsp(linea);
    },
    onSalida: (code, signal) => {
      logLsp(`[lux-lsp] proceso finalizado (code=${code}, signal=${signal})`);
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
    avisoSinBinarioMostrado = false;
    const v = info?.serverInfo?.version || "?";
    logLsp(`[lux-lsp] conectado (v${v}) usando '${binario.ruta}' (${binario.origen})`);
    for (const doc of vscode.workspace.textDocuments) {
      sincronizarDocumentoAbierto(doc);
    }
  } catch (err) {
    const storageDir = obtenerStorageDir();
    const desaparecioEnWin = process.platform === "win32" && binario.origen === "descargado" && !fs.existsSync(binario.ruta);
    if (
      storageDir &&
      binario.origen === "descargado" &&
      (desaparecioEnWin || esBloqueoAntivirus(err, { archivoExistiaAntes: true }))
    ) {
      registrarFalloDescarga(storageDir, {
        version: obtenerVersionExtension(),
        motivo: "bloqueo_antivirus",
        detalle: err.message
      });
      logLsp(`[lux-bin] auto-descarga pausada por posible bloqueo de antivirus al iniciar LSP.`);
    }
    logLsp(`[lux-lsp] error al iniciar '${binario.ruta}': ${err.message}`);
    await notificarSinBinario(cfg, err.message);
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

function ejecutarCliEnCanal(rutaBinario, subcomando, rutaArchivo, titulo) {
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

function formatearComandoTerminal(rutaBinario, rutaArchivo) {
  const shell = String(vscode.env?.shell || "");
  if (process.platform === "win32" && /powershell|pwsh/i.test(shell)) {
    return `& "${rutaBinario}" ejecutar "${rutaArchivo}"`;
  }
  return `"${rutaBinario}" ejecutar "${rutaArchivo}"`;
}

async function ofrecerDescargaSiBloqueado(mensaje) {
  const elegir = await vscode.window.showWarningMessage(mensaje, "Descargar binario oficial");
  if (elegir === "Descargar binario oficial") {
    vscode.commands.executeCommand("lux.instalarBinario");
  }
}

async function ejecutarConWasmFallback(ruta) {
  const codigo = fs.readFileSync(ruta, "utf8");
  canalSalida.clear();
  canalSalida.appendLine(`[Lux WASM integrado] Ejecutando ${ruta}...\n`);
  canalSalida.show(true);

  const res = await wasmFallback.ejecutarCodigo(codigo);
  if (res.stdout) canalSalida.append(res.stdout);
  if (res.truncado) canalSalida.appendLine("\n[Salida truncada a 64 KiB en sandbox WASM]");

  if (res.bloqueadoPorHost) {
    canalSalida.appendLine(`\n[Capacidades nativas requeridas] ${res.runtimeError}`);
    await ofrecerDescargaSiBloqueado(
      `Este programa usa capacidades del binario nativo (${res.importsBloqueados.join(", ")}).`
    );
    return false;
  }

  if (!res.ok || res.runtimeError) {
    canalSalida.appendLine(`\n[Error] ${res.runtimeError || res.errorTexto || "Fallo en ejecución WASM"}`);
    vscode.window.showErrorMessage("Lux (WASM) terminó con errores. Revisa el panel 'Lux'.");
    return false;
  }

  canalSalida.appendLine(
    `\n[Completado en sandbox WASM · compilación ${res.tCompilaMs} ms · ejecución ${res.tEjecutaMs} ms]`
  );
  return true;
}

async function compilarConWasmFallback(ruta) {
  canalSalida.clear();
  canalSalida.appendLine(`[Lux WASM integrado] Compilando ${ruta}...\n`);
  canalSalida.show(true);

  const res = await wasmFallback.compilarArchivo(ruta);
  if (!res.ok) {
    canalSalida.appendLine(`[Error de compilación]\n${res.errorTexto}`);
    vscode.window.showErrorMessage("Lux (WASM) no pudo compilar. Revisa el panel 'Lux'.");
    return false;
  }

  const permsTxt = wasmFallback.formatearPermisosLux(res.meta.permisos_lux);
  const imports = Array.isArray(res.meta.imports) ? res.meta.imports : [];
  canalSalida.appendLine(`Generado : ${res.rutaSalida}`);
  canalSalida.appendLine(`Tamaño   : ${res.tamano} bytes (${res.tCompilaMs} ms)`);
  canalSalida.appendLine(`Permisos : ${permsTxt}`);
  canalSalida.appendLine(`Imports  : ${imports.length ? imports.join(", ") : "(ninguno)"}`);
  canalSalida.appendLine("\n[Compilación WASM] Completada.");
  return true;
}

async function auditarConWasmFallback(ruta) {
  const codigo = fs.readFileSync(ruta, "utf8");
  canalSalida.clear();
  canalSalida.show(true);

  const res = await wasmFallback.auditarCodigo(codigo, {
    nombreArchivo: path.basename(ruta)
  });
  canalSalida.appendLine(res.informe);
  if (!res.ok) {
    vscode.window.showErrorMessage("Lux (WASM) encontró errores al auditar. Revisa el panel 'Lux'.");
  }
  return res.ok;
}

async function activate(context) {
  extContext = context;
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
        avisoSinBinarioMostrado = false;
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
      const cfg = obtenerConfig();
      const binario = rutaBinarioActiva
        ? { ruta: rutaBinarioActiva }
        : await asegurarBinarioNativo({ permitirDescarga: cfg.descargaAutomatica });
      if (binario) {
        if (!terminalLux || terminalLux.exitStatus !== undefined) {
          terminalLux = vscode.window.createTerminal("Lux");
        }
        terminalLux.show(true);
        terminalLux.sendText(formatearComandoTerminal(binario.ruta, ruta));
        return;
      }
      if (cfg.usarWasmRespaldo && wasmFallback.wasmDisponible()) {
        await ejecutarConWasmFallback(ruta);
        return;
      }
      await notificarSinBinario(cfg);
    }),

    vscode.commands.registerCommand("lux.compilar", async () => {
      const ruta = await obtenerArchivoLuxActivo();
      if (!ruta) return;
      const cfg = obtenerConfig();
      const binario = rutaBinarioActiva
        ? { ruta: rutaBinarioActiva }
        : await asegurarBinarioNativo({ permitirDescarga: cfg.descargaAutomatica });
      if (binario) {
        await ejecutarCliEnCanal(binario.ruta, "compilar", ruta, "Compilación");
        return;
      }
      if (cfg.usarWasmRespaldo && wasmFallback.wasmDisponible()) {
        await compilarConWasmFallback(ruta);
        return;
      }
      await notificarSinBinario(cfg);
    }),

    vscode.commands.registerCommand("lux.auditar", async () => {
      const ruta = await obtenerArchivoLuxActivo();
      if (!ruta) return;
      const cfg = obtenerConfig();
      const binario = rutaBinarioActiva
        ? { ruta: rutaBinarioActiva }
        : await asegurarBinarioNativo({ permitirDescarga: cfg.descargaAutomatica });
      if (binario) {
        await ejecutarCliEnCanal(binario.ruta, "auditar", ruta, "Auditoría WASM");
        return;
      }
      if (cfg.usarWasmRespaldo && wasmFallback.wasmDisponible()) {
        await auditarConWasmFallback(ruta);
        return;
      }
      await notificarSinBinario(cfg);
    }),

    vscode.commands.registerCommand("lux.reiniciarLsp", async () => {
      avisoSinBinarioMostrado = false;
      await iniciarLsp();
      if (cliente && cliente.iniciado) {
        vscode.window.showInformationMessage(
          `Servidor Lux LSP conectado (${rutaBinarioActiva}).`
        );
      } else if (obtenerConfig().usarWasmRespaldo && wasmFallback.wasmDisponible()) {
        vscode.window.showInformationMessage(
          "Sin binario nativo: usando motor WASM offline integrado."
        );
      } else {
        vscode.window.showWarningMessage("Lux LSP no pudo iniciarse.");
      }
    }),

    vscode.commands.registerCommand("lux.instalarBinario", async () => {
      try {
        const storageDir = obtenerStorageDir();
        if (storageDir) limpiarEstadoDescarga(storageDir);
        await descargarBinarioConProgreso({ silencioso: false });
        avisoSinBinarioMostrado = false;
        await iniciarLsp();
      } catch (err) {
        logLsp(`[lux-bin] error al instalar binario: ${err.message}`);
        vscode.window.showErrorMessage(`No se pudo descargar el binario de Lux: ${err.message}`);
      }
    }),

    vscode.commands.registerCommand("lux.estadoMotor", async () => {
      const cfg = obtenerConfig();
      const binario = await resolverBinarioLocal({
        rutaConfigurada: cfg.rutaBinario,
        storageDir: obtenerStorageDir()
      });
      const tieneWasm = wasmFallback.wasmDisponible();
      const rutaWasm = wasmFallback.rutaWasmIntegrado();
      const tamWasm = tieneWasm ? `${Math.round(fs.statSync(rutaWasm).size / 1024)} KB` : "no encontrado";
      const asset = resolverNombreAsset() || `sin asset para ${process.platform}/${process.arch}`;

      canalSalida.clear();
      canalSalida.appendLine("=== Estado de CARC3LT.lux-wasm ===");
      canalSalida.appendLine(`Extensión       : v${obtenerVersionExtension()}`);
      canalSalida.appendLine(`Plataforma      : ${process.platform}/${process.arch} (asset: ${asset})`);
      canalSalida.appendLine(
        `Binario nativo  : ${binario ? `${binario.ruta} (${binario.origen}${binario.version ? `, ${binario.version}` : ""})` : "no instalado"}`
      );
      canalSalida.appendLine(`Servidor LSP    : ${cliente && cliente.iniciado ? "conectado" : "detenido"}`);
      canalSalida.appendLine(`Motor WASM      : ${tieneWasm ? `disponible (${tamWasm})` : "no disponible"}`);
      const politicaAuto = evaluarAutoDescarga(obtenerStorageDir(), obtenerVersionExtension());
      let textoAutoDescarga = cfg.descargaAutomatica ? "habilitada" : "deshabilitada";
      if (cfg.descargaAutomatica && !politicaAuto.permitir) {
        textoAutoDescarga =
          politicaAuto.motivo === "bloqueo_antivirus"
            ? `pausada por bloqueo de antivirus (v${obtenerVersionExtension()})`
            : `en enfriamiento temporal (${politicaAuto.motivo})`;
      }
      canalSalida.appendLine(`Auto-descarga   : ${textoAutoDescarga}`);
      canalSalida.appendLine(`Respaldo WASM   : ${cfg.usarWasmRespaldo ? "habilitado" : "deshabilitado"}`);
      canalSalida.show(true);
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
