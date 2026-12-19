'use strict';

const vscode = require('vscode');
const fs = require('fs');
const os = require('os');
const path = require('path');
const LspClient = require('./lsp-client');
const diag = require('./diagnostics');
const { execFile: runProcess } = require('./process');

const LANG_IDS = new Set(['nebula', 'nebula-web']);
const EXT_BY_LANG = { nebula: '.n', 'nebula-web': '.wn' };

// LSP 的数字枚举比 vscode 的同名枚举大 1，必须显式换算。
const COMPLETION_KINDS = [
  'Text', 'Method', 'Function', 'Constructor', 'Field', 'Variable', 'Class', 'Interface',
  'Module', 'Property', 'Unit', 'Value', 'Enum', 'Keyword', 'Snippet', 'Color', 'File',
  'Reference', 'Folder', 'EnumMember', 'Constant', 'Struct', 'Event', 'Operator', 'TypeParameter',
];
const SYMBOL_KINDS = [
  'File', 'Module', 'Namespace', 'Package', 'Class', 'Method', 'Property', 'Field',
  'Constructor', 'Enum', 'Interface', 'Function', 'Variable', 'Constant', 'String', 'Number',
  'Boolean', 'Array', 'Object', 'Key', 'Null', 'EnumMember', 'Struct', 'Event', 'Operator',
  'TypeParameter',
];

let output;
let testOutput;
let status;
let lspDiagnostics;
let toolDiagnostics;
let client = null;
let serverReady = false;
let starting = null;
let retryCount = 0;
let retryTimer = null;
let disposed = false;
let debugSessions = 0;

// 语言服务器运行副本：Windows 下正在运行的 exe 会被系统锁定，cargo 重建时无法覆盖
// target/release。启动前把可执行文件复制到临时目录运行，源文件保持可写；源文件
// 变化（重建完成）后自动热重启，换成新副本。
let watchedExec = null;
let watchedStamp = '';
let hotTimer = null;
let hotRestarting = false;

const openUris = new Map(); // uri 字符串 -> TextDocument
const pendingChanges = new Map(); // uri 字符串 -> timer
const publishOnce = new Set(); // 允许下一次 publishDiagnostics 落盘的 uri

function cfg() {
  return vscode.workspace.getConfiguration('nebula');
}

function log(message) {
  if (output) {
    output.appendLine(`[${new Date().toLocaleTimeString()}] ${message}`);
  }
}

function trace(message) {
  if (cfg().get('trace.server', 'off') !== 'off') {
    log(message);
  }
}

function isNebula(document) {
  return !!document && LANG_IDS.has(document.languageId);
}

function uriOf(document) {
  return document.uri.toString();
}

function extOf(document) {
  return EXT_BY_LANG[document.languageId] || '.n';
}

let wsFoldersCache = { key: '', roots: [] };

/**
 * 有效工作目录列表：优先使用 `nebula.workspaceFolders`（可设置多个目录，支持
 * `${workspaceFolder}` 与相对第一个 VS Code 工作区文件夹的路径）；未配置时使用
 * VS Code 已打开的全部工作区文件夹。结果按配置缓存，避免每次操作重复遍历。
 */
function workspaceFolders() {
  const vsFolders = vscode.workspace.workspaceFolders || [];
  const configured = cfg().get('workspaceFolders', []);
  const base = vsFolders.length ? vsFolders[0].uri.fsPath : process.cwd();
  const key = JSON.stringify({
    vs: vsFolders.map((f) => f.uri.fsPath),
    configured: Array.isArray(configured) ? configured : [],
  });
  if (wsFoldersCache.key === key) {
    return wsFoldersCache.roots;
  }
  let roots = [];
  if (Array.isArray(configured) && configured.length) {
    const seen = new Set();
    for (const item of configured) {
      if (typeof item !== 'string') {
        continue;
      }
      let raw = item.trim();
      if (!raw) {
        continue;
      }
      raw = raw.replace(/\$\{workspaceFolder\}/g, base);
      const abs = path.normalize(path.isAbsolute(raw) ? raw : path.resolve(base, raw));
      const dedupe = process.platform === 'win32' ? abs.toLowerCase() : abs;
      if (seen.has(dedupe)) {
        continue;
      }
      seen.add(dedupe);
      roots.push(abs);
    }
  }
  if (!roots.length) {
    roots = vsFolders.map((f) => f.uri.fsPath);
  }
  wsFoldersCache = { key, roots };
  return roots;
}

function workspaceRoot() {
  const roots = workspaceFolders();
  return roots.length ? roots[0] : undefined;
}

function clearWorkspaceCaches() {
  wsFoldersCache = { key: '', roots: [] };
  cliCache = null;
}

let cliCache = null;

/**
 * 候选可执行文件名：发布态是启动器 `nebula.exe`（已透传 lsp / lint / fmt / dap），
 * 开发态是 cargo 产物 `nebula-launcher`。
 * 刻意不再认 `nebula-cli`：那个 bin 目标已删除，凡是还留在 target/ 里的都是与当前源码
 * 脱节的陈旧产物（实测会让 LSP 不推送诊断），留着只会让人误判成"插件坏了"。
 */
function cliNames() {
  return process.platform === 'win32'
    ? ['nebula.exe', 'nebula-launcher.exe']
    : ['nebula', 'nebula-launcher'];
}

function isFile(file) {
  try {
    return fs.statSync(file).isFile();
  } catch {
    return false;
  }
}

/** 源文件的版本标记：修改时间 + 字节数；读不到时返回 null（重建途中被临时移走）。 */
function fileStamp(file) {
  try {
    const stat = fs.statSync(file);
    return `${stat.mtimeMs}:${stat.size}`;
  } catch {
    return null;
  }
}

function copyRoot() {
  return path.join(os.tmpdir(), 'nebula-lsp');
}

/** 清掉除当前副本外的旧目录；旧进程还在用时删除会失败，忽略即可。 */
function pruneCopies(keep) {
  let names;
  try {
    names = fs.readdirSync(copyRoot());
  } catch {
    return;
  }
  for (const name of names) {
    const dir = path.join(copyRoot(), name);
    if (dir === keep) {
      continue;
    }
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch (_) {
      // 正在运行的旧副本会锁住 exe，下次启动再清理。
    }
  }
}

/**
 * 返回可安全运行的可执行文件路径。
 *
 * Windows 下运行中的 exe 不能被覆盖，直接 spawn `target/release/nebula-launcher.exe`
 * 会让 `cargo build` 一直报「文件被占用」。这里按「修改时间 + 大小」复制一份到临时
 * 目录再运行，源文件随即可被重建；同一版本只复制一次。
 */
function prepareExecutable(exe) {
  if (process.platform !== 'win32' || !exe) {
    return exe;
  }
  const stamp = fileStamp(exe);
  if (!stamp) {
    return exe;
  }
  const base = path.basename(exe, path.extname(exe));
  const dir = path.join(copyRoot(), `${base}-${stamp.replace(/[^0-9A-Za-z._-]/g, '_')}`);
  const copy = path.join(dir, path.basename(exe));
  let valid = false;
  try {
    valid = fs.statSync(copy).size === fs.statSync(exe).size;
  } catch (_) {
    valid = false;
  }
  if (!valid) {
    const tmp = `${copy}.${process.pid}.tmp`;
    try {
      fs.mkdirSync(dir, { recursive: true });
      fs.copyFileSync(exe, tmp);
      try {
        fs.renameSync(tmp, copy);
      } catch (_) {
        // 另一路（如 lint）刚好先复制好了，直接用它的结果。
        fs.rmSync(tmp, { force: true });
      }
    } catch (error) {
      log(`复制语言服务器失败，直接运行原文件：${error.message}`);
      return exe;
    }
    if (!isFile(copy)) {
      return exe;
    }
  }
  pruneCopies(dir);
  return copy;
}

/** 盯住源可执行文件；重建完成（mtime / 大小变化）后自动热重启语言服务器。 */
function watchExecutable(exe) {
  if (disposed || !exe || watchedExec === exe) {
    return;
  }
  stopWatchingExecutable();
  watchedExec = exe;
  watchedStamp = fileStamp(exe) || '';
  try {
    fs.watchFile(exe, { interval: 1200 }, (curr) => {
      const stamp = curr && curr.mtimeMs ? `${curr.mtimeMs}:${curr.size}` : '';
      if (!stamp || stamp === watchedStamp) {
        return;
      }
      watchedStamp = stamp;
      log(`检测到语言服务器更新：${exe}`);
      scheduleHotRestart();
    });
  } catch (error) {
    log(`无法监听语言服务器更新：${error.message}`);
  }
}

function stopWatchingExecutable() {
  if (watchedExec) {
    try {
      fs.unwatchFile(watchedExec);
    } catch (_) {
      // 已经退出或路径失效，忽略。
    }
  }
  watchedExec = null;
  watchedStamp = '';
}

function scheduleHotRestart() {
  if (hotTimer) {
    clearTimeout(hotTimer);
  }
  hotTimer = setTimeout(() => {
    hotTimer = null;
    hotRestart();
  }, 600);
  if (hotTimer.unref) {
    hotTimer.unref();
  }
}

/** 用新副本替换旧语言服务器，编辑器里的诊断 / 补全不需要重开窗口。 */
async function hotRestart() {
  if (disposed || hotRestarting || !cfg().get('lsp.enabled', true)) {
    return;
  }
  if (starting) {
    // 首次启动还没完成，等它落地后再换新版本。
    scheduleHotRestart();
    return;
  }
  hotRestarting = true;
  try {
    if (client) {
      try {
        await client.stop();
      } catch (_) {
        // 旧进程可能刚好退出，继续启动新副本。
      }
    }
    client = null;
    serverReady = false;
    retryCount = 0;
    openUris.clear();
    updateStatus();
    await ensureServer();
    log('语言服务器已热更新');
  } catch (error) {
    log(`语言服务器热更新失败：${error.message}`);
  } finally {
    hotRestarting = false;
  }
}

/** 在 PATH 里找同名可执行文件，命中返回完整路径。 */
function onPath(name) {
  for (const dir of (process.env.PATH || '').split(path.delimiter)) {
    if (!dir) {
      continue;
    }
    const candidate = path.join(dir, name);
    if (isFile(candidate)) {
      return candidate;
    }
  }
  return null;
}

/**
 * 定位可执行文件。发布态只有 `nebula.exe` 一个：它自己透传 lsp / lint / fmt / dap，
 * 启动时还会把同目录 nebula.dll 的完整路径写进 `NEBULA_PATH`（给 MC 模组等外部宿主加载）。
 * 所以优先用 NEBULA_PATH 反推同目录的启动器，其次才是开发态的 target/ 与 PATH。
 * 全都找不到就抛错并列出找过的位置——别把裸名丢给 spawn 换一句没头没脑的 ENOENT。
 */
function findCli() {
  // 命中缓存后只 stat 一个文件，不再反复遍历多个工作目录与候选子目录。
  if (cliCache && isFile(cliCache)) {
    return cliCache;
  }
  const tried = [];
  const pick = (candidate) => {
    if (!candidate) {
      return null;
    }
    tried.push(candidate);
    return isFile(candidate) ? candidate : null;
  };

  // ① 显式配置
  const configured = pick(cfg().get('cliPath', ''));
  if (configured) {
    cliCache = configured;
    return configured;
  }

  // ② NEBULA_CLI：直接指向可执行文件
  const fromEnv = pick(process.env.NEBULA_CLI);
  if (fromEnv) {
    cliCache = fromEnv;
    return fromEnv;
  }

  // ③ 工作区与扩展自身所在仓库（开发态：cargo build 的产物）。本地构建必须压过 ④ 的
  // 全局安装，否则改完代码会一直跑系统上的旧 nebula.exe。只看工作区不够——用户可能只
  // 打开单个 .n 文件（没有 workspaceFolders），这时按扩展目录的上一级（仓库根）找。
  const roots = workspaceFolders().slice();
  roots.push(path.resolve(__dirname, '..'));
  const subdirs = ['target/release', 'target/debug', 'dist/win', 'dist/linux', 'dist/mac', 'dist', ''];
  for (const root of roots) {
    for (const subdir of subdirs) {
      for (const name of cliNames()) {
        const hit = pick(subdir ? path.join(root, subdir, name) : path.join(root, name));
        if (hit) {
          cliCache = hit;
          return hit;
        }
      }
    }
  }

  // ④ NEBULA_PATH：启动器写下的 nebula.dll 完整路径，dll 与启动器同目录。
  // 发布态用户的工作区里没有 target/，靠这一档命中已安装的 nebula.exe。
  // 打包目录可能把 exe 与 dll 分开放（dist/nebula.exe + dist/win/nebula.dll），所以再往上一级找。
  if (process.env.NEBULA_PATH) {
    const dir = path.dirname(process.env.NEBULA_PATH);
    for (const base of [dir, path.dirname(dir)]) {
      for (const name of cliNames()) {
        const hit = pick(path.join(base, name));
        if (hit) {
          cliCache = hit;
          return hit;
        }
      }
    }
  }

  // ⑤ PATH
  for (const name of cliNames()) {
    const hit = onPath(name);
    if (hit) {
      cliCache = hit;
      return hit;
    }
  }

  throw new Error(
    '找不到 nebula 可执行文件。先运行一次 nebula.exe 让它写入 NEBULA_PATH，'
    + '或设置 nebula.cliPath / 环境变量 NEBULA_CLI。'
    + `已查找 ${tried.length} 处：${tried.slice(0, 6).join('、')}${tried.length > 6 ? ' …' : ''}`,
  );
}

function updateStatus() {
  if (!status) {
    return;
  }
  const enabled = cfg().get('lsp.enabled', true);
  if (debugSessions > 0) {
    status.text = '$(debug-alt) Nebula';
    status.tooltip = 'Nebula 调试会话进行中（点击查看日志）';
    status.command = 'nebula.showServerOutput';
    status.show();
    return;
  }
  if (serverReady) {
    status.text = '$(check) Nebula';
    status.tooltip = 'Nebula 语言服务器已连接（点击查看日志）';
  } else if (!enabled) {
    status.text = '$(circle-slash) Nebula';
    status.tooltip = '语言服务器已禁用，正在使用命令行兜底（点击查看日志）';
  } else {
    status.text = '$(warning) Nebula';
    status.tooltip = 'Nebula 语言服务器未连接，正在使用命令行兜底（点击查看日志）';
  }
  status.command = 'nebula.showServerOutput';
  status.show();
}

function severityOf(level) {
  switch (Number(level)) {
    case 1: return vscode.DiagnosticSeverity.Error;
    case 2: return vscode.DiagnosticSeverity.Warning;
    case 3: return vscode.DiagnosticSeverity.Information;
    default: return vscode.DiagnosticSeverity.Hint;
  }
}

function lspRange(range) {
  const start = (range && range.start) || { line: 0, character: 0 };
  const end = (range && range.end) || start;
  return new vscode.Range(
    Math.max(0, start.line || 0), Math.max(0, start.character || 0),
    Math.max(0, end.line || 0), Math.max(0, end.character || 0)
  );
}

function descriptorsToDiagnostics(document, descriptors) {
  return descriptors.map((item) => {
    let range = lspRange(item.range);
    // lint / 编译检测只有行列、没有长度：把波浪线铺满整行，避免只剩一个零宽标记。
    if (range.isEmpty && range.start.line < document.lineCount) {
      const text = document.lineAt(range.start.line).text;
      range = new vscode.Range(range.start.line, range.start.character, range.start.line, text.length);
    }
    const diagnostic = new vscode.Diagnostic(range, item.message, severityOf(item.severity));
    diagnostic.source = item.source || 'nebula';
    if (item.code) {
      diagnostic.code = item.code;
    }
    if (item.tags && item.tags.length) {
      diagnostic.tags = item.tags;
    }
    return diagnostic;
  });
}

function currentDiagnosticsOptions() {
  return {
    environmentErrors: cfg().get('diagnostics.environmentErrors', 'hide'),
    ignoredCodes: cfg().get('diagnostics.ignoredCodes', []),
    maxCount: 300,
  };
}

function handleNotification(message) {
  const method = message.method || '';
  if (method === 'textDocument/publishDiagnostics') {
    const params = message.params || {};
    if (!params.uri) {
      return;
    }
    const uri = vscode.Uri.parse(params.uri);
    if (!cfg().get('diagnostics.enabled', true)) {
      lspDiagnostics.delete(uri);
      return;
    }
    if (cfg().get('diagnostics.trigger', 'onType') === 'onSave' && !publishOnce.has(params.uri)) {
      return;
    }
    publishOnce.delete(params.uri);
    const descriptors = diag.normalizeDiagnostics(params.diagnostics, currentDiagnosticsOptions());
    const document = openUris.get(params.uri) || vscode.workspace.textDocuments.find((d) => d.uri.toString() === params.uri);
    lspDiagnostics.set(uri, descriptorsToDiagnostics(document || { lineCount: 0, lineAt: () => ({ text: '' }) }, descriptors));
    trace(`publishDiagnostics ${params.uri}：${descriptors.length} 条`);
    return;
  }
  if (method === 'window/logMessage' || method === 'window/showMessage') {
    const params = message.params || {};
    log(`[server] ${params.message || ''}`);
    return;
  }
  trace(`通知：${method}`);
}

function onServerExit(code, signal) {
  serverReady = false;
  updateStatus();
  if (disposed || !cfg().get('lsp.enabled', true)) {
    return;
  }
  log(`语言服务器意外退出（code=${code} signal=${signal || ''}）`);
  if (retryCount >= 3) {
    vscode.window.showWarningMessage(
      'Nebula 语言服务器多次退出，已停止自动重启；可用「Nebula: 重启语言服务器」手动恢复。'
    );
    return;
  }
  retryCount += 1;
  if (retryTimer) {
    clearTimeout(retryTimer);
  }
  retryTimer = setTimeout(() => {
    retryTimer = null;
    ensureServer().catch((error) => log(`自动重启失败：${error.message}`));
  }, 1000 * retryCount);
  if (retryTimer.unref) {
    retryTimer.unref();
  }
}

function sendDidOpen(document) {
  if (!client || !serverReady) {
    return;
  }
  const uri = uriOf(document);
  publishOnce.add(uri);
  openUris.set(uri, document);
  client.notify('textDocument/didOpen', {
    textDocument: {
      uri,
      languageId: 'nebula',
      version: document.version,
      text: document.getText(),
    },
  });
  trace(`didOpen ${uri}`);
}

/** 请求前先把缓存的改动刷给服务端，保证补全/跳转用的是最新文本。 */
function syncDocument(document) {
  if (!client || !serverReady) {
    return;
  }
  const uri = uriOf(document);
  if (!openUris.has(uri)) {
    sendDidOpen(document);
    return;
  }
  const pending = pendingChanges.get(uri);
  if (pending) {
    clearTimeout(pending.timer);
    pendingChanges.delete(uri);
  }
  client.notify('textDocument/didChange', {
    textDocument: { uri, version: document.version },
    contentChanges: [{ text: document.getText() }],
  });
  trace(`didChange ${uri} v${document.version}`);
}

function scheduleChange(document) {
  if (!isNebula(document) || !serverReady) {
    return;
  }
  const uri = uriOf(document);
  const previous = pendingChanges.get(uri);
  if (previous) {
    clearTimeout(previous.timer);
  }
  const delay = cfg().get('diagnostics.trigger', 'onType') === 'onType' ? 180 : 400;
  const timer = setTimeout(() => {
    pendingChanges.delete(uri);
    if (openUris.has(uri)) {
      syncDocument(document);
    }
  }, delay);
  if (timer.unref) {
    timer.unref();
  }
  pendingChanges.set(uri, { timer });
}

async function ensureServer() {
  if (serverReady && client && client.state === 'ready') {
    return client;
  }
  if (!cfg().get('lsp.enabled', true)) {
    throw new Error('语言服务器已在设置中禁用');
  }
  if (starting) {
    return starting;
  }
  starting = (async () => {
    const source = findCli();
    const exe = prepareExecutable(source);
    const c = new LspClient({
      command: exe,
      args: ['lsp'],
      cwd: workspaceRoot(),
      logger: (text) => log(text.replace(/\r?\n$/, '')),
      onNotification: handleNotification,
      onExit: onServerExit,
    });
    client = c;
    log(`启动语言服务器：${exe} lsp${source !== exe ? `（源 ${source}）` : ''}`);
    if (!c.start()) {
      throw new Error(`无法启动 ${exe}`);
    }
    watchExecutable(source);
    const roots = workspaceFolders();
    const root = roots.length ? roots[0] : undefined;
    await c.initialize({
      processId: process.pid,
      rootUri: root ? vscode.Uri.file(root).toString() : null,
      rootPath: root || null,
      capabilities: {
        workspace: { workspaceFolders: true },
        textDocument: { synchronization: { dynamicRegistration: false, willSave: false } },
      },
      workspaceFolders: roots.map((dir) => ({
        uri: vscode.Uri.file(dir).toString(),
        name: path.basename(dir),
      })),
    });
    serverReady = true;
    retryCount = 0;
    for (const document of vscode.workspace.textDocuments) {
      if (isNebula(document)) {
        sendDidOpen(document);
      }
    }
    updateStatus();
    return c;
  })().catch((error) => {
    serverReady = false;
    updateStatus();
    log(`语言服务器启动失败：${error.message}（请检查 nebula.cliPath 或先构建 nebula-launcher）`);
    throw error;
  }).finally(() => {
    starting = null;
  });
  return starting;
}

async function lspRequest(method, params, document) {
  await ensureServer();
  if (!serverReady || !client) {
    throw new Error('语言服务器不可用');
  }
  if (document) {
    syncDocument(document);
  }
  return client.request(method, params);
}

async function requestOr(method, params, document, fallback) {
  try {
    trace(`请求 ${method}`);
    return await lspRequest(method, params, document);
  } catch (error) {
    log(`${method} 失败：${error.message}`);
    return fallback;
  }
}

// ---------------------------------------------------------------------------
// 通用进程调用（lint / 编译检测 / 格式化兜底）
// ---------------------------------------------------------------------------

function execFile(exe, args, options) {
  // 走运行副本，避免 lint / fmt 这类一次性子进程短暂锁住 target 里的 exe。
  return runProcess(prepareExecutable(exe), args, { cwd: workspaceRoot(), ...(options || {}) });
}

function targetPathFor(document) {
  if (document.uri.scheme === 'file' && !document.isDirty) {
    return { file: document.uri.fsPath, temporary: false };
  }
  const file = path.join(
    os.tmpdir(),
    `nebula-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}${extOf(document)}`
  );
  fs.writeFileSync(file, document.getText(), 'utf8');
  return { file, temporary: true };
}

function cleanupTemporary(target) {
  if (target.temporary) {
    try {
      fs.unlinkSync(target.file);
    } catch (_) {
      // 已经被清理或权限问题，忽略。
    }
  }
}

/** 格式化必须走临时文件：nebula-cli fmt 会写回原文件，
 *  直接传编辑器里的真实路径会绕过 VS Code 的撤销栈。 */
function tempTargetFor(document) {
  const file = path.join(
    os.tmpdir(),
    `nebula-fmt-${process.pid}-${Date.now()}-${Math.random().toString(16).slice(2)}${extOf(document)}`
  );
  fs.writeFileSync(file, document.getText(), 'utf8');
  return { file, temporary: true };
}

const ENV_MESSAGE = /库不存在|引入目标越界|越界|资源加载失败|扩展加载失败|依赖不满足/;

async function runLint(document) {
  const target = targetPathFor(document);
  try {
    const args = ['lint', '--json'];
    if (document.languageId === 'nebula-web') {
      args.push('--web');
    }
    args.push(target.file);
    const { stdout, stderr } = await execFile(findCli(), args);
    let descriptors = diag.parseLintJson(stdout);
    if (cfg().get('diagnostics.environmentErrors', 'hide') === 'hide') {
      descriptors = descriptors.filter((item) => !diag.ENV_CODES.has(item.code) && !ENV_MESSAGE.test(item.message));
    }
    toolDiagnostics.set(document.uri, descriptorsToDiagnostics(document, descriptors));
    const errors = descriptors.filter((d) => d.severity === 1).length;
    vscode.window.showInformationMessage(
      `Nebula lint：${descriptors.length} 条发现（${errors} 个错误）${stderr.trim() ? `；${stderr.trim().slice(0, 120)}` : ''}`
    );
  } catch (error) {
    vscode.window.showErrorMessage(`Nebula lint 失败：${error.message}`);
  } finally {
    cleanupTemporary(target);
  }
}

async function runCheck(document) {
  // 编译期检测走 nebula-cli lint --json，只保留 NEB* 编译诊断；T3-* 规则交给「检查当前词库（lint）」。
  if (document.languageId === 'nebula-web') {
    vscode.window.showInformationMessage('网页词库 .wn 不跑编译检测，请用「检查当前词库（lint）」');
    toolDiagnostics.delete(document.uri);
    return;
  }
  const target = targetPathFor(document);
  try {
    const { stdout, stderr } = await execFile(findCli(), ['lint', '--json', target.file]);
    let descriptors = diag.parseLintJson(stdout).filter((item) => String(item.code).startsWith('NEB'));
    if (cfg().get('diagnostics.environmentErrors', 'hide') === 'hide') {
      descriptors = descriptors.filter((item) => !diag.ENV_CODES.has(item.code) && !ENV_MESSAGE.test(item.message));
    }
    toolDiagnostics.set(document.uri, descriptorsToDiagnostics(document, descriptors));
    const errors = descriptors.filter((d) => d.severity === 1).length;
    vscode.window.showInformationMessage(
      `Nebula 预编译检测：${descriptors.length} 条（${errors} 个错误）${stderr.trim() ? `；${stderr.trim().slice(0, 120)}` : ''}`
    );
    // 可选：预编译检测时直接套用引擎给出的等价写法，不为每条警告单独思考。
    if (cfg().get('diagnostics.autoFix', false)) {
      const editor = vscode.window.visibleTextEditors.find((e) => e.document === document);
      if (editor) {
        const fixed = await fixWithCommand(document);
        if (fixed.edits.length && (await applyFixResult(editor, fixed))) {
          // 旧诊断是按修正前的文本算的，清掉后交给语言服务器按新文本刷新。
          toolDiagnostics.delete(document.uri);
          vscode.window.showInformationMessage(`Nebula 预编译：已自动修正 ${fixed.count} 处警告`);
        }
      }
    }
  } catch (error) {
    vscode.window.showErrorMessage(`Nebula 预编译检测失败：${error.message}（请检查 nebula.cliPath）`);
  } finally {
    cleanupTemporary(target);
  }
}

/** 把自动修正结果写回编辑器；没有修正时返回 false。 */
async function applyFixResult(editor, result) {
  if (!result.edits.length) {
    return false;
  }
  return editor.edit((builder) => {
    for (const edit of result.edits) {
      builder.replace(edit.range, edit.newText);
    }
  });
}

function fullRange(document) {
  return new vscode.Range(document.positionAt(0), document.positionAt(document.getText().length));
}

async function formatWithCommand(document) {
  const target = tempTargetFor(document);
  try {
    await execFile(findCli(), ['fmt', target.file], { allowedCodes: [0] });
    const formatted = fs.readFileSync(target.file, 'utf8');
    if (formatted === document.getText()) {
      return [];
    }
    return [vscode.TextEdit.replace(fullRange(document), formatted)];
  } finally {
    cleanupTemporary(target);
  }
}

/** 调用 `nebula fix` 套用预编译警告里能确定的文本修正；返回全量替换编辑与修正条数。 */
async function fixWithCommand(document) {
  const target = tempTargetFor(document);
  try {
    const { stdout } = await execFile(findCli(), ['fix', '--json', target.file], { allowedCodes: [0] });
    const fixed = fs.readFileSync(target.file, 'utf8');
    if (fixed === document.getText()) {
      return { edits: [], count: 0 };
    }
    let count = 0;
    try {
      const items = JSON.parse(String(stdout || '[]'));
      count = Array.isArray(items) ? items.length : 0;
    } catch (_) {
      // 条数只用于提示，解析失败不影响套用修正。
    }
    return { edits: [vscode.TextEdit.replace(fullRange(document), fixed)], count };
  } finally {
    cleanupTemporary(target);
  }
}

// ---------------------------------------------------------------------------
// LSP 结果 → VS Code 类型
// ---------------------------------------------------------------------------

function completionKind(kind) {
  const name = COMPLETION_KINDS[Number(kind) - 1];
  return (name && vscode.CompletionItemKind[name]) || vscode.CompletionItemKind.Text;
}

function symbolKind(kind) {
  const name = SYMBOL_KINDS[Number(kind) - 1];
  return (name && vscode.SymbolKind[name]) || vscode.SymbolKind.Variable;
}

function asMarkdown(value) {
  if (typeof value === 'string') {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map(asMarkdown).join('\n\n');
  }
  if (value && value.kind === 'markdown') {
    return new vscode.MarkdownString(value.value || '');
  }
  return String((value && value.value) || '');
}

function asLocation(item) {
  if (!item || !item.uri) {
    return null;
  }
  return new vscode.Location(vscode.Uri.parse(item.uri), lspRange(item.range));
}

function asTextEdit(item) {
  return new vscode.TextEdit(lspRange(item.range), item.newText || '');
}

function asLspRange(range) {
  return {
    start: { line: range.start.line, character: range.start.character },
    end: { line: range.end.line, character: range.end.character },
  };
}

function codeOf(diagnostic) {
  const code = diagnostic && diagnostic.code;
  if (code && typeof code === 'object') {
    return String(code.value || '');
  }
  return String(code || '');
}

// 把引擎返回的快捷修复关联回编辑器里的诊断（同码同行才算同一条）。
function matchDiagnostic(diagnostics, item) {
  if (!Array.isArray(item) || !item.length) {
    return undefined;
  }
  const target = item[0];
  const line = ((target.range && target.range.start) || {}).line;
  return (diagnostics || []).find((d) => {
    const start = (d.range && d.range.start) || {};
    return start.line === line && codeOf(d) === String(target.code || '');
  });
}

function providerSelector() {
  const schemes = ['file', 'untitled'];
  return [...LANG_IDS].flatMap((language) => schemes.map((scheme) => ({ language, scheme })));
}

// ---------------------------------------------------------------------------
// `[测试]` 词条 CodeLens：词条头上方点「运行测试」直接调用 nebula test 执行该条。
// ---------------------------------------------------------------------------

const TEST_HEAD_PATTERN = /^\s*\[测试\]\s*(\S+)/;

/** 收集文档里所有 `[测试]名称` 词条头。 */
function testEntries(document) {
  const entries = [];
  for (let line = 0; line < document.lineCount; line += 1) {
    const match = TEST_HEAD_PATTERN.exec(document.lineAt(line).text);
    if (match) {
      entries.push({ line, name: match[1] });
    }
  }
  return entries;
}

/** 保存词库后运行指定测试，结果写进输出面板并弹提示。 */
async function runSingleTest(document, name) {
  if (!document || document.languageId !== 'nebula' || document.uri.scheme !== 'file') {
    vscode.window.showWarningMessage('请先把词库保存为 .n 文件再运行测试');
    return false;
  }
  if (document.isDirty) {
    const saved = await document.save();
    if (!saved) {
      vscode.window.showWarningMessage('词库保存失败，已取消运行测试');
      return false;
    }
  }
  const pattern = `^${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`;
  const args = ['test', '--filter', pattern, document.uri.fsPath];
  testOutput.appendLine(`> nebula ${args.join(' ')}`);
  try {
    const { stdout, stderr, code } = await execFile(findCli(), args, { timeout: 60000 });
    const text = `${stdout}${stderr}`.trim();
    if (text) {
      testOutput.appendLine(text);
    }
    if (code === 0) {
      vscode.window.showInformationMessage(`Nebula 测试「${name}」通过`);
      return true;
    }
    const failLine = text.split(/\r?\n/).find((line) => line.startsWith('FAIL '));
    const reason = failLine
      ? failLine.replace(/^FAIL\s+\S+::\S+：/, '')
      : `退出码 ${code}，详情见输出面板`;
    testOutput.show(true);
    vscode.window.showErrorMessage(`Nebula 测试「${name}」失败：${reason}`);
    return false;
  } catch (error) {
    testOutput.appendLine(`运行失败：${error.message}`);
    testOutput.show(true);
    vscode.window.showErrorMessage(`Nebula 测试「${name}」运行失败：${error.message}`);
    return false;
  }
}

function registerProviders(context) {
  const selector = providerSelector();

  context.subscriptions.push(
    vscode.languages.registerCompletionItemProvider(selector, {
      async provideCompletionItems(document, position) {
        const result = await requestOr('textDocument/completion', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
        }, document, []);
        const items = Array.isArray(result) ? result : (result && result.items) || [];
        return items.map((item) => {
          const completion = new vscode.CompletionItem(item.label, completionKind(item.kind));
          completion.detail = item.detail;
          completion.sortText = item.sortText;
          if (item.insertText !== undefined) {
            completion.insertText = item.insertText;
          }
          if (item.documentation) {
            completion.documentation = asMarkdown(item.documentation);
          }
          return completion;
        });
      },
    }, '$', '%', '.', ' ')
  );

  context.subscriptions.push(
    vscode.languages.registerHoverProvider(selector, {
      async provideHover(document, position) {
        const result = await requestOr('textDocument/hover', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
        }, document, null);
        if (!result || !result.contents) {
          return null;
        }
        return new vscode.Hover(asMarkdown(result.contents), result.range ? lspRange(result.range) : undefined);
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerDefinitionProvider(selector, {
      async provideDefinition(document, position) {
        const result = await requestOr('textDocument/definition', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
        }, document, null);
        const list = Array.isArray(result) ? result : result ? [result] : [];
        return list.map(asLocation).filter(Boolean);
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerReferenceProvider(selector, {
      async provideReferences(document, position) {
        const result = await requestOr('textDocument/references', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
          context: { includeDeclaration: true },
        }, document, []);
        return (Array.isArray(result) ? result : []).map(asLocation).filter(Boolean);
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerDocumentSymbolProvider(selector, {
      async provideDocumentSymbols(document) {
        const result = await requestOr('textDocument/documentSymbol', {
          textDocument: { uri: uriOf(document) },
        }, document, []);
        return (Array.isArray(result) ? result : []).map((item) => new vscode.DocumentSymbol(
          item.name || '',
          item.detail || '',
          symbolKind(item.kind),
          lspRange(item.range),
          lspRange(item.selectionRange || item.range)
        ));
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerWorkspaceSymbolProvider({
      async provideWorkspaceSymbols(query) {
        const result = await requestOr('workspace/symbol', { query: query || '' }, null, []);
        return (Array.isArray(result) ? result : []).map((item) => new vscode.SymbolInformation(
          item.name || '',
          symbolKind(item.kind),
          item.containerName || '',
          asLocation(item.location) || new vscode.Location(vscode.Uri.parse(''), new vscode.Position(0, 0))
        ));
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerRenameProvider(selector, {
      async prepareRename(document, position) {
        const result = await requestOr('textDocument/prepareRename', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
        }, document, null);
        if (!result) {
          throw new Error('当前位置不可重命名');
        }
        const range = lspRange(result.range || result);
        return { range, placeholder: result.placeholder || document.getText(range) };
      },
      async provideRenameEdits(document, position, newName) {
        const result = await requestOr('textDocument/rename', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
          newName,
        }, document, null);
        const edit = new vscode.WorkspaceEdit();
        const changes = (result && result.changes) || {};
        for (const [uri, edits] of Object.entries(changes)) {
          if (Array.isArray(edits)) {
            edit.set(vscode.Uri.parse(uri), edits.map(asTextEdit));
          }
        }
        return edit;
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerSignatureHelpProvider(selector, {
      async provideSignatureHelp(document, position) {
        const result = await requestOr('textDocument/signatureHelp', {
          textDocument: { uri: uriOf(document) },
          position: { line: position.line, character: position.character },
        }, document, null);
        if (!result || !Array.isArray(result.signatures)) {
          return null;
        }
        const help = new vscode.SignatureHelp();
        help.signatures = result.signatures.map((signature) => new vscode.SignatureInformation(
          signature.label || '',
          signature.documentation ? asMarkdown(signature.documentation) : undefined
        ));
        help.activeSignature = Number(result.activeSignature) || 0;
        help.activeParameter = Number(result.activeParameter) || 0;
        return help;
      },
    }, '$', ' ')
  );

  context.subscriptions.push(
    vscode.languages.registerDocumentFormattingEditProvider(selector, {
      async provideDocumentFormattingEdits(document, options) {
        const provider = cfg().get('format.provider', 'auto');
        if (provider !== 'command') {
          try {
            const result = await lspRequest('textDocument/formatting', {
              textDocument: { uri: uriOf(document) },
              // 服务端 formatting 复用了 doc_position，缺 position 会静默返回空数组。
              position: { line: 0, character: 0 },
              options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces },
            }, document);
            if (Array.isArray(result)) {
              return result.map(asTextEdit);
            }
            return [];
          } catch (error) {
            log(`LSP 格式化失败：${error.message}`);
            if (provider === 'lsp') {
              vscode.window.showErrorMessage(`Nebula 格式化失败：${error.message}`);
              return [];
            }
          }
        }
        try {
          return await formatWithCommand(document);
        } catch (error) {
          vscode.window.showErrorMessage(`Nebula 格式化失败：${error.message}`);
          return [];
        }
      },
    })
  );

  context.subscriptions.push(
    vscode.languages.registerCodeActionsProvider(selector, {
      async provideCodeActions(document, range, context) {
        const actions = [];
        // 引擎给的修复：诊断里带 data.fix，直接套用（如 `$JSON设置文本` → 点路径）。
        // 当前位置没有 Nebula 诊断时不必问服务器，省一次整文件检查。
        const hasNebula = (context.diagnostics || []).some((d) =>
          String(d.source || '').startsWith('nebula')
        );
        const fixes = hasNebula
          ? await requestOr('textDocument/codeAction', {
              textDocument: { uri: uriOf(document) },
              range: asLspRange(range),
              context: { diagnostics: [] },
            }, document, [])
          : [];
        for (const item of Array.isArray(fixes) ? fixes : []) {
          const edits = (item.edit && item.edit.changes) || {};
          const edit = new vscode.WorkspaceEdit();
          for (const [uri, list] of Object.entries(edits)) {
            if (Array.isArray(list)) {
              edit.set(vscode.Uri.parse(uri), list.map(asTextEdit));
            }
          }
          const action = new vscode.CodeAction(
            `Nebula：${item.title || '应用修复'}`,
            vscode.CodeActionKind.QuickFix
          );
          action.edit = edit;
          const owner = matchDiagnostic(context.diagnostics, item.diagnostics);
          if (owner) {
            action.diagnostics = [owner];
          }
          actions.push(action);
        }
        let autoFixAdded = false;
        for (const diagnostic of context.diagnostics || []) {
          const source = String(diagnostic.source || '');
          if (!source.startsWith('nebula')) {
            continue;
          }
          const code = codeOf(diagnostic);
          // 预编译警告：整文件只给一条自动修正入口，避免每个警告重复一个相同动作。
          if (!autoFixAdded && diag.FIX_CODES.has(code)) {
            autoFixAdded = true;
            const action = new vscode.CodeAction(
              'Nebula：启用自动修正文本',
              vscode.CodeActionKind.QuickFix
            );
            action.command = { command: 'nebula.fixDocument', title: '启用自动修正文本' };
            action.diagnostics = [diagnostic];
            actions.push(action);
          }
          if (diag.FORMAT_CODES.has(code)) {
            const action = new vscode.CodeAction('Nebula：格式化当前词库', vscode.CodeActionKind.QuickFix);
            action.command = { command: 'nebula.formatDocument', title: '格式化当前词库' };
            action.diagnostics = [diagnostic];
            actions.push(action);
          }
          if (code && code !== 'CHECK') {
            const action = new vscode.CodeAction(
              `Nebula：忽略诊断码 ${code}`,
              vscode.CodeActionKind.QuickFix
            );
            action.command = { command: 'nebula.ignoreCode', title: '忽略诊断码', arguments: [code] };
            action.diagnostics = [diagnostic];
            actions.push(action);
          }
        }
        return actions;
      },
    }, { providedCodeActionKinds: [vscode.CodeActionKind.QuickFix] })
  );

  context.subscriptions.push(
    vscode.languages.registerCodeLensProvider(
      ['file', 'untitled'].map((scheme) => ({ language: 'nebula', scheme })),
      {
        provideCodeLenses(document) {
          return testEntries(document).map((entry) => new vscode.CodeLens(
            new vscode.Range(entry.line, 0, entry.line, 0),
            { title: '运行测试', command: 'nebula.runTest', arguments: [uriOf(document), entry.name] }
          ));
        },
      }
    )
  );
}

function registerCommands(context) {
  const commands = {
    'nebula.restartServer': async () => {
      if (client) {
        await client.stop();
      }
      client = null;
      serverReady = false;
      retryCount = 0;
      openUris.clear();
      updateStatus();
      if (!cfg().get('lsp.enabled', true)) {
        lspDiagnostics.clear();
        vscode.window.showInformationMessage('Nebula 语言服务器已关闭，将使用命令行检查与格式化');
        return;
      }
      try {
        await ensureServer();
        vscode.window.showInformationMessage('Nebula 语言服务器已重启');
      } catch (error) {
        vscode.window.showErrorMessage(`Nebula 语言服务器重启失败：${error.message}`);
      }
    },
    'nebula.formatDocument': () => vscode.commands.executeCommand('editor.action.formatDocument'),
    'nebula.fixDocument': async () => {
      const editor = vscode.window.activeTextEditor;
      const document = editor && editor.document;
      if (!isNebula(document)) {
        vscode.window.showWarningMessage('请先打开一个 .n / .wn 词库文件');
        return;
      }
      try {
        const result = await fixWithCommand(document);
        if (!result.edits.length) {
          vscode.window.showInformationMessage('Nebula 自动修正：没有可修正的警告');
          return;
        }
        if (!(await applyFixResult(editor, result))) {
          vscode.window.showErrorMessage('Nebula 自动修正：写回编辑器失败');
          return;
        }
        vscode.window.showInformationMessage(`Nebula 自动修正：${result.count} 处`);
      } catch (error) {
        vscode.window.showErrorMessage(`Nebula 自动修正失败：${error.message}（请检查 nebula.cliPath）`);
      }
    },
    'nebula.lintDocument': async () => {
      const document = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document;
      if (!isNebula(document)) {
        vscode.window.showWarningMessage('请先打开一个 .n / .wn 词库文件');
        return;
      }
      await runLint(document);
    },
    'nebula.checkDocument': async () => {
      const document = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document;
      if (!isNebula(document)) {
        vscode.window.showWarningMessage('请先打开一个 .n / .wn 词库文件');
        return;
      }
      await runCheck(document);
    },
    'nebula.debugCurrentDic': () => startNebulaSession(false),
    'nebula.runTest': async (uri, name) => {
      const docs = vscode.workspace.textDocuments || [];
      let document = typeof uri === 'string' ? docs.find((d) => d.uri.toString() === uri) : null;
      let testName = typeof name === 'string' ? name : '';
      if (!document) {
        // 命令面板入口：取当前编辑器光标所在的 [测试] 词条头。
        const editor = vscode.window.activeTextEditor;
        document = editor ? editor.document : null;
        if (document && !testName) {
          const match = TEST_HEAD_PATTERN.exec(document.lineAt(editor.selection.active.line).text);
          testName = match ? match[1] : '';
        }
      }
      if (!document) {
        vscode.window.showWarningMessage('请先打开一个 .n 词库文件');
        return;
      }
      if (!testName) {
        vscode.window.showWarningMessage('请把光标移到 [测试] 词条头所在行再运行');
        return;
      }
      await runSingleTest(document, testName);
    },
    'nebula.showServerOutput': () => output.show(true),
    'nebula.ignoreCode': async (code) => {
      const list = cfg().get('diagnostics.ignoredCodes', []).slice();
      const normalized = String(code || '').toUpperCase();
      if (!normalized || list.includes(normalized)) {
        return;
      }
      list.push(normalized);
      await cfg().update('diagnostics.ignoredCodes', list, vscode.ConfigurationTarget.Global);
      lspDiagnostics.clear();
      toolDiagnostics.clear();
      for (const [uri, document] of openUris.entries()) {
        publishOnce.add(uri);
        syncDocument(document);
      }
      vscode.window.showInformationMessage(`已忽略诊断码 ${normalized}`);
    },
  };
  for (const [name, handler] of Object.entries(commands)) {
    context.subscriptions.push(vscode.commands.registerCommand(name, handler));
  }
}

// ---------------------------------------------------------------------------
// DAP 断点调试：把 nebula-cli dap --stdio 交给 VS Code，协议由适配器自己处理。
//
// 不覆盖 F5 / Ctrl+F5：快捷键保持 VS Code 默认（launch.json 里的启动器配置也能正常用），
// 调试当前词库改为标题栏按钮。命令与 resolve* 走同一套配置生成，保证按钮、
// 命令面板、launch.json 三条入口行为一致。
// ---------------------------------------------------------------------------

/** 当前编辑器里可交给 DAP 的词库文档：必须是已落盘的 .n。 */
function activeNebulaDocument() {
  const document = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document;
  // DAP 的 run_program 用 NebulaDic::from_file，只支持 .n；.wn 是网页词库，
  // untitled 的 fsPath 为空。两者都不能交给适配器，否则断点永远打不中。
  return document && document.languageId === 'nebula' && document.uri.scheme === 'file'
    ? document
    : null;
}

/** 当前文件为什么不能调试：给一句能照着做的提示。 */
function debugTargetProblem() {
  const document = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document;
  if (!document) {
    return '请先打开一个 .n 词库文件';
  }
  if (document.languageId === 'nebula-web') {
    return 'DAP 调试只支持 .n 词库；.wn 网页词库请用面板「调试运行」';
  }
  if (document.languageId !== 'nebula') {
    return '当前文件不是 Nebula 词库（.n），无法运行';
  }
  return '请先把词库保存为 .n 文件（未保存的缓冲区没有磁盘路径）';
}

function isDebugTarget(config) {
  const program = config && typeof config.program === 'string' ? config.program : '';
  return !program || !/\.wn\s*$/i.test(program);
}

function folderFor(document) {
  if (document && typeof vscode.workspace.getWorkspaceFolder === 'function') {
    const found = vscode.workspace.getWorkspaceFolder(document.uri);
    if (found) {
      return found;
    }
  }
  return (vscode.workspace.workspaceFolders || [])[0];
}

/** 没有具体文件时给动态配置用的占位（program 交给 ${file} 替换）。 */
function placeholderDebugConfig(noDebug) {
  const folder = (vscode.workspace.workspaceFolders || [])[0];
  const config = {
    type: 'nebula',
    request: 'launch',
    name: noDebug ? '运行当前词库（不调试）' : '调试当前词库',
    program: '${file}',
    trigger: cfg().get('debug.trigger', 'main'),
    stopOnEntry: noDebug ? false : cfg().get('debug.stopOnEntry', false),
  };
  if (folder) {
    config.cwd = folder.uri.fsPath;
  }
  if (noDebug) {
    config.noDebug = true;
  }
  return config;
}

function debugConfigFor(document, options) {
  if (!document) {
    return placeholderDebugConfig(!!(options && options.noDebug));
  }
  const noDebug = !!(options && options.noDebug);
  const folder = folderFor(document);
  const config = {
    type: 'nebula',
    request: 'launch',
    name: `${noDebug ? '运行' : '调试'} ${path.basename(document.uri.fsPath)}`,
    program: document.uri.fsPath,
    trigger: cfg().get('debug.trigger', 'main'),
    stopOnEntry: noDebug ? false : cfg().get('debug.stopOnEntry', false),
    cwd: folder ? folder.uri.fsPath : path.dirname(document.uri.fsPath),
  };
  if (noDebug) {
    config.noDebug = true;
  }
  return config;
}

/**
 * 取可调试文档并在需要时保存。DAP 从磁盘读文件，编辑器里的未保存改动不会生效，
 * 不先保存就会「明明改了却没跑新代码」，所以默认自动保存（可在设置里关掉）。
 */
async function prepareDebugDocument() {
  const document = activeNebulaDocument();
  if (!document) {
    vscode.window.showWarningMessage(debugTargetProblem());
    return null;
  }
  if (document.isDirty && cfg().get('debug.saveBeforeStart', true)) {
    const saved = await document.save();
    if (!saved) {
      vscode.window.showWarningMessage('词库保存失败，已取消启动');
      return null;
    }
    log(`启动前已保存：${document.uri.fsPath}`);
  } else if (document.isDirty) {
    log('词库有未保存改动：DAP 执行的是磁盘上的版本');
  }
  return document;
}

/** 调试按钮与命令面板共用的启动入口。 */
async function startNebulaSession(noDebug) {
  const document = await prepareDebugDocument();
  if (!document) {
    return false;
  }
  const started = await vscode.debug.startDebugging(
    folderFor(document),
    debugConfigFor(document, { noDebug })
  );
  if (!started) {
    vscode.window.showErrorMessage(
      `Nebula ${noDebug ? '运行' : '调试'}会话启动失败（请检查输出日志与 nebula.cliPath）`
    );
  }
  return started;
}

/** 没有 launch.json 时 VS Code 传空壳过来，用当前编辑器里的 .n 补齐。 */
async function resolveDebugConfiguration(folder, config) {
  const given = config || {};
  const empty = !given.type && !given.request && !given.name && !given.program;
  if (empty) {
    const document = await prepareDebugDocument();
    if (!document) {
      return undefined;
    }
    // options.noDebug（Ctrl+F5）已经由 VS Code 写进 config，空壳场景也要沿用。
    return debugConfigFor(document, { noDebug: !!given.noDebug });
  }
  if (!isDebugTarget(given)) {
    vscode.window.showWarningMessage('DAP 调试只支持 .n 词库；.wn 网页词库请用面板「调试运行」');
    return undefined;
  }
  if (!given.program || given.program === '${file}') {
    const document = await prepareDebugDocument();
    if (!document) {
      // 已经弹过提示；continue 只会换一句「缺少 program」。
      return undefined;
    }
    given.program = document.uri.fsPath;
  }
  if (!given.cwd) {
    const owner = folder || folderFor(activeNebulaDocument());
    if (owner) {
      given.cwd = owner.uri.fsPath;
    }
  }
  if (given.trigger === undefined) {
    given.trigger = cfg().get('debug.trigger', 'main');
  }
  return given;
}

function registerDebug(context) {
  context.subscriptions.push(
    vscode.debug.registerDebugAdapterDescriptorFactory('nebula', {
      createDebugAdapterDescriptor(session) {
        const exe = prepareExecutable(findCli());
        const cwd = (session.configuration && session.configuration.cwd) || workspaceRoot();
        log(`启动 DAP 适配器：${exe} dap --stdio（cwd=${cwd || '默认'}）`);
        return new vscode.DebugAdapterExecutable(exe, ['dap', '--stdio'], cwd ? { cwd } : {});
      },
    })
  );

  // 只保留 resolve 职责：launch.json 模板交给 package.json 的 initialConfigurations，
  // 否则 F5 会先走「创建 launch.json」那套 UI。
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider('nebula', {
      resolveDebugConfiguration,
      // ${file} 等变量在这一步才替换完成，这里才能看到真实的 .wn 路径。
      resolveDebugConfigurationWithSubstitutedVariables(folder, config) {
        if (!isDebugTarget(config)) {
          vscode.window.showWarningMessage('DAP 调试只支持 .n 词库；.wn 网页词库请用面板「调试运行」');
          return undefined;
        }
        if (!config.program) {
          vscode.window.showWarningMessage('launch 配置缺少 program（.n 词库路径）');
          return undefined;
        }
        return config;
      },
    })
  );

  // 动态配置：让「选择并启动调试」下拉里出现「运行/调试当前词库」，
  // 也让没有 launch.json 的工作区不必先造一份。
  const triggerKind = vscode.DebugConfigurationProviderTriggerKind;
  if (triggerKind && triggerKind.Dynamic !== undefined) {
    context.subscriptions.push(
      vscode.debug.registerDebugConfigurationProvider('nebula', {
        provideDebugConfigurations() {
          const document = activeNebulaDocument();
          return [
            debugConfigFor(document, { noDebug: true }),
            debugConfigFor(document),
          ];
        },
      }, triggerKind.Dynamic)
    );
  }

  context.subscriptions.push(
    vscode.debug.onDidStartDebugSession((session) => {
      if (session.type !== 'nebula') {
        return;
      }
      debugSessions += 1;
      updateStatus();
      log(`调试会话开始：${session.name}${session.configuration && session.configuration.noDebug ? '（不调试）' : ''}`);
    })
  );
  context.subscriptions.push(
    vscode.debug.onDidTerminateDebugSession((session) => {
      if (session.type !== 'nebula') {
        return;
      }
      debugSessions = Math.max(0, debugSessions - 1);
      updateStatus();
      log(`调试会话结束：${session.name}`);
    })
  );
}

function registerEvents(context) {
  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument((document) => {
      if (!isNebula(document)) {
        return;
      }
      ensureServer().then(() => {
        if (!openUris.has(uriOf(document))) {
          sendDidOpen(document);
        }
      }).catch(() => {
        // 启动失败时保持命令行兜底，状态栏已有提示。
      });
    })
  );

  context.subscriptions.push(
    vscode.workspace.onDidChangeTextDocument((event) => {
      if (isNebula(event.document)) {
        scheduleChange(event.document);
      }
    })
  );

  context.subscriptions.push(
    vscode.workspace.onDidSaveTextDocument((document) => {
      if (!isNebula(document) || !serverReady || !client) {
        return;
      }
      const uri = uriOf(document);
      publishOnce.add(uri);
      syncDocument(document);
      client.notify('textDocument/didSave', { textDocument: { uri }, text: document.getText() });
    })
  );

  context.subscriptions.push(
    vscode.workspace.onDidCloseTextDocument((document) => {
      if (!isNebula(document)) {
        return;
      }
      const uri = uriOf(document);
      openUris.delete(uri);
      publishOnce.delete(uri);
      const pending = pendingChanges.get(uri);
      if (pending) {
        clearTimeout(pending.timer);
        pendingChanges.delete(uri);
      }
      if (client && serverReady) {
        client.notify('textDocument/didClose', { textDocument: { uri } });
      }
      lspDiagnostics.delete(document.uri);
      toolDiagnostics.delete(document.uri);
    })
  );

  if (typeof vscode.workspace.onDidChangeWorkspaceFolders === 'function') {
    context.subscriptions.push(
      vscode.workspace.onDidChangeWorkspaceFolders((event) => {
        clearWorkspaceCaches();
        if (client && serverReady) {
          client.notify('workspace/didChangeWorkspaceFolders', {
            event: {
              added: (event.added || []).map((folder) => ({
                uri: folder.uri.toString(),
                name: folder.name,
              })),
              removed: (event.removed || []).map((folder) => ({
                uri: folder.uri.toString(),
                name: folder.name,
              })),
            },
          });
        }
      })
    );
  }

  context.subscriptions.push(
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (!event.affectsConfiguration('nebula')) {
        return;
      }
      if (event.affectsConfiguration('nebula.cliPath')
        || event.affectsConfiguration('nebula.workspaceFolders')) {
        clearWorkspaceCaches();
      }
      if (event.affectsConfiguration('nebula.lsp.enabled')
        || event.affectsConfiguration('nebula.cliPath')
        || event.affectsConfiguration('nebula.workspaceFolders')) {
        vscode.commands.executeCommand('nebula.restartServer');
        return;
      }
      lspDiagnostics.clear();
      toolDiagnostics.clear();
      for (const [uri, document] of openUris.entries()) {
        publishOnce.add(uri);
        syncDocument(document);
      }
      updateStatus();
    })
  );
}

function activate(context) {
  output = vscode.window.createOutputChannel('Nebula 语言服务器');
  testOutput = vscode.window.createOutputChannel('Nebula 测试');
  lspDiagnostics = vscode.languages.createDiagnosticCollection('nebula');
  toolDiagnostics = vscode.languages.createDiagnosticCollection('nebula-tools');
  status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Right, 100);

  context.subscriptions.push(output, testOutput, lspDiagnostics, toolDiagnostics, status);
  registerProviders(context);
  registerCommands(context);
  registerDebug(context);
  registerEvents(context);
  updateStatus();

  if (vscode.workspace.textDocuments.some(isNebula)) {
    ensureServer().catch(() => {});
  }
  log('Nebula 语言插件已激活');
}

async function deactivate() {
  disposed = true;
  stopWatchingExecutable();
  if (hotTimer) {
    clearTimeout(hotTimer);
    hotTimer = null;
  }
  for (const pending of pendingChanges.values()) {
    clearTimeout(pending.timer);
  }
  pendingChanges.clear();
  if (retryTimer) {
    clearTimeout(retryTimer);
  }
  if (client) {
    await client.stop();
  }
  client = null;
  serverReady = false;
}

module.exports = { activate, deactivate };
