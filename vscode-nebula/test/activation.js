'use strict';

// 用一层极简的 vscode 模拟加载 extension.js，验证：
//   - activate 能注册全部 provider / 命令 / 事件
//   - 真实 nebula-cli lsp 启动后，预编译诊断能落到 DiagnosticCollection
// 由 smoke.js 调用，不依赖 VS Code 或 npm 包。

const path = require('path');

const REPO = path.resolve(__dirname, '..', '..');

class Position {
  constructor(line, character) {
    this.line = line;
    this.character = character;
  }
}

class Range {
  constructor(a, b, c, d) {
    if (a instanceof Position) {
      this.start = a;
      this.end = b;
    } else {
      this.start = new Position(a, b);
      this.end = new Position(c, d);
    }
  }
  get isEmpty() {
    return this.start.line === this.end.line && this.start.character === this.end.character;
  }
}

class Diagnostic {
  constructor(range, message, severity) {
    this.range = range;
    this.message = message;
    this.severity = severity;
  }
}

class Disposable {
  dispose() {}
}

function disposable() {
  return new Disposable();
}

function sampleDocument() {
  const lines = [
    '$引入 工具库$',
    '默认名:访客',
    '',
    '[f]main',
    '如果:%未定义变量% == 1',
    '    你好，%默认名%',
    '如果尾',
    '甲:$计算 1+2$',
    '',
  ];
  const text = lines.join('\n');
  return {
    languageId: 'nebula',
    version: 1,
    isDirty: false,
    uri: { scheme: 'file', fsPath: path.join(REPO, 'dev', 'host-runtime', 'pkg', '__vscode_mock.n'), toString: () => 'file:///mock.n' },
    getText: () => text,
    get lineCount() { return lines.length; },
    lineAt: (line) => ({ text: lines[line] || '' }),
    positionAt: (offset) => new Position(0, offset),
  };
}

/** 已落盘的 .n 文档：调试入口只接受这种，额外带 save 计数方便断言「启动前保存」。 */
function fileDocument(fsPath) {
  return {
    languageId: 'nebula',
    version: 1,
    isDirty: false,
    saveCalls: 0,
    uri: {
      scheme: 'file',
      fsPath,
      toString: () => `file:///${fsPath.replace(/\\/g, '/')}`,
    },
    getText: () => '',
    lineCount: 1,
    lineAt: () => ({ text: '' }),
    positionAt: (offset) => new Position(0, offset),
    async save() {
      this.saveCalls += 1;
      this.isDirty = false;
      return true;
    },
  };
}

function makeVscodeMock(state) {
  const defaults = {
    'cliPath': '',
    'lsp.enabled': true,
    'diagnostics.enabled': true,
    'diagnostics.trigger': 'onType',
    'diagnostics.environmentErrors': 'hide',
    'diagnostics.ignoredCodes': [],
    'format.provider': 'auto',
    'trace.server': 'off',
  };
  const completionKinds = {};
  [
    'Text', 'Method', 'Function', 'Constructor', 'Field', 'Variable', 'Class', 'Interface',
    'Module', 'Property', 'Unit', 'Value', 'Enum', 'Keyword', 'Snippet', 'Color', 'File',
    'Reference', 'Folder', 'EnumMember', 'Constant', 'Struct', 'Event', 'Operator', 'TypeParameter',
  ].forEach((name, index) => { completionKinds[name] = index; });
  const symbolKinds = {};
  [
    'File', 'Module', 'Namespace', 'Package', 'Class', 'Method', 'Property', 'Field',
    'Constructor', 'Enum', 'Interface', 'Function', 'Variable', 'Constant', 'String', 'Number',
    'Boolean', 'Array', 'Object', 'Key', 'Null', 'EnumMember', 'Struct', 'Event', 'Operator',
    'TypeParameter',
  ].forEach((name, index) => { symbolKinds[name] = index; });

  return {
    Position,
    Range,
    Diagnostic,
    DiagnosticSeverity: { Error: 0, Warning: 1, Information: 2, Hint: 3 },
    CompletionItemKind: completionKinds,
    SymbolKind: symbolKinds,
    CodeActionKind: { QuickFix: 'quickfix' },
    ConfigurationTarget: { Global: 1 },
    StatusBarAlignment: { Right: 2 },
    Uri: {
      file: (fsPath) => ({ fsPath, toString: () => `file:///${String(fsPath).replace(/\\/g, '/')}` }),
      parse: (value) => ({ toString: () => value }),
    },
    CompletionItem: class { constructor(label, kind) { this.label = label; this.kind = kind; } },
    Hover: class { constructor(contents, range) { this.contents = contents; this.range = range; } },
    MarkdownString: class { constructor(value) { this.value = value; } },
    Location: class { constructor(uri, range) { this.uri = uri; this.range = range; } },
    TextEdit: { replace: (range, newText) => ({ range, newText }) },
    WorkspaceEdit: class { constructor() { this.changes = []; } set(uri, edits) { this.changes.push([uri, edits]); } },
    DocumentSymbol: class { constructor(name, detail, kind, range, selectionRange) { Object.assign(this, { name, detail, kind, range, selectionRange }); } },
    SymbolInformation: class { constructor(name, kind, containerName, location) { Object.assign(this, { name, kind, containerName, location }); } },
    SignatureHelp: class { constructor() { this.signatures = []; } },
    SignatureInformation: class { constructor(label, documentation) { this.label = label; this.documentation = documentation; } },
    CodeAction: class { constructor(title, kind) { this.title = title; this.kind = kind; } },
    window: {
      createOutputChannel: () => ({ appendLine: () => {}, show: () => {}, dispose: () => {} }),
      createStatusBarItem: () => ({ text: '', tooltip: '', command: '', show: () => {}, dispose: () => {} }),
      showInformationMessage: () => Promise.resolve(),
      showWarningMessage: () => Promise.resolve(),
      showErrorMessage: () => Promise.resolve(),
      activeTextEditor: undefined,
    },
    workspace: {
      workspaceFolders: [{ uri: { fsPath: REPO, toString: () => `file:///${REPO.replace(/\\/g, '/')}` }, name: 'rust-nebula' }],
      textDocuments: [sampleDocument()],
      getWorkspaceFolder: () => undefined,
      getConfiguration: () => ({
        get: (key, fallback) => (key in defaults ? defaults[key] : fallback),
        update: () => Promise.resolve(),
      }),
      onDidOpenTextDocument: disposable,
      onDidChangeTextDocument: disposable,
      onDidSaveTextDocument: disposable,
      onDidCloseTextDocument: disposable,
      onDidChangeConfiguration: disposable,
    },
    languages: {
      createDiagnosticCollection: (name) => ({
        set: (uri, diagnostics) => state.diagnostics.push({ name, uri, diagnostics }),
        delete: () => {},
        clear: () => {},
        dispose: () => {},
      }),
      registerCompletionItemProvider: (...args) => { state.providers.push(args[args.length - 1]); return disposable(); },
      registerHoverProvider: () => { state.providers.push('hover'); return disposable(); },
      registerDefinitionProvider: () => { state.providers.push('definition'); return disposable(); },
      registerReferenceProvider: () => { state.providers.push('references'); return disposable(); },
      registerDocumentSymbolProvider: () => { state.providers.push('documentSymbol'); return disposable(); },
      registerWorkspaceSymbolProvider: () => { state.providers.push('workspaceSymbol'); return disposable(); },
      registerRenameProvider: () => { state.providers.push('rename'); return disposable(); },
      registerSignatureHelpProvider: () => { state.providers.push('signatureHelp'); return disposable(); },
      registerDocumentFormattingEditProvider: () => { state.providers.push('formatting'); return disposable(); },
      registerCodeActionsProvider: () => { state.providers.push('codeActions'); return disposable(); },
    },
    commands: {
      registerCommand: (name, handler) => { state.commands[name] = handler; return disposable(); },
      executeCommand: () => Promise.resolve(),
    },
    debug: {
      registerDebugAdapterDescriptorFactory: (type) => { state.debug.push(`adapter:${type}`); return disposable(); },
      registerDebugConfigurationProvider: (type, provider, triggerKind) => {
        state.debug.push(`config:${type}`);
        state.debugProviders.push({ type, provider, triggerKind });
        if (typeof provider.resolveDebugConfiguration === 'function') {
          state.debugConfigProvider = provider;
        }
        return disposable();
      },
      onDidStartDebugSession: disposable,
      onDidTerminateDebugSession: disposable,
      startDebugging: (folder, config) => {
        state.debugStarts += 1;
        state.lastDebugConfig = config;
        return Promise.resolve(true);
      },
    },
    DebugConfigurationProviderTriggerKind: { Initial: 1, Dynamic: 2 },
    DebugAdapterExecutable: class {
      constructor(command, args, options) {
        Object.assign(this, { command, args, options });
      }
    },
  };
}

function waitFor(condition, timeoutMs) {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const tick = () => {
      if (condition()) {
        resolve();
      } else if (Date.now() - started > timeoutMs) {
        reject(new Error('等待条件超时'));
      } else {
        setTimeout(tick, 100);
      }
    };
    tick();
  });
}

async function run(report) {
  const Module = require('module');
  const originalLoad = Module._load;
  const state = {
    diagnostics: [], providers: [], commands: {}, debug: [],
    debugProviders: [], debugStarts: 0, lastDebugConfig: null,
  };
  const vscodeMock = makeVscodeMock(state);
  Module._load = function (request, parent, isMain) {
    if (request === 'vscode') {
      return vscodeMock;
    }
    return originalLoad.call(this, request, parent, isMain);
  };

  let extension;
  try {
    const extensionPath = require.resolve('../extension');
    delete require.cache[extensionPath];
    extension = require(extensionPath);
    const context = { subscriptions: [] };
    extension.activate(context);
    report('activate 未抛异常', true);
    report('注册全部 10 类 provider', state.providers.length >= 10, `实际 ${state.providers.length}`);
    report('注册 7 个公开命令',
      ['nebula.restartServer', 'nebula.formatDocument', 'nebula.lintDocument', 'nebula.checkDocument',
        'nebula.debugCurrentDic', 'nebula.runCurrentDic', 'nebula.showServerOutput']
        .every((name) => typeof state.commands[name] === 'function'));
    report('注册内部忽略码命令', typeof state.commands['nebula.ignoreCode'] === 'function');
    report('注册 DAP 适配器与配置提供器',
      state.debug.includes('adapter:nebula') && state.debug.includes('config:nebula'));
    report('注册动态配置提供器（没有 launch.json 也能选）',
      state.debugProviders.some((item) => item.type === 'nebula' && item.triggerKind === 2),
      JSON.stringify(state.debugProviders.map((item) => item.triggerKind)));
    report('订阅生命周期资源', context.subscriptions.length >= 17, `实际 ${context.subscriptions.length}`);

    vscodeMock.window.activeTextEditor = {
      document: { languageId: 'nebula', uri: { scheme: 'untitled', fsPath: '' }, getText: () => '' },
    };
    await state.commands['nebula.debugCurrentDic']();
    report('untitled 文档不会启动 DAP 会话', state.debugStarts === 0,
      `实际启动 ${state.debugStarts} 次`);

    // F5 场景：没有 launch.json 时 VS Code 传空壳配置，插件用当前 .n 补齐。
    const dicDoc = fileDocument(path.join(REPO, 'dev', 'host-runtime', 'pkg', '主词库', 'main.n'));
    vscodeMock.window.activeTextEditor = { document: dicDoc };
    const resolved = await state.debugConfigProvider.resolveDebugConfiguration(undefined, {});
    report('F5 空壳配置补齐 program', !!resolved && resolved.program === dicDoc.uri.fsPath,
      JSON.stringify(resolved));
    report('F5 默认停在首行（完整调试）', !!resolved && resolved.stopOnEntry === true);
    report('F5 空壳配置带触发词与 cwd',
      !!resolved && resolved.trigger === 'main' && resolved.cwd === REPO);

    const runResolved = await state.debugConfigProvider.resolveDebugConfiguration(undefined, { noDebug: true });
    report('Ctrl+F5 空壳配置保留 noDebug', !!runResolved && runResolved.noDebug === true);

    dicDoc.isDirty = true;
    await state.commands['nebula.debugCurrentDic']();
    report('启动前自动保存词库', dicDoc.saveCalls === 1, `实际保存 ${dicDoc.saveCalls} 次`);
    report('调试命令启动 DAP 会话',
      !!state.lastDebugConfig && state.lastDebugConfig.program === dicDoc.uri.fsPath
      && !state.lastDebugConfig.noDebug);

    await state.commands['nebula.runCurrentDic']();
    report('运行命令走 noDebug', !!state.lastDebugConfig && state.lastDebugConfig.noDebug === true);
    report('运行会话不在首行暂停', !!state.lastDebugConfig && state.lastDebugConfig.stopOnEntry === false);
    vscodeMock.window.activeTextEditor = undefined;

    const wnConfig = { type: 'nebula', request: 'launch', name: '网页词库', program: '/tmp/a.wn' };
    report('.wn 调试配置被拒绝',
      (await state.debugConfigProvider.resolveDebugConfiguration(undefined, wnConfig)) === undefined);
    report('替换变量后仍拒绝 .wn',
      state.debugConfigProvider.resolveDebugConfigurationWithSubstitutedVariables(undefined, wnConfig) === undefined);
    report('替换变量后放行 .n',
      state.debugConfigProvider.resolveDebugConfigurationWithSubstitutedVariables(undefined, {
        type: 'nebula', request: 'launch', name: '词库', program: '/tmp/a.n',
      }).program === '/tmp/a.n');

    await waitFor(() => state.diagnostics.length > 0, 15000);
    const batch = state.diagnostics[state.diagnostics.length - 1];
    report('预编译诊断落到问题集合', batch.diagnostics.length > 0, `实际 ${batch.diagnostics.length}`);
    report('环境类 NEB0010 被过滤',
      batch.diagnostics.every((item) => item.code !== 'NEB0010'));
    report('警告带有码表处理建议',
      batch.diagnostics.some((item) => String(item.message).includes('处理建议：')));
    report('诊断带诊断码', batch.diagnostics.every((item) => !!item.code));
  } catch (error) {
    report('扩展激活流程无异常', false, error.message);
  } finally {
    if (extension && typeof extension.deactivate === 'function') {
      await extension.deactivate();
    }
    Module._load = originalLoad;
  }
}

module.exports = { run };
