"use strict";

const vscode = require("vscode");
const { spawn } = require("child_process");

let clientProc = null;
let diagnostics = null;
let nextId = 1;
const pending = new Map();
let recvBuffer = Buffer.alloc(0);
let warnedMissing = false;

function encodeLspMessage(payload) {
  const json = JSON.stringify(payload);
  const byteLen = Buffer.byteLength(json, "utf8");
  return Buffer.concat([
    Buffer.from(`Content-Length: ${byteLen}\r\n\r\n`, "ascii"),
    Buffer.from(json, "utf8"),
  ]);
}

function sendNotification(method, params) {
  if (!clientProc || !clientProc.stdin || clientProc.stdin.destroyed) {
    return;
  }
  clientProc.stdin.write(encodeLspMessage({ jsonrpc: "2.0", method, params }));
}

function sendRequest(method, params) {
  return new Promise((resolve) => {
    if (!clientProc || !clientProc.stdin || clientProc.stdin.destroyed) {
      resolve(null);
      return;
    }
    const id = nextId++;
    pending.set(id, resolve);
    clientProc.stdin.write(
      encodeLspMessage({ jsonrpc: "2.0", id, method, params })
    );
    setTimeout(() => {
      if (pending.has(id)) {
        pending.delete(id);
        resolve(null);
      }
    }, 3000);
  });
}

function handleRpcMessage(msg) {
  if (Object.prototype.hasOwnProperty.call(msg, "id") && msg.id !== null) {
    const resolve = pending.get(msg.id);
    if (resolve) {
      pending.delete(msg.id);
      resolve(msg.result ?? null);
    }
    return;
  }

  if (msg.method === "textDocument/publishDiagnostics" && msg.params && diagnostics) {
    const uri = vscode.Uri.parse(msg.params.uri);
    const items = (msg.params.diagnostics || []).map((d) => {
      const s = d.range?.start || { line: 0, character: 0 };
      const e = d.range?.end || { line: s.line, character: s.character + 1 };
      const range = new vscode.Range(s.line, s.character, e.line, e.character);
      const sev =
        d.severity === 2
          ? vscode.DiagnosticSeverity.Warning
          : vscode.DiagnosticSeverity.Error;
      const diag = new vscode.Diagnostic(range, d.message || "PyStrict error", sev);
      diag.source = d.source || "pystrict";
      if (d.code) {
        diag.code = d.code;
      }
      return diag;
    });
    diagnostics.set(uri, items);
  }
}

function consumeBuffer() {
  while (true) {
    const headerEnd = recvBuffer.indexOf("\r\n\r\n");
    if (headerEnd === -1) {
      return;
    }
    const header = recvBuffer.slice(0, headerEnd).toString("ascii");
    const match = /Content-Length:\s*(\d+)/i.exec(header);
    if (!match) {
      recvBuffer = recvBuffer.slice(headerEnd + 4);
      continue;
    }
    const contentLen = Number.parseInt(match[1], 10);
    const msgStart = headerEnd + 4;
    if (recvBuffer.length < msgStart + contentLen) {
      return;
    }
    const body = recvBuffer.slice(msgStart, msgStart + contentLen).toString("utf8");
    recvBuffer = recvBuffer.slice(msgStart + contentLen);
    try {
      handleRpcMessage(JSON.parse(body));
    } catch (_) {
      // Ignore malformed JSON frames from stderr/stdout boundaries
    }
  }
}

function startLsp(context) {
  const cfg = vscode.workspace.getConfiguration("pystrict");
  if (!cfg.get("lsp.enable", true)) {
    return;
  }
  const pysPath = cfg.get("lsp.path", "pys");
  try {
    clientProc = spawn(pysPath, ["lsp"], { stdio: ["pipe", "pipe", "pipe"] });
  } catch (err) {
    if (!warnedMissing) {
      warnedMissing = true;
      vscode.window.showWarningMessage(
        `PyStrict LSP could not start '${pysPath}': ${err.message}`
      );
    }
    clientProc = null;
    return;
  }

  clientProc.on("error", (err) => {
    if (!warnedMissing) {
      warnedMissing = true;
      vscode.window.showWarningMessage(
        `PyStrict binary '${pysPath}' not found for LSP diagnostics (${err.message}). Configure 'pystrict.lsp.path' or add 'pys' to PATH.`
      );
    }
    clientProc = null;
  });

  clientProc.stdout.on("data", (chunk) => {
    recvBuffer = Buffer.concat([recvBuffer, chunk]);
    consumeBuffer();
  });

  clientProc.on("exit", () => {
    for (const resolve of pending.values()) {
      resolve(null);
    }
    pending.clear();
    clientProc = null;
  });

  const rootUri =
    vscode.workspace.workspaceFolders && vscode.workspace.workspaceFolders[0]
      ? vscode.workspace.workspaceFolders[0].uri.toString()
      : null;

  sendRequest("initialize", {
    processId: process.pid,
    rootUri,
    capabilities: {},
  }).then(() => {
    sendNotification("initialized", {});
    for (const doc of vscode.workspace.textDocuments) {
      if (doc.languageId === "pystrict") {
        sendNotification("textDocument/didOpen", {
          textDocument: {
            uri: doc.uri.toString(),
            languageId: "pystrict",
            version: doc.version,
            text: doc.getText(),
          },
        });
      }
    }
  });

  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument((doc) => {
      if (doc.languageId === "pystrict") {
        sendNotification("textDocument/didOpen", {
          textDocument: {
            uri: doc.uri.toString(),
            languageId: "pystrict",
            version: doc.version,
            text: doc.getText(),
          },
        });
      }
    }),
    vscode.workspace.onDidChangeTextDocument((event) => {
      if (event.document.languageId === "pystrict") {
        sendNotification("textDocument/didChange", {
          textDocument: {
            uri: event.document.uri.toString(),
            version: event.document.version,
          },
          contentChanges: [{ text: event.document.getText() }],
        });
      }
    }),
    vscode.workspace.onDidSaveTextDocument((doc) => {
      if (doc.languageId === "pystrict") {
        sendNotification("textDocument/didSave", {
          textDocument: { uri: doc.uri.toString() },
        });
      }
    }),
    vscode.workspace.onDidCloseTextDocument((doc) => {
      if (doc.languageId === "pystrict") {
        sendNotification("textDocument/didClose", {
          textDocument: { uri: doc.uri.toString() },
        });
        if (diagnostics) {
          diagnostics.delete(doc.uri);
        }
      }
    }),
    vscode.languages.registerHoverProvider("pystrict", {
      async provideHover(doc, position) {
        const res = await sendRequest("textDocument/hover", {
          textDocument: { uri: doc.uri.toString() },
          position: { line: position.line, character: position.character },
        });
        if (!res || !res.contents) {
          return null;
        }
        const value =
          typeof res.contents === "string"
            ? res.contents
            : res.contents.value || "";
        return value ? new vscode.Hover(new vscode.MarkdownString(value)) : null;
      },
    })
  );
}

function activate(context) {
  diagnostics = vscode.languages.createDiagnosticCollection("pystrict");
  context.subscriptions.push(diagnostics);
  startLsp(context);
}

function deactivate() {
  if (clientProc) {
    try {
      sendRequest("shutdown", {});
      sendNotification("exit", {});
      clientProc.kill();
    } catch (_) {
      // Ignore shutdown errors
    }
    clientProc = null;
  }
}

module.exports = { activate, deactivate };
