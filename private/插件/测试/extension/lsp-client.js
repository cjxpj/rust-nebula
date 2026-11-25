'use strict';

// 零依赖 LSP 客户端：只实现 nebula-cli lsp 需要的 stdio JSON-RPC 子集。
// 不 require('vscode')，因此可以在 Node 里直接做端到端测试。

const cp = require('child_process');

const HEADER_SEP = Buffer.from([13, 10, 13, 10]); // \r\n\r\n

class LspClient {
  /**
   * @param {object} options command / args / cwd / logger / onNotification / onExit
   */
  constructor(options) {
    const opts = options || {};
    this.command = opts.command;
    this.args = opts.args || [];
    this.cwd = opts.cwd;
    this.logger = opts.logger || (() => {});
    this.onNotification = opts.onNotification || (() => {});
    this.onExit = opts.onExit || (() => {});
    this.requestTimeout = opts.requestTimeout || 15000;

    this.proc = null;
    this.buffer = Buffer.alloc(0);
    this.nextId = 1;
    this.pending = new Map();
    this.capabilities = {};
    this.state = 'stopped'; // starting | ready | stopped | exited
    this.stopping = false;
    this.exitNotified = false;
  }

  start() {
    if (this.proc) {
      return true;
    }
    this.stopping = false;
    this.exitNotified = false;
    this.state = 'starting';
    this.buffer = Buffer.alloc(0);
    try {
      this.proc = cp.spawn(this.command, this.args, {
        cwd: this.cwd,
        windowsHide: true,
        stdio: ['pipe', 'pipe', 'pipe'],
      });
    } catch (error) {
      this.state = 'exited';
      this.onExit(error);
      return false;
    }

    const proc = this.proc;
    proc.on('error', (error) => {
      this._rejectAll(error);
      this.logger(`[nebula] 语言服务器进程错误：${error.message}`);
    });
    proc.stdout.on('data', (chunk) => this._onData(chunk));
    proc.stderr.on('data', (chunk) => this.logger(chunk.toString()));
    proc.on('exit', (code, signal) => {
      this._rejectAll(
        new Error(`语言服务器已退出（code=${code} signal=${signal || ''}）`)
      );
      if (this.proc === proc) {
        this.proc = null;
      }
      const expected = this.stopping;
      this.state = expected ? 'stopped' : 'exited';
      if (!expected && !this.exitNotified) {
        this.exitNotified = true;
        this.onExit(code, signal);
      }
    });
    return true;
  }

  async initialize(params) {
    const result = await this.request('initialize', params || {}, 20000);
    this.capabilities = (result && result.capabilities) || {};
    this.notify('initialized', {});
    this.state = 'ready';
    return result;
  }

  request(method, params, timeoutMs) {
    const proc = this.proc;
    if (!proc || !proc.stdin || !proc.stdin.writable) {
      return Promise.reject(new Error('语言服务器未连接'));
    }
    const id = this.nextId++;
    const timeout = timeoutMs || this.requestTimeout;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method} 请求超时（${timeout}ms）`));
      }, timeout);
      if (timer.unref) {
        timer.unref();
      }
      this.pending.set(id, { resolve, reject, timer, method });
      try {
        this._write({ jsonrpc: '2.0', id, method, params: params === undefined ? null : params });
      } catch (error) {
        clearTimeout(timer);
        this.pending.delete(id);
        reject(error);
      }
    });
  }

  notify(method, params) {
    try {
      this._write({ jsonrpc: '2.0', method, params: params === undefined ? null : params });
      return true;
    } catch (error) {
      this.logger(`[nebula] 发送 ${method} 失败：${error.message}`);
      return false;
    }
  }

  async stop() {
    const proc = this.proc;
    if (!proc) {
      return;
    }
    this.stopping = true;
    try {
      await this.request('shutdown', null, 2000);
    } catch (_) {
      // 服务器可能已经崩溃，直接走 exit。
    }
    this.notify('exit');
    const timer = setTimeout(() => {
      if (this.proc === proc) {
        proc.kill();
      }
    }, 1500);
    if (timer.unref) {
      timer.unref();
    }
  }

  _write(message) {
    const proc = this.proc;
    if (!proc || !proc.stdin || !proc.stdin.writable) {
      throw new Error('语言服务器未连接');
    }
    const body = Buffer.from(JSON.stringify(message), 'utf8');
    const header = Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, 'ascii');
    proc.stdin.write(Buffer.concat([header, body]));
  }

  _onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const headerEnd = this.buffer.indexOf(HEADER_SEP);
      if (headerEnd < 0) {
        return;
      }
      const header = this.buffer.slice(0, headerEnd).toString('ascii');
      const match = /content-length\s*:\s*(\d+)/i.exec(header);
      if (!match) {
        // 服务器往 stdout 打了非 LSP 内容：丢掉这一段，避免协议卡死。
        this.buffer = this.buffer.slice(headerEnd + HEADER_SEP.length);
        this.logger(`[nebula] 忽略无 Content-Length 的输出：${header.slice(0, 120)}`);
        continue;
      }
      const length = Number(match[1]);
      const bodyStart = headerEnd + HEADER_SEP.length;
      if (this.buffer.length < bodyStart + length) {
        return;
      }
      const body = this.buffer.slice(bodyStart, bodyStart + length).toString('utf8');
      this.buffer = this.buffer.slice(bodyStart + length);
      let message;
      try {
        message = JSON.parse(body);
      } catch (error) {
        this.logger(`[nebula] 无法解析 LSP 消息：${error.message}`);
        continue;
      }
      this._handle(message);
    }
  }

  _handle(message) {
    const hasId = message.id !== undefined && message.id !== null;
    if (hasId && !message.method) {
      const pending = this.pending.get(message.id);
      if (!pending) {
        return;
      }
      clearTimeout(pending.timer);
      this.pending.delete(message.id);
      if (message.error) {
        pending.reject(new Error(`${pending.method}：${message.error.message || 'LSP 错误'}`));
      } else {
        pending.resolve(message.result);
      }
      return;
    }
    if (message.method) {
      if (hasId) {
        // 服务器发起的请求：当前服务端未实现，按规范回 MethodNotFound / 空结果。
        const passive = /^(client\/registerCapability|workspace\/configuration|window\/workDoneProgress\/create)$/;
        try {
          this._write({
            jsonrpc: '2.0',
            id: message.id,
            ...(passive.test(message.method)
              ? { result: null }
              : { error: { code: -32601, message: `客户端未实现 ${message.method}` } }),
          });
        } catch (error) {
          // 服务器可能刚好在这一帧之后退出，别让回调里的异常冒泡到扩展宿主。
          this.logger(`[nebula] 回复 ${message.method} 失败：${error.message}`);
        }
        return;
      }
      this.onNotification(message);
    }
  }

  _rejectAll(error) {
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.pending.clear();
  }
}

module.exports = LspClient;
