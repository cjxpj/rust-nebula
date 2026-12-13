'use strict';

// 断点调试全家桶的端到端验证：条件断点、命中次数、日志点、函数断点、异常断点、
// 单步、改变量值、重启、断点位置查询、异常信息。全部走真实的 nebula dap --stdio。
// 由 smoke.js 调用；不依赖 vscode / npm 包。

const fs = require('fs');
const os = require('os');
const path = require('path');
const { connect } = require('./dap-client');

// 行号（1 起）：1 空行、2 [f]main、3 甲:0、4 循环、5 甲+:1、6 乙:…、7 结束、8 你好、9 结果。
const FLOW_SAMPLE = [
  '',
  '[f]main',
  '甲:0',
  '循环:i=3',
  '    甲+:1',
  '    乙:[%甲%*10]',
  '结束',
  '你好，%乙%',
  '结果:%甲%',
  '',
];
const FLOW_LOOP_LINE = 6;

const FUNC_SAMPLE = [
  '',
  '[f]main',
  '甲:$辅助 3$',
  '你好，%甲%',
  '',
  '[f]辅助 x',
  '返回 [%x%*2]',
  '',
];

const EXC_SAMPLE = [
  '',
  '[f]main',
  '坏:这不是JSON',
  '值:$JSON解析 %坏% 键$',
  '你好',
  '',
];

function tempDic(name, lines) {
  const file = path.join(os.tmpdir(), `nebula-bp-${name}-${process.pid}-${Date.now()}.n`);
  fs.writeFileSync(file, lines.join('\n'), 'utf8');
  return file;
}

async function launch(client, file, extra) {
  await client.request('launch', {
    program: file,
    trigger: 'main',
    stopOnEntry: false,
    noDebug: false,
    cwd: path.dirname(file),
    ...(extra || {}),
  });
}

function outputOf(client) {
  return client.events
    .filter((item) => item.event === 'output')
    .map((item) => item.body.output || '')
    .join('');
}

/** 找包含某个变量的作用域（函数 / 文件 / 库作用域都可能），返回可写引用。 */
async function scopeOf(client, name) {
  const stack = await client.request('stackTrace', { threadId: 1 });
  const frames = (stack && stack.stackFrames) || [];
  if (!frames.length) {
    throw new Error('没有栈帧，无法读取作用域');
  }
  const scopes = await client.request('scopes', { frameId: frames[0].id });
  for (const scope of scopes.scopes || []) {
    const vars = await client.request('variables', { variablesReference: scope.variablesReference });
    if ((vars.variables || []).some((item) => item.name === name)) {
      return { scope, reference: scope.variablesReference };
    }
  }
  throw new Error(`作用域里找不到变量 ${name}`);
}

async function clearLineBreakpoints(client, file) {
  await client.request('setBreakpoints', { source: { path: file }, breakpoints: [] });
}

async function scenario(report, label, fn) {
  const client = connect();
  try {
    await client.request('initialize', { clientID: 'nebula-vscode', adapterID: 'nebula' });
    await client.waitEvent('initialized');
    await fn(client);
  } catch (error) {
    report(`${label}：流程无异常`, false, error.message);
  } finally {
    client.stop();
  }
}

/** 条件断点：条件为假时一路跑完，为真时停下。 */
async function conditional(report, file) {
  await scenario(report, '条件断点', async (client) => {
    await launch(client, file);
    const bp = await client.request('setBreakpoints', {
      source: { path: file },
      breakpoints: [{ line: FLOW_LOOP_LINE, condition: '%甲%>1' }],
    });
    report('条件断点通过可执行行校验',
      !!(bp.breakpoints && bp.breakpoints[0] && bp.breakpoints[0].verified === true),
      JSON.stringify(bp).slice(0, 200));
    await client.request('configurationDone', {});
    const stopped = await client.waitEvent('stopped', (body) => body.reason === 'breakpoint');
    report('条件断点只在条件为真时停下', !!stopped);
    const hit = await client.request('evaluate', { expression: '%甲%', context: 'watch' });
    report('命中时甲已加到 2', hit.result === '2', JSON.stringify(hit));
    await clearLineBreakpoints(client, file);
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
  });
}

/** 命中次数：N 表示只在第 N 次执行该行时停下。 */
async function hitCondition(report, file) {
  await scenario(report, '命中次数断点', async (client) => {
    await launch(client, file);
    const bp = await client.request('setBreakpoints', {
      source: { path: file },
      breakpoints: [{ line: FLOW_LOOP_LINE, hitCondition: '2' }],
    });
    report('命中次数断点通过校验',
      !!(bp.breakpoints && bp.breakpoints[0] && bp.breakpoints[0].verified === true));
    await client.request('configurationDone', {});
    await client.waitEvent('stopped', (body) => body.reason === 'breakpoint');
    const hit = await client.request('evaluate', { expression: '%甲%' });
    report('第 2 次循环才停下（甲=2）', hit.result === '2', JSON.stringify(hit));
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
    const extra = client.events.filter((item) => item.event === 'stopped');
    report('第 3 次循环不再停下', extra.length === 0, JSON.stringify(extra.map((i) => i.body)));
  });
}

/** 日志点：不暂停，只把插值后的文本送到调试控制台。 */
async function logPoint(report, file) {
  await scenario(report, '日志点', async (client) => {
    await launch(client, file);
    const bp = await client.request('setBreakpoints', {
      source: { path: file },
      breakpoints: [{ line: FLOW_LOOP_LINE, logMessage: '甲={甲} 乙={乙}' }],
    });
    report('日志点通过校验',
      !!(bp.breakpoints && bp.breakpoints[0] && bp.breakpoints[0].verified === true));
    await client.request('configurationDone', {});
    await client.waitEvent('terminated');
    const text = outputOf(client);
    report('日志点逐次输出且不暂停', /甲=2 乙=10/.test(text) && /甲=3 乙=20/.test(text), text);
  });
}

/** 单步：断点停下后 next 走到下一行。 */
async function stepping(report, file) {
  await scenario(report, '单步', async (client) => {
    await launch(client, file);
    await client.request('setBreakpoints', {
      source: { path: file },
      breakpoints: [{ line: 5 }],
    });
    await client.request('configurationDone', {});
    await client.waitEvent('stopped', (body) => body.reason === 'breakpoint');
    const before = await client.request('stackTrace', { threadId: 1 });
    report('断点停在循环体首行', before.stackFrames[0].line === 5, JSON.stringify(before.stackFrames[0]));
    await client.request('next', { threadId: 1 });
    const stopped = await client.waitEvent('stopped', (body) => body.reason === 'step');
    report('单步后收到 step 暂停', !!stopped);
    const after = await client.request('stackTrace', { threadId: 1 });
    report('单步前进到下一行', after.stackFrames[0].line === 6, JSON.stringify(after.stackFrames[0]));
    await clearLineBreakpoints(client, file);
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
  });
}

/** 改变量值：改写后立即读回新值，且后续执行使用新值。 */
async function setVariable(report, file) {
  await scenario(report, '改变量值', async (client) => {
    await launch(client, file);
    await client.request('setBreakpoints', {
      source: { path: file },
      breakpoints: [{ line: 5 }],
    });
    await client.request('configurationDone', {});
    await client.waitEvent('stopped', (body) => body.reason === 'breakpoint');
    const target = await scopeOf(client, '甲');
    const written = await client.request('setVariable', {
      variablesReference: target.reference,
      name: '甲',
      value: '10',
    });
    report('setVariable 返回新值', String(written.value).startsWith('10'), JSON.stringify(written));
    const readBack = await client.request('evaluate', { expression: '%甲%' });
    report('改写后立即可读回', readBack.result === '10', JSON.stringify(readBack));
    await clearLineBreakpoints(client, file);
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
    const text = outputOf(client);
    report('后续执行使用改写后的值', /你好，130/.test(text), text);
  });
}

/** 重启：保留断点与参数，换一代重新跑。 */
async function restart(report, file) {
  await scenario(report, '重启调试', async (client) => {
    await launch(client, file);
    await client.request('setBreakpoints', {
      source: { path: file },
      breakpoints: [{ line: FLOW_LOOP_LINE }],
    });
    await client.request('configurationDone', {});
    await client.waitEvent('stopped', (body) => body.reason === 'breakpoint');
    const response = await client.request('restart', {});
    report('restart 请求成功', !!response);
    const again = await client.waitEvent('stopped', (body) => body.reason === 'breakpoint', 20000);
    report('重启后断点重新命中', !!again);
    await clearLineBreakpoints(client, file);
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
  });
}

/** 断点位置查询：编辑器据此把断点吸附到可执行行。 */
async function breakpointLocations(report, file) {
  await scenario(report, '断点位置查询', async (client) => {
    await launch(client, file);
    const result = await client.request('breakpointLocations', {
      source: { path: file },
      line: 1,
      endLine: 9,
    });
    const lines = (result.breakpoints || []).map((item) => item.line);
    report('只返回可执行行', lines.includes(5) && lines.includes(FLOW_LOOP_LINE) && !lines.includes(1),
      JSON.stringify(lines));
    await client.request('configurationDone', {});
    await client.waitEvent('terminated');
  });
}

/** 函数断点：按词条名解析到首个可执行行。 */
async function functionBreakpoints(report, file) {
  await scenario(report, '函数断点', async (client) => {
    await launch(client, file);
    const bp = await client.request('setFunctionBreakpoints', {
      breakpoints: [{ name: '辅助' }],
    });
    report('函数断点解析到源码行',
      !!(bp.breakpoints && bp.breakpoints[0] && bp.breakpoints[0].verified === true),
      JSON.stringify(bp).slice(0, 200));
    await client.request('configurationDone', {});
    const stopped = await client.waitEvent('stopped', (body) => body.reason === 'breakpoint');
    report('函数断点命中', !!stopped);
    const stack = await client.request('stackTrace', { threadId: 1 });
    report('停在辅助函数帧',
      stack.stackFrames.some((frame) => String(frame.name).includes('辅助')),
      JSON.stringify(stack.stackFrames.map((frame) => frame.name)));
    await client.request('setFunctionBreakpoints', { breakpoints: [] });
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
    const text = outputOf(client);
    report('跳过函数后继续执行完', /你好，6/.test(text), text);
  });
}

/** 异常断点：运行时错误暂停，并能取到异常详情。 */
async function exceptionBreakpoints(report, file) {
  await scenario(report, '异常断点', async (client) => {
    await launch(client, file);
    await client.request('setExceptionBreakpoints', { filters: ['all'] });
    await client.request('configurationDone', {});
    const stopped = await client.waitEvent('stopped', (body) => body.reason === 'exception');
    report('运行时错误按异常暂停', !!stopped, JSON.stringify(stopped));
    const info = await client.request('exceptionInfo', { threadId: 1 });
    report('exceptionInfo 返回异常文本',
      /JSON解析|不是json/.test(String(info.description || '')),
      JSON.stringify(info).slice(0, 240));
    report('异常信息带类型与栈', !!info.exceptionId && Array.isArray(info.details && info.details.stackTrace));
    await client.request('continue', { threadId: 1 });
    await client.waitEvent('terminated');
  });
}

async function run(report) {
  const flow = tempDic('flow', FLOW_SAMPLE);
  const func = tempDic('func', FUNC_SAMPLE);
  const exc = tempDic('exc', EXC_SAMPLE);
  try {
    await conditional(report, flow);
    await hitCondition(report, flow);
    await logPoint(report, flow);
    await stepping(report, flow);
    await setVariable(report, flow);
    await restart(report, flow);
    await breakpointLocations(report, flow);
    await functionBreakpoints(report, func);
    await exceptionBreakpoints(report, exc);
  } finally {
    for (const file of [flow, func, exc]) {
      try {
        fs.unlinkSync(file);
      } catch (_) {
        // 忽略清理异常。
      }
    }
  }
}

module.exports = { run };
