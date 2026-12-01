'use strict';

// 用真实 nebula-cli dap --stdio 跑一遍断点调试流程，验证插件登记的调试类型可用。
// 由 smoke.js 调用；不依赖 vscode / npm 包。

const cp = require('child_process');
const fs = require('fs');
const os = require('os');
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
      // 这个适配器用 id（而非 seq）回填 response.request_seq，两个都要带。
      this._write({ seq, id: seq, type: 'request', command, arguments: args || {} });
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

// .n 文件第一行必须是空行（词条边界），断点打在第 6 行「乙:%甲%」。
const SAMPLE = [
  '',
  '默认名:访客',
  '',
  '[f]main',
  '甲:1',
  '乙:%甲%',
  '你好，%乙%',
  '',
];

// Ctrl+F5 走 noDebug：只执行、不中断，输出与结束事件必须照常送回。
async function runNoDebug(report) {
  const file = path.join(os.tmpdir(), `nebula-dap-run-${process.pid}-${Date.now()}.n`);
  fs.writeFileSync(file, SAMPLE.join('\n'), 'utf8');
  const client = new DapClient({
    command: findCli(),
    args: ['dap', '--stdio'],
    cwd: REPO,
    logger: () => {},
  });
  try {
    client.start();
    await client.request('initialize', { clientID: 'nebula-vscode', adapterID: 'nebula' });
    await client.waitEvent('initialized');
    await client.request('launch', {
      program: file,
      trigger: 'main',
      stopOnEntry: true,
      noDebug: true,
      cwd: path.dirname(file),
    });
    await client.request('configurationDone', {});
    const out = await client.waitEvent('output', (body) => body.category === 'stdout');
    report('noDebug 运行送回词库输出', /你好，1/.test(out.output || ''), JSON.stringify(out).slice(0, 160));
    await client.waitEvent('terminated');
    report('noDebug 不会停在入口或断点',
      !client.events.some((item) => item.event === 'stopped'),
      JSON.stringify(client.events.map((item) => item.event)));
  } catch (error) {
    report('noDebug 端到端流程无异常', false, error.message);
  } finally {
    client.stop();
    try {
      fs.unlinkSync(file);
    } catch (_) {
      // 忽略清理异常。
    }
  }
}

async function run(report) {
  const file = path.join(os.tmpdir(), `nebula-dap-${process.pid}-${Date.now()}.n`);
  const text = SAMPLE.join('\n');
  fs.writeFileSync(file, text, 'utf8');
  const client = new DapClient({
    command: findCli(),
    args: ['dap', '--stdio'],
    cwd: REPO,
    logger: () => {},
  });

  try {
    client.start();
    const init = await client.request('initialize', { clientID: 'nebula-vscode', adapterID: 'nebula' });
    report('DAP initialize 返回能力', !!(init && Object.keys(init).length > 0));
    await client.waitEvent('initialized');

    await client.request('launch', {
      program: file,
      trigger: 'main',
      stopOnEntry: false,
      noDebug: false,
      cwd: path.dirname(file),
    });

    const bpLine = 6; // 乙:%甲%
    const bp = await client.request('setBreakpoints', {
      source: { name: path.basename(file), path: file },
      lines: [bpLine],
      breakpoints: [{ line: bpLine }],
    });
    report('断点通过可执行行校验',
      Array.isArray(bp.breakpoints) && bp.breakpoints[0] && bp.breakpoints[0].verified === true,
      JSON.stringify(bp).slice(0, 200));

    await client.request('configurationDone', {});

    const stopped = await client.waitEvent('stopped', (body) => body.reason === 'breakpoint' || body.reason === 'step' || body.reason === 'entry');
    report('断点命中后收到 stopped 事件', !!stopped && stopped.threadId === 1, JSON.stringify(stopped));

    const threads = await client.request('threads', {});
    report('threads 返回主线程', Array.isArray(threads.threads) && threads.threads.length === 1);

    const stack = await client.request('stackTrace', { threadId: 1 });
    const frames = (stack && stack.stackFrames) || [];
    report('stackTrace 返回帧', frames.length > 0);
    const frameId = frames.length ? frames[0].id : 0;

    const scopes = await client.request('scopes', { frameId });
    const scopeList = (scopes && scopes.scopes) || [];
    report('scopes 含局部与全局', scopeList.some((s) => s.name === '局部') && scopeList.some((s) => s.name === '全局'), JSON.stringify(scopeList).slice(0, 200));
    const ref = scopeList.length ? scopeList[0].variablesReference : 0;

    const variables = await client.request('variables', { variablesReference: ref });
    report('variables 返回变量快照', Array.isArray(variables.variables), JSON.stringify(variables).slice(0, 200));

    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
    report('继续执行后会话正常结束', true);
  } catch (error) {
    report('DAP 端到端流程无异常', false, error.message);
  } finally {
    client.stop();
    try {
      fs.unlinkSync(file);
    } catch (_) {
      // 忽略清理异常。
    }
  }
  await runNoDebug(report);
}

module.exports = { run };
