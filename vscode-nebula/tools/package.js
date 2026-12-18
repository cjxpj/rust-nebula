'use strict';

// 打包 VS Code 扩展：临时把仓库根的 LICENSE / NOTICE 复制进扩展目录，
// 让 vsce 把它们打进 vsix，打包完成后立刻删除这两个临时副本。
// 默认输出到 VSCode插件 云库（cloud-pkg/VSCode插件/vscode/n-language-<版本>.vsix），
// 打包后清理该目录旧 vsix，并提升云库版本（nebula.ini / README 版本行）。
//
// 用法（在 vscode-nebula/ 目录执行）：
//   npm run package
//   npm run package -- --out <路径>
// 也可在仓库根执行：node vscode-nebula/tools/package.js [--out <路径>]

const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const EXT_DIR = path.resolve(__dirname, '..');
const ROOT_DIR = path.resolve(EXT_DIR, '..');
const LEGAL_FILES = ['LICENSE', 'NOTICE'];
const VSCODE_LIB_DIR = path.join(ROOT_DIR, 'cloud-pkg', 'VSCode插件');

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

// 默认输出路径：VSCode插件 云库 vscode/ 下的 n-language-<扩展版本>.vsix。
function defaultOutPath() {
  const pkg = JSON.parse(fs.readFileSync(path.join(EXT_DIR, 'package.json'), 'utf8'));
  if (!pkg.version) {
    throw new Error('vscode-nebula/package.json 缺少 version');
  }
  return path.join(VSCODE_LIB_DIR, 'vscode', `n-language-${pkg.version}.vsix`);
}

// 只保留当前安装包，删除 vscode/ 下的旧版本 vsix。
function cleanOldVsix(out) {
  const dir = path.dirname(out);
  const keep = path.resolve(out);
  for (const name of fs.readdirSync(dir)) {
    if (!/^n-language-.*\.vsix$/i.test(name)) continue;
    const file = path.resolve(dir, name);
    if (file !== keep) {
      fs.unlinkSync(file);
      console.log(`已移除旧安装包：${name}`);
    }
  }
}

// 提升 VSCode插件 云库版本，并同步 README.md 的版本行。
function bumpLibraryVersion() {
  const iniPath = path.join(VSCODE_LIB_DIR, 'nebula.ini');
  const readmePath = path.join(VSCODE_LIB_DIR, 'README.md');
  const ini = fs.readFileSync(iniPath, 'utf8');
  const match = ini.match(/^(\s*版本\s*=\s*)(\d+)\.(\d+)\.(\d+)\s*$/m);
  if (!match) {
    throw new Error('VSCode插件/nebula.ini 未找到版本号');
  }
  const next = `${match[2]}.${match[3]}.${Number(match[4]) + 1}`;
  fs.writeFileSync(iniPath, ini.replace(match[0], () => `${match[1]}${next}`), 'utf8');
  if (fs.existsSync(readmePath)) {
    const readme = fs.readFileSync(readmePath, 'utf8');
    const updated = readme.replace(/(^-\s*版本[：:]\s*)\d+\.\d+\.\d+/m, (_, prefix) => `${prefix}${next}`);
    fs.writeFileSync(readmePath, updated, 'utf8');
  }
  return next;
}

function main() {
  const outArg = parseOutArg(process.argv.slice(2));
  const out = outArg || defaultOutPath();
  fs.mkdirSync(path.dirname(out), { recursive: true });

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

    const command = `npx --yes @vscode/vsce package --out "${out}"`;
    const result = spawnSync(command, {
      cwd: EXT_DIR,
      stdio: 'inherit',
      shell: true,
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

  if (path.dirname(out) === path.join(VSCODE_LIB_DIR, 'vscode')) {
    cleanOldVsix(out);
    const libVersion = bumpLibraryVersion();
    console.log(`已写入 VSCode插件 云库：${path.relative(ROOT_DIR, out)}（库版本 ${libVersion}）`);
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
