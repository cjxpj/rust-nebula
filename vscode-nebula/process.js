'use strict';

// 无 vscode 依赖的子进程调用封装，方便在 Node 里直接做单测。
// lint / -check 用退出码 1 表示「有发现」，fmt 只有 0 才算成功，
// 2 及以上一律视为失败；超时被 kill 时也必须报错，不能当成成功。

const cp = require('child_process');
const path = require('path');

function execFile(exe, args, options) {
  const opts = options || {};
  return new Promise((resolve, reject) => {
    cp.execFile(exe, args || [], {
      windowsHide: true,
      maxBuffer: 64 * 1024 * 1024,
      timeout: opts.timeout || 30000,
      cwd: opts.cwd || undefined,
    }, (error, stdout, stderr) => {
      if (error && typeof error.code === 'string') {
        reject(new Error(`无法执行 ${exe}：${error.code} ${error.message}`));
        return;
      }
      if (error && error.signal) {
        reject(new Error(`${path.basename(exe)} 执行被中断（${error.signal}），可能超时`));
        return;
      }
      const code = error ? Number(error.code) : 0;
      const allowed = opts.allowedCodes || [0, 1];
      if (!allowed.includes(code)) {
        const detail = String(stderr || stdout || '').trim().slice(0, 200);
        reject(new Error(`${path.basename(exe)} 退出码 ${code}${detail ? `：${detail}` : ''}`));
        return;
      }
      resolve({ stdout: stdout || '', stderr: stderr || '', code });
    });
  });
}

module.exports = { execFile };
