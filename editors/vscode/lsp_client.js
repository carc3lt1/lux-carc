"use strict";

const { spawn } = require("child_process");

class LuxLspClient {
  constructor(opciones = {}) {
    this.rutaBinario = opciones.rutaBinario || "lux";
    this.args = opciones.args || ["lsp"];
    this.cwd = opciones.cwd || undefined;
    this.timeoutMs = opciones.timeoutMs || 10000;
    this.onNotificacion = opciones.onNotificacion || (() => {});
    this.onLog = opciones.onLog || (() => {});
    this.onSalida = opciones.onSalida || (() => {});

    this.proc = null;
    this.buffer = Buffer.alloc(0);
    this.siguienteId = 1;
    this.pendientes = new Map();
    this.iniciado = false;
  }

  async iniciar(paramsInit = {}) {
    if (this.proc) return this.infoServidor;

    this.proc = spawn(this.rutaBinario, this.args, {
      cwd: this.cwd,
      stdio: ["pipe", "pipe", "pipe"]
    });

    const errorInicio = new Promise((_, reject) => {
      this.proc.once("error", (err) => {
        this._limpiarPendientes(err);
        this.proc = null;
        reject(err);
      });
    });

    this.proc.stdout.on("data", (chunk) => this._procesarDatos(chunk));
    this.proc.stderr.on("data", (chunk) => {
      const texto = chunk.toString("utf8").trim();
      if (texto) this.onLog(`[stderr] ${texto}`);
    });
    this.proc.on("exit", (code, signal) => {
      const err = new Error(`lux lsp terminó (code=${code}, signal=${signal})`);
      this._limpiarPendientes(err);
      this.proc = null;
      this.iniciado = false;
      this.onSalida(code, signal);
    });

    const { snippetSupport = true, initializationOptions, ...restoParams } = paramsInit;
    const resultado = await Promise.race([
      this.solicitar("initialize", {
        processId: process.pid,
        rootUri: paramsInit.rootUri || null,
        initializationOptions,
        capabilities: {
          textDocument: {
            synchronization: { didSave: true },
            hover: { contentFormat: ["markdown", "plaintext"] },
            completion: { completionItem: { snippetSupport: Boolean(snippetSupport) } },
            signatureHelp: {
              signatureInformation: {
                documentationFormat: ["markdown", "plaintext"]
              }
            },
            definition: {},
            documentSymbol: {},
            formatting: {},
            codeAction: {}
          }
        },
        ...restoParams
      }),
      errorInicio
    ]);

    this.iniciado = true;
    this.infoServidor = resultado;
    this.notificar("initialized", {});
    return resultado;
  }

  _escribirMensaje(objeto) {
    if (!this.proc || !this.proc.stdin.writable) {
      throw new Error("El servidor lux lsp no está activo");
    }
    const cuerpo = JSON.stringify(objeto);
    const bytes = Buffer.byteLength(cuerpo, "utf8");
    const trama = `Content-Length: ${bytes}\r\n\r\n${cuerpo}`;
    this.onLog(`--> ${cuerpo}`);
    this.proc.stdin.write(trama, "utf8");
  }

  solicitar(method, params) {
    return new Promise((resolve, reject) => {
      const id = this.siguienteId++;
      const timer = setTimeout(() => {
        this.pendientes.delete(id);
        reject(new Error(`Timeout esperando respuesta de '${method}' (id=${id})`));
      }, this.timeoutMs);

      this.pendientes.set(id, { resolve, reject, timer, method });
      try {
        this._escribirMensaje({ jsonrpc: "2.0", id, method, params });
      } catch (err) {
        clearTimeout(timer);
        this.pendientes.delete(id);
        reject(err);
      }
    });
  }

  notificar(method, params) {
    if (!this.proc || !this.proc.stdin.writable) return;
    this._escribirMensaje({ jsonrpc: "2.0", method, params });
  }

  _procesarDatos(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);

    while (true) {
      const sep = this.buffer.indexOf("\r\n\r\n");
      if (sep === -1) return;

      const cabeceras = this.buffer.slice(0, sep).toString("ascii");
      let contentLength = null;
      for (const linea of cabeceras.split("\r\n")) {
        const m = linea.match(/^content-length:\s*(\d+)$/i);
        if (m) contentLength = parseInt(m[1], 10);
      }

      if (contentLength === null || Number.isNaN(contentLength)) {
        this.onLog(`[error] Cabecera LSP inválida: ${cabeceras}`);
        this.buffer = this.buffer.slice(sep + 4);
        continue;
      }

      const finMensaje = sep + 4 + contentLength;
      if (this.buffer.length < finMensaje) return;

      const jsonTexto = this.buffer.slice(sep + 4, finMensaje).toString("utf8");
      this.buffer = this.buffer.slice(finMensaje);
      this.onLog(`<-- ${jsonTexto}`);

      let msg;
      try {
        msg = JSON.parse(jsonTexto);
      } catch (err) {
        this.onLog(`[error] JSON LSP inválido: ${err.message}`);
        continue;
      }

      if (msg.id !== undefined && this.pendientes.has(msg.id)) {
        const { resolve, reject, timer } = this.pendientes.get(msg.id);
        clearTimeout(timer);
        this.pendientes.delete(msg.id);
        if (msg.error) {
          reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        } else {
          resolve(msg.result);
        }
      } else if (msg.method) {
        this.onNotificacion(msg.method, msg.params);
      }
    }
  }

  _limpiarPendientes(err) {
    for (const [, p] of this.pendientes) {
      clearTimeout(p.timer);
      p.reject(err);
    }
    this.pendientes.clear();
  }

  async detener() {
    if (!this.proc) return;
    const procActual = this.proc;
    try {
      await this.solicitar("shutdown", null);
      this.notificar("exit", null);
    } catch {
      // Si ya cerró, terminamos abajo
    }
    if (procActual.exitCode === null) {
      procActual.kill();
    }
    this.proc = null;
    this.iniciado = false;
  }
}

module.exports = { LuxLspClient };
