'use strict';

// 最小 DAP 客户端：直接 spawn `nebula dap --stdio`，按 Content-Length 分帧收发。
// 不依赖 vscode / npm 包，供 dap.js 与 breakpoints.js 共用。

const cp = require('child_process');
const fs = require('fs');
const path = require('path');

const REPO = path.resolve(__dirname, '..', '..');
const SEP = Buffer.from([13, 10, 13, 10]);

class DapClient {
  constructor(options) {
    this.command = options.command;
    this.args = options.args || [];
    this.cwd = options.cwd;
    this.logger = options.logger || (() => {});
    this.proc = null;
    this.buffer = Buffer.alloc(0);
    this.seq = 1;
    this.pending = new Map();
    this.events = [];
    this.waiters = [];
  }

  start() {
    this.proc = cp.spawn(this.command, this.args, {
      cwd: this.cwd,
      windowsHide: true,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.proc.stdout.on('data', (chunk) => this._onData(chunk));
    this.proc.stderr.on('data', (chunk) => this.logger(chunk.toString()));
    this.proc.on('error', (error) => this._rejectAll(error));
    this.proc.on('exit', () => this._rejectAll(new Error('DAP 适配器已退出')));
  }

  request(command, args, timeoutMs) {
    return new Promise((resolve, reject) => {
      const seq = this.seq++;
      const timer = setTimeout(() => {
        this.pending.delete(seq);
        reject(new Error(`${command} 请求超时`));
      }, timeoutMs || 15000);
      if (timer.unref) timer.unref();
      this.pending.set(seq, { resolve, reject, timer, command });
      // 与 VS Code 一致：请求只带 seq，适配器用 request_seq 回填。面板桥额外带 id 也应兼容。
      this._write({ seq, type: 'request', command, arguments: args || {} });
    });
  }

  waitEvent(event, predicate, timeoutMs) {
    const hit = (body) => {
      if (!predicate) return true;
      return predicate(body || {});
    };
    const found = this.events.find((item) => item.event === event && hit(item.body));
    if (found) {
      this.events = this.events.filter((item) => item !== found);
      return Promise.resolve(found.body || {});
    }
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.waiters = this.waiters.filter((w) => w !== waiter);
        reject(new Error(`等待 DAP 事件 ${event} 超时`));
      }, timeoutMs || 15000);
      if (timer.unref) timer.unref();
      const waiter = { event, hit, resolve, reject, timer };
      this.waiters.push(waiter);
    });
  }

  stop() {
    const proc = this.proc;
    if (!proc) return;
    const timer = setTimeout(() => {
      if (this.proc === proc) proc.kill();
    }, 1500);
    if (timer.unref) timer.unref();
    const seq = this.seq++;
    this._write({ seq, id: seq, type: 'request', command: 'disconnect', arguments: { terminateDebuggee: true } });
  }

  _write(message) {
    const proc = this.proc;
    if (!proc || !proc.stdin || !proc.stdin.writable) {
      throw new Error('DAP 适配器未连接');
    }
    const body = Buffer.from(JSON.stringify(message), 'utf8');
    proc.stdin.write(Buffer.concat([Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, 'ascii'), body]));
  }

  _onData(chunk) {
    this.buffer = Buffer.concat([this.buffer, chunk]);
    for (;;) {
      const end = this.buffer.indexOf(SEP);
      if (end < 0) return;
      const header = this.buffer.slice(0, end).toString('ascii');
      const match = /content-length\s*:\s*(\d+)/i.exec(header);
      if (!match) {
        this.buffer = this.buffer.slice(end + SEP.length);
        continue;
      }
      const length = Number(match[1]);
      const start = end + SEP.length;
      if (this.buffer.length < start + length) return;
      const raw = this.buffer.slice(start, start + length).toString('utf8');
      this.buffer = this.buffer.slice(start + length);
      let message;
      try {
        message = JSON.parse(raw);
      } catch (_) {
        continue;
      }
      this._handle(message);
    }
  }

  _handle(message) {
    if (message.type === 'response') {
      const pending = this.pending.get(message.request_seq);
      if (!pending) return;
      clearTimeout(pending.timer);
      this.pending.delete(message.request_seq);
      if (!message.success) {
        pending.reject(new Error(`${pending.command}：${message.body && message.body.error ? message.body.error.message : '请求失败'}`));
      } else {
        pending.resolve(message.body || {});
      }
      return;
    }
    if (message.type === 'event') {
      const item = { event: message.event, body: message.body || {} };
      const index = this.waiters.findIndex((w) => w.event === message.event && w.hit(item.body));
      if (index >= 0) {
        const waiter = this.waiters.splice(index, 1)[0];
        clearTimeout(waiter.timer);
        waiter.resolve(item.body);
        return;
      }
      this.events.push(item);
    }
  }

  _rejectAll(error) {
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer);
      pending.reject(error);
    }
    this.pending.clear();
    for (const waiter of this.waiters) {
      clearTimeout(waiter.timer);
      waiter.reject(error);
    }
    this.waiters = [];
  }
}

function findCli() {
  const names = process.platform === 'win32'
    ? ['nebula.exe', 'nebula-launcher.exe']
    : ['nebula', 'nebula-launcher'];
  for (const subdir of ['target/debug', 'target/release', 'dist', '']) {
    for (const name of names) {
      const candidate = subdir ? path.join(REPO, subdir, name) : path.join(REPO, name);
      if (fs.existsSync(candidate)) return candidate;
    }
  }
  return names[0];
}

/** 起一个连着真实适配器的客户端（已 initialize，等 initialized 事件由调用方决定）。 */
function connect() {
  const client = new DapClient({
    command: findCli(),
    args: ['dap', '--stdio'],
    cwd: REPO,
    logger: () => {},
  });
  client.start();
  return client;
}

module.exports = { DapClient, findCli, connect, REPO };
