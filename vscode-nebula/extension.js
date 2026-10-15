// Nebula 词库 (.n / .wn) 的 VSCode 扩展。
//  - 语法高亮由 package.json 的 contributes.grammars 提供；
//  - 右键「格式化文档」/ Shift+Alt+F 由本文件的 DocumentFormattingEditProvider 提供。
// 格式化复用引擎内置实现（nebula -format），不在此重复实现算法，避免与后端分叉。
const vscode = require('vscode');
const cp = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

/** 语言 id → 临时文件后缀，决定 CLI 走哪种排版：.n 词库缩进 / .wn 网页结构。 */
const LANG_EXT = { nebula: '.n', 'nebula-web': '.wn' };

function exeName() {
  return process.platform === 'win32' ? 'nebula.exe' : 'nebula';
}

/** 定位 nebula 可执行文件：配置项 > 环境变量 > 工作区产物 > PATH。 */
function findExe() {
  const configured = vscode.workspace.getConfiguration('nebula').get('executablePath');
  if (configured && fs.existsSync(configured)) {
    return configured;
  }
  if (process.env.NEBULA_PATH && fs.existsSync(process.env.NEBULA_PATH)) {
    return process.env.NEBULA_PATH;
  }
  for (const folder of vscode.workspace.workspaceFolders || []) {
    const root = folder.uri.fsPath;
    const candidates = [
      path.join(root, 'target', 'release', exeName()),
      path.join(root, 'target', 'debug', exeName()),
      path.join(root, 'dist', 'win', exeName()),
      path.join(root, 'dist', 'linux', exeName()),
      path.join(root, 'dist', 'mac', exeName()),
    ];
    for (const c of candidates) {
      if (fs.existsSync(c)) {
        return c;
      }
    }
  }
  return exeName();
}

/**
 * 写入临时文件后执行 `nebula -format <tmp> -w`，再读回结果。
 * 用 `-w` 而非标准输出：内容本就合规时 CLI 不写回，文件保持原文即等价于格式化结果，
 * 从而无需依赖 CLI 在「无变化」时的那句提示文案。
 */
function runFormat(exe, text, ext) {
  return new Promise((resolve, reject) => {
    const tmp = path.join(os.tmpdir(), `nebula-fmt-${process.pid}-${Date.now()}${ext}`);
    fs.writeFile(tmp, text, 'utf8', (werr) => {
      if (werr) {
        return reject(werr);
      }
      cp.execFile(exe, ['-format', tmp, '-w'], { windowsHide: true, maxBuffer: 64 * 1024 * 1024 }, (err) => {
        fs.readFile(tmp, 'utf8', (rerr, out) => {
          fs.unlink(tmp, () => {});
          if (err && err.code === 'ENOENT') {
            return reject(new Error(`未找到 nebula 可执行文件：${exe}`));
          }
          if (rerr) {
            return reject(err || rerr);
          }
          resolve(out);
        });
      });
    });
  });
}

function activate(context) {
  const selector = Object.keys(LANG_EXT).flatMap((language) => [
    { language, scheme: 'file' },
    { language, scheme: 'untitled' },
  ]);

  context.subscriptions.push(
    vscode.languages.registerDocumentFormattingEditProvider(selector, {
      async provideDocumentFormattingEdits(document) {
        const ext = LANG_EXT[document.languageId] || '.n';
        const text = document.getText();
        let formatted;
        try {
          formatted = await runFormat(findExe(), text, ext);
        } catch (e) {
          vscode.window.showErrorMessage(`Nebula 格式化失败：${e && e.message ? e.message : e}`);
          return [];
        }
        if (formatted === text) {
          return [];
        }
        const full = new vscode.Range(document.positionAt(0), document.positionAt(text.length));
        return [vscode.TextEdit.replace(full, formatted)];
      },
    })
  );
}

function deactivate() {}

module.exports = { activate, deactivate };
