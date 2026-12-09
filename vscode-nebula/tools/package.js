'use strict';

// 打包 VS Code 扩展：临时把仓库根的 LICENSE / NOTICE 复制进扩展目录，
// 让 vsce 把它们打进 vsix，打包完成后立刻删除这两个临时副本。
// 这样仓库源码树里始终只保留一份法律文件原件（根目录），而发布产物不缺声明。
//
// 用法（在 vscode-nebula/ 目录执行）：
//   npm run package
//   npm run package -- --out ../crates/nebula-launcher/assets/pkg/管理面板/vscode/n-language-0.3.18.vsix
// 也可在仓库根执行：node vscode-nebula/tools/package.js [--out <路径>]

const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const EXT_DIR = path.resolve(__dirname, '..');
const ROOT_DIR = path.resolve(EXT_DIR, '..');
const LEGAL_FILES = ['LICENSE', 'NOTICE'];

function parseOutArg(argv) {
  for (let i = 0; i < argv.length; i += 1) {
    if (argv[i] === '--out') {
      const value = argv[i + 1];
      if (!value || value.startsWith('--')) {
        throw new Error('--out 需要一个 .vsix 输出路径');
      }
      return path.resolve(process.cwd(), value);
    }
  }
  return null;
}

function main() {
  const out = parseOutArg(process.argv.slice(2));
  if (out) {
    fs.mkdirSync(path.dirname(out), { recursive: true });
  }

  const staged = [];
  try {
    for (const name of LEGAL_FILES) {
      const src = path.join(ROOT_DIR, name);
      const dst = path.join(EXT_DIR, name);
      if (!fs.existsSync(src)) {
        throw new Error(`缺少仓库根文件 ${src}`);
      }
      if (fs.existsSync(dst)) {
        throw new Error(`${dst} 已存在，请先移走，避免仓库里再次出现重复副本`);
      }
      fs.copyFileSync(src, dst);
      staged.push(dst);
    }

    const npx = process.platform === 'win32' ? 'npx.cmd' : 'npx';
    const args = ['--yes', '@vscode/vsce', 'package'];
    if (out) {
      args.push('--out', out);
    }
    const result = spawnSync(npx, args, {
      cwd: EXT_DIR,
      stdio: 'inherit',
      shell: process.platform === 'win32',
    });
    if (result.error) {
      throw result.error;
    }
    if (result.status !== 0) {
      throw new Error(`vsce package 退出码 ${result.status}`);
    }
    console.log('扩展打包完成。');
  } finally {
    for (const file of staged) {
      try {
        fs.unlinkSync(file);
      } catch (error) {
        console.error(`清理临时文件失败：${file}（${error.message}），请手动删除`);
      }
    }
  }
}

if (require.main === module) {
  try {
    main();
  } catch (error) {
    console.error(`打包扩展失败：${error.message}`);
    process.exit(1);
  }
}
