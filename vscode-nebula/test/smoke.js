'use strict';

// 不依赖 vscode / npm 包的冒烟测试：
//   1. 清单、语法正则、诊断码表静态校验
//   2. 诊断归一化逻辑单测
//   3. 用真实 nebula-cli lsp 跑一遍端到端 JSON-RPC
// 运行：node vscode-nebula/test/smoke.js

const fs = require('fs');
const os = require('os');
const path = require('path');
const LspClient = require('../lsp-client');
const diag = require('../diagnostics');
const activation = require('./activation');
const dapTest = require('./dap');
const breakpointTest = require('./breakpoints');

const ROOT = path.resolve(__dirname, '..');
const REPO = path.resolve(ROOT, '..');

let passed = 0;
let failed = 0;

function check(name, condition, detail) {
  if (condition) {
    passed += 1;
    console.log(`  PASS  ${name}`);
  } else {
    failed += 1;
    console.log(`  FAIL  ${name}${detail ? `：${detail}` : ''}`);
  }
}

function section(title) {
  console.log(`\n== ${title} ==`);
}

/** 与扩展侧同一条优先级：发布态启动器优先，其次 cargo 的 nebula-launcher。 */
function findCli() {
  const names = process.platform === 'win32'
    ? ['nebula.exe', 'nebula-launcher.exe']
    : ['nebula', 'nebula-launcher'];
  for (const subdir of ['target/debug', 'target/release', 'dist', '']) {
    for (const name of names) {
      const candidate = subdir
        ? path.join(REPO, subdir, name)
        : path.join(REPO, name);
      if (fs.existsSync(candidate)) {
        return candidate;
      }
    }
  }
  return names[0];
}

function staticChecks() {
  section('静态校验');
  const jsonFiles = [
    'package.json',
    'language-configuration.json',
    'language-configuration-web.json',
    'syntaxes/nebula.tmLanguage.json',
    'syntaxes/nebula-web.tmLanguage.json',
    'snippets/nebula.json',
    'diagnostic-codes.json',
  ];
  for (const file of jsonFiles) {
    try {
      JSON.parse(fs.readFileSync(path.join(ROOT, file), 'utf8'));
      check(`${file} 可解析`, true);
    } catch (error) {
      check(`${file} 可解析`, false, error.message);
    }
  }

  for (const file of ['syntaxes/nebula.tmLanguage.json', 'syntaxes/nebula-web.tmLanguage.json']) {
    const grammar = JSON.parse(fs.readFileSync(path.join(ROOT, file), 'utf8'));
    const bad = [];
    const walk = (node, where) => {
      if (!node || typeof node !== 'object') {
        return;
      }
      if (Array.isArray(node)) {
        node.forEach((value, index) => walk(value, `${where}[${index}]`));
        return;
      }
      for (const key of ['match', 'begin', 'end']) {
        if (typeof node[key] === 'string') {
          try {
            new RegExp(node[key]);
          } catch (error) {
            bad.push(`${where}.${key}: ${error.message}`);
          }
        }
      }
      for (const [key, value] of Object.entries(node)) {
        walk(value, `${where}.${key}`);
      }
    };
    walk(grammar, 'root');
    check(`${file} 正则全部可编译`, bad.length === 0, bad.join('; '));
    const repository = grammar.repository || {};
    const expected = file.includes('web')
      ? ['template-field', 'script-block', 'inline-block']
      : ['entry-head', 'block-open', 'assignment-line', 'call', 'interpolation', 'text-block'];
    check(`${file} 包含关键语法规则`, expected.every((key) => key in repository));
  }

  const manifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
  const debuggerType = (manifest.contributes.debuggers || []).find((d) => d.type === 'nebula');
  check('登记 nebula 调试类型', !!debuggerType);
  check('调试器声明 launch 配置', !!(debuggerType && debuggerType.configurationAttributes && debuggerType.configurationAttributes.launch));
  check('只为 .n 登记断点语言',
    (manifest.contributes.breakpoints || []).length === 1
    && manifest.contributes.breakpoints[0].language === 'nebula');
  check('调试器不关联 .wn（DAP 只吃 .n）',
    !!debuggerType && Array.isArray(debuggerType.languages)
    && debuggerType.languages.length === 1 && debuggerType.languages[0] === 'nebula');
  check('声明 onDebugResolve 激活事件',
    (manifest.activationEvents || []).includes('onDebugResolve:nebula'));
  const wsSetting = ((manifest.contributes.configuration || {}).properties || {})['nebula.workspaceFolders'];
  check('声明多工作目录设置 nebula.workspaceFolders',
    !!wsSetting && wsSetting.type === 'array' && Array.isArray(wsSetting.default));
  check('声明 onDebugDynamicConfigurations 激活事件',
    (manifest.activationEvents || []).includes('onDebugDynamicConfigurations:nebula'));

  const keybindings = manifest.contributes.keybindings || [];
  check('不占用 F5 / Ctrl+F5 快捷键',
    !keybindings.some((item) => item.command === 'nebula.debugCurrentDic'),
    JSON.stringify(keybindings));
  const titleMenus = (manifest.contributes.menus || {})['editor/title'] || [];
  const titleDebug = titleMenus.find((item) => item.command === 'nebula.debugCurrentDic');
  check('标题栏调试按钮排在 Run 左侧（navigation@-2）',
    !!titleDebug && titleDebug.group === 'navigation@-2' && /editorLangId == 'nebula'/.test(titleDebug.when || ''),
    JSON.stringify(titleDebug));
  check('命令面板声明调试命令',
    (manifest.contributes.commands || []).some((item) => item.command === 'nebula.debugCurrentDic'));
  check('声明运行测试命令与激活事件',
    (manifest.contributes.commands || []).some((item) => item.command === 'nebula.runTest')
    && (manifest.activationEvents || []).includes('onCommand:nebula.runTest'));
  check('初始 launch 模板只有调试配置',
    !!debuggerType && (debuggerType.initialConfigurations || []).length
    && (debuggerType.initialConfigurations || []).every((item) => item.noDebug !== true));
  check('scopeName 与清单一致',
    manifest.contributes.grammars.every((g) => {
      const grammar = JSON.parse(fs.readFileSync(path.join(ROOT, g.path.replace(/^\.\//, '')), 'utf8'));
      return grammar.scopeName === g.scopeName;
    }));
  check('诊断码表条目不少于 50', Object.keys(diag.CODES).length >= 50,
    `实际 ${Object.keys(diag.CODES).length}`);
  check('NEB0015 带处理建议', !!diag.CODES.NEB0015 && !!diag.CODES.NEB0015.hint);
}

function diagnosticsChecks() {
  section('诊断归一化单测');
  const raw = [
    { range: { start: { line: 4, character: 3 }, end: { line: 4, character: 15 } }, severity: 2, code: 'NEB0015', source: 'nebula', message: '未定义变量' },
    { range: { start: { line: 4, character: 3 }, end: { line: 4, character: 15 } }, severity: 2, code: 'NEB0015', source: 'nebula', message: '未定义变量' },
    { range: { start: { line: 0, character: 0 }, end: { line: 0, character: 8 } }, severity: 1, code: 'NEB0010', source: 'nebula', message: '库不存在' },
    { range: { start: { line: 7, character: 0 }, end: { line: 7, character: 10 } }, severity: 2, code: 'NEB0019', source: 'nebula', message: '未使用变量' },
  ];
  const hidden = diag.normalizeDiagnostics(raw, { environmentErrors: 'hide' });
  check('重复诊断被去重', hidden.length === 2, `实际 ${hidden.length}`);
  check('环境类错误默认隐藏', hidden.every((d) => !d.isEnv));
  check('码表 hint 写进消息', hidden.some((d) => d.message.includes('处理建议：')));
  check('NEB0019 标记 Unnecessary', hidden.some((d) => d.code === 'NEB0019' && d.tags.includes(1)));

  const hinted = diag.normalizeDiagnostics(raw, { environmentErrors: 'hint' });
  const env = hinted.find((d) => d.isEnv);
  check('环境类错误可降级为提示', !!env && env.severity === 3);
  check('降级后带「环境依赖」说明', !!env && env.message.includes('环境依赖'));

  const ignored = diag.normalizeDiagnostics(raw, { environmentErrors: 'hide', ignoredCodes: ['neb0015'] });
  check('忽略码生效', ignored.length === 1 && ignored[0].code === 'NEB0019');

  const lint = diag.parseLintJson(JSON.stringify([
    { file: 'a.n', line: 5, column: 2, code: 'T3-001', severity: 'warning', message: '行太长', help: '拆成多行' },
  ]));
  check('lint --json 解析', lint.length === 1 && lint[0].range.start.line === 4 && lint[0].message.includes('拆成多行'));
}

async function processChecks() {
  section('子进程退出码处理');
  const { execFile } = require('../process');
  try {
    const ok = await execFile(process.execPath, ['-e', 'process.stdout.write("ok")']);
    check('退出码 0 正常返回', ok.stdout === 'ok' && ok.code === 0);
  } catch (error) {
    check('退出码 0 正常返回', false, error.message);
  }
  try {
    const found = await execFile(process.execPath, ['-e', 'process.stdout.write("findings");process.exit(1)']);
    check('默认放行退出码 1（lint 有发现）', found.code === 1 && found.stdout === 'findings');
  } catch (error) {
    check('默认放行退出码 1（lint 有发现）', false, error.message);
  }
  let rejected = false;
  try {
    await execFile(process.execPath, ['-e', 'process.stderr.write("boom");process.exit(2)']);
  } catch (error) {
    rejected = /退出码 2/.test(error.message) && /boom/.test(error.message);
  }
  check('退出码 2 视为失败并带上 stderr', rejected);
  let strict = false;
  try {
    await execFile(process.execPath, ['-e', 'process.exit(1)'], { allowedCodes: [0] });
  } catch (error) {
    strict = /退出码 1/.test(error.message);
  }
  check('allowedCodes 可收紧（格式化只认 0）', strict);
  let missing = false;
  try {
    await execFile('nebula-__definitely_missing_binary__.exe', []);
  } catch (error) {
    missing = /无法执行/.test(error.message);
  }
  check('ENOENT 单独报错而不是被当成成功', missing);
}

function waitFor(client, method, predicate, timeoutMs) {
  return new Promise((resolve, reject) => {
    const previous = client.onNotification;
    const timer = setTimeout(() => {
      client.onNotification = previous;
      reject(new Error(`等待 ${method} 超时`));
    }, timeoutMs || 8000);
    client.onNotification = (message) => {
      previous(message);
      if (message.method === method && (!predicate || predicate(message.params))) {
        clearTimeout(timer);
        client.onNotification = previous;
        resolve(message.params);
      }
    };
  });
}

const SAMPLE_LINES = [
  '$引入 工具库$',
  '默认名:访客',
  '',
  '[f]main',
  '如果:%未定义变量% == 1',
  '    你好，%默认名%',
  '如果尾',
  '甲:$计算 1+2$',
  '结果:$main$',
  '',
  '体:{}',
  '体:$JSON设置文本 %体% cmd 文本$',
];

async function lspChecks() {
  section('LSP 端到端（真实 nebula-cli lsp）');
  const cli = findCli();
  const file = path.join(os.tmpdir(), `nebula-smoke-${process.pid}-${Date.now()}.n`);
  const uri = `file:///${file.replace(/\\/g, '/').replace(/^\//, '')}`;
  const text = SAMPLE_LINES.join('\n');
  fs.writeFileSync(file, text, 'utf8');

  const published = [];
  const client = new LspClient({
    command: cli,
    args: ['lsp'],
    cwd: REPO,
    logger: () => {},
    onNotification: (message) => {
      if (message.method === 'textDocument/publishDiagnostics') {
        published.push(message.params);
      }
    },
    onExit: () => {},
  });

  try {
    check('启动语言服务器', client.start());
    const initialized = await client.initialize({
      processId: process.pid,
      rootUri: `file:///${REPO.replace(/\\/g, '/').replace(/^\//, '')}`,
      capabilities: {},
    });
    check('initialize 返回能力', !!(initialized && initialized.capabilities));
    check('声明 documentFormattingProvider',
      !!(initialized.capabilities && initialized.capabilities.documentFormattingProvider));
    check('声明 codeActionProvider',
      !!(initialized.capabilities && initialized.capabilities.codeActionProvider));

    const waitDiagnostics = waitFor(client, 'textDocument/publishDiagnostics');
    client.notify('textDocument/didOpen', {
      textDocument: { uri, languageId: 'nebula', version: 1, text },
    });
    const params = await waitDiagnostics;
    const codes = params.diagnostics.map((d) => d.code);
    check('推送预编译诊断', params.diagnostics.length > 0, `实际 ${params.diagnostics.length}`);
    check('包含 warning 级 NEB0015', codes.includes('NEB0015'));
    check('包含 warning 级 NEB0019', codes.includes('NEB0019'));
    check('包含环境类 NEB0010（交由插件过滤）', codes.includes('NEB0010'));

    const completion = await client.request('textDocument/completion', {
      textDocument: { uri }, position: { line: 7, character: 3 },
    });
    check('补全返回候选', Array.isArray(completion) && completion.length > 10,
      `实际 ${Array.isArray(completion) ? completion.length : '非数组'}`);

    const hover = await client.request('textDocument/hover', {
      textDocument: { uri }, position: { line: 7, character: 5 },
    });
    check('悬停返回内置函数说明', !!(hover && hover.contents && hover.contents.value));

    const symbols = await client.request('textDocument/documentSymbol', {
      textDocument: { uri }, position: { line: 0, character: 0 },
    });
    check('文档符号包含词条', Array.isArray(symbols) && symbols.some((s) => s.name === 'main'));

    const definition = await client.request('textDocument/definition', {
      textDocument: { uri }, position: { line: 8, character: 5 },
    });
    check('定义跳转到词条头', !!(definition && definition.range));

    const references = await client.request('textDocument/references', {
      textDocument: { uri }, position: { line: 8, character: 5 }, context: { includeDeclaration: true },
    });
    check('引用返回位置', Array.isArray(references) && references.length > 0);

    const prepare = await client.request('textDocument/prepareRename', {
      textDocument: { uri }, position: { line: 7, character: 1 },
    });
    check('prepareRename 返回范围', !!(prepare && prepare.range));
    const rename = await client.request('textDocument/rename', {
      textDocument: { uri }, position: { line: 7, character: 1 }, newName: '乙',
    });
    check('rename 返回 WorkspaceEdit', !!(rename && rename.changes && Object.keys(rename.changes).length));

    const signature = await client.request('textDocument/signatureHelp', {
      textDocument: { uri }, position: { line: 7, character: 5 },
    });
    check('签名帮助返回 signatures', !!(signature && signature.signatures && signature.signatures.length));

    const workspaceSymbols = await client.request('workspace/symbol', { query: 'main' });
    check('工作区符号可过滤', Array.isArray(workspaceSymbols) && workspaceSymbols.length > 0);

    // 格式化器按「源码已有缩进 → 统一 4 空格」排版：给 3 空格，期望被改成 4 空格。
    const messy = SAMPLE_LINES.slice();
    messy[5] = '  你好，%默认名%';
    client.notify('textDocument/didChange', {
      textDocument: { uri, version: 2 },
      contentChanges: [{ text: messy.join('\n') }],
    });
    const edits = await client.request('textDocument/formatting', {
      textDocument: { uri },
      position: { line: 0, character: 0 },
      options: { tabSize: 4, insertSpaces: true },
    });
    check('格式化返回 TextEdit', Array.isArray(edits) && edits.length > 0,
      `实际 ${Array.isArray(edits) ? edits.length : '非数组'}`);
    if (Array.isArray(edits) && edits.length) {
      check('格式化结果包含缩进', edits[0].newText.includes('    你好，%默认名%'));
    }

    // 快捷修复：末行 `体:$JSON设置文本 %体% cmd 文本$` 的诊断带修复数据，codeAction 应返回可直接套用的替换。
    const fixLine = SAMPLE_LINES.length - 1;
    const actions = await client.request('textDocument/codeAction', {
      textDocument: { uri },
      range: { start: { line: fixLine, character: 0 }, end: { line: fixLine, character: 0 } },
      context: { diagnostics: [] },
    });
    check('快捷修复返回 quickfix',
      Array.isArray(actions) && actions.length === 1 && actions[0].kind === 'quickfix',
      `实际 ${JSON.stringify(actions)}`);
    const fix = (((actions || [])[0] || {}).edit || {}).changes || {};
    const first = (fix[uri] || [])[0];
    check('快捷修复给出目标写法', !!(first && first.newText === '体.cmd::文本'),
      `实际 ${JSON.stringify(first)}`);

    await client.stop();
    check('正常 shutdown / exit', true);
  } catch (error) {
    check('LSP 端到端流程无异常', false, error.message);
    try {
      await client.stop();
    } catch (_) {
      // 忽略清理异常。
    }
  } finally {
    try {
      fs.unlinkSync(file);
    } catch (_) {
      // 忽略清理异常。
    }
  }
}

async function main() {
  staticChecks();
  diagnosticsChecks();
  await processChecks();
  section('扩展激活（vscode 模拟层）');
  await activation.run(check);
  section('DAP 断点调试（真实 nebula-cli dap）');
  await dapTest.run(check);
  await dapTest.runServerKeepAlive(check);
  section('断点调试全家桶');
  await breakpointTest.run(check);
  await lspChecks();
  console.log(`\n结果：${passed} 通过，${failed} 失败`);
  process.exitCode = failed ? 1 : 0;
}

main().catch((error) => {
  console.error(`冒烟测试异常：${error.stack || error.message}`);
  process.exitCode = 1;
});
