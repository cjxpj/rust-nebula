'use strict';

// 用真实 nebula-cli dap --stdio 跑一遍断点调试流程，验证插件登记的调试类型可用。
// 由 smoke.js 调用；不依赖 vscode / npm 包。

const fs = require('fs');
const os = require('os');
const path = require('path');
const { DapClient, findCli, REPO } = require('./dap-client');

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
    report('scopes 以函数名分组并含文件作用域',
      scopeList.some((s) => s.name === 'main') && scopeList.some((s) => s.name === '文件作用域变量'),
      JSON.stringify(scopeList).slice(0, 200));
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

// 触发词执行完但服务器还在监听：调试会话不能立刻 terminated，否则服务跟着进程一起退出。
const SERVER_SAMPLE = [
  '',
  '[f]main',
  '服:$创建服务器 127.0.0.1:0$',
  '$服.启动$',
  '服务已启动',
  '',
];

async function runServerKeepAlive(report) {
  const file = path.join(os.tmpdir(), `nebula-dap-serve-${process.pid}-${Date.now()}.n`);
  fs.writeFileSync(file, SERVER_SAMPLE.join('\n'), 'utf8');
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
      stopOnEntry: false,
      noDebug: false,
      cwd: path.dirname(file),
    });
    await client.request('configurationDone', {});
    const out = await client.waitEvent('output', (body) => /服务已启动/.test(body.output || ''), 10000);
    report('服务器词库的触发词执行完成', !!out);
    await new Promise((resolve) => setTimeout(resolve, 2500));
    const ended = client.events.some((item) => item.event === 'terminated' || item.event === 'exited');
    report('服务器监听期间调试会话不结束', !ended,
      JSON.stringify(client.events.map((item) => item.event)));
  } catch (error) {
    report('服务器会话保持流程无异常', false, error.message);
  } finally {
    client.stop();
    try {
      fs.unlinkSync(file);
    } catch (_) {
      // 忽略清理异常。
    }
  }
}

module.exports = { run, runServerKeepAlive };
