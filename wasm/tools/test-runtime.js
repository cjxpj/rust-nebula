#!/usr/bin/env node
// wasm 运行时端到端测试：真实加载 wasm 产物，验证注入链路与 db_* 行为。
//
// 前置：cd wasm && wasm-pack build --target nodejs --out-dir target/node-pkg
// 运行：node wasm/tools/test-runtime.js
//
// 覆盖：
//   1. run_dic 回归（W0 不应改变既有行为）
//   2. 未注入后端时 db_* 明确报错
//   3. 注入对象缺方法时注册阶段报错
//   4. 注入内存后端后写入 / 查询 / 排名
//   5. 内存后端（不落盘）的结果带「临时」标记
//   6. 注入文件后端后数据跨实例仍在

const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const assert = require('node:assert');

const pkg = path.join(__dirname, '..', 'target', 'node-pkg', 'nebula_wasm.js');
if (!fs.existsSync(pkg)) {
  console.error(`找不到 nodejs 产物：${pkg}`);
  console.error('先执行：cd wasm && wasm-pack build --target nodejs --out-dir target/node-pkg');
  process.exit(1);
}
const mod = require(pkg);
const { createMemoryBackend, createFileBackend } = require('../host/storage.node.js');

let passed = 0;
function check(name, fn) {
  try {
    fn();
    passed += 1;
    console.log(`ok   ${name}`);
  } catch (e) {
    console.error(`FAIL ${name}\n     ${e.message}`);
    process.exitCode = 1;
  }
}

function msgOf(fn) {
  try {
    fn();
  } catch (e) {
    return String(e?.message ?? e);
  }
  return '';
}

function run(script) {
  return mod.dic_run('main.n', `\n[f]main\n${script}`, 'main');
}

// 1. run_dic 回归
check('run_dic 输出与旧行为一致', () => {
  assert.strictEqual(mod.run_dic('名字:世界\n\n[f]main\n你好，%名字%！'), '你好，世界！');
});

// 2. 未注入必须报错，而不是静默写内存。
// 引擎把执行期错误作为**输出文本**返回（桌面 CLI 同款约定），不抛 JS 异常。
check('未注入后端时 db_* 明确报错', () => {
  const out = run('值:$db_添加 金币 甲 100$\n返回 %值%');
  assert.ok(out.includes('未启用持久化存储'), `实际输出：${out}`);
  assert.ok(out.includes('db_添加'), `错误信息应指向具体函数：${out}`);
});

// 3. 注入对象缺方法，注册阶段就失败
check('后端缺少 snapshot 时注册阶段报错', () => {
  const msg = msgOf(() =>
    mod.set_storage_backend({ get() {}, put() {}, del() {}, keys() {} }),
  );
  assert.ok(msg.includes('缺少同步方法'), `实际异常：${msg}`);
});

// 4. 注入内存后端
const mem = createMemoryBackend();
check('注入内存后端成功', () => {
  mod.set_storage_backend(mem);
});

check('写入返回余额', () => {
  assert.strictEqual(run('值:$db_添加 金币 甲 100$\n返回 %值%'), '100');
});

check('查询返回余额与排名，且带「临时」标记', () => {
  const out = run('返回 $db_查询 金币 甲$');
  const v = JSON.parse(out);
  assert.strictEqual(v['余额'], 100);
  assert.strictEqual(v['排名'], 1);
  assert.strictEqual(v['临时'], true, '内存后端必须标注不落盘');
});

check('减少与负余额', () => {
  assert.strictEqual(run('值:$db_减少 金币 乙 30$\n返回 %值%'), '-30');
  const v = JSON.parse(run('返回 $db_查询 金币 乙$'));
  assert.strictEqual(v['余额'], -30);
  assert.strictEqual(v['排名'], 2);
});

check('排名按余额降序、同分按账号升序', () => {
  const v = JSON.parse(run('返回 $db_查询排名 金币$'));
  assert.deepStrictEqual(
    v.map((x) => [x['账号'], x['余额'], x['排名']]),
    [['甲', 100, 1], ['乙', -30, 2]],
  );
});

check('清空只影响指定类型', () => {
  run('值:$db_添加 钻石 甲 9$');
  run('$db_清空经济系统 金币$');
  const money = JSON.parse(run('返回 $db_查询 金币$'));
  assert.strictEqual(Object.keys(money).filter((k) => k !== '临时').length, 0);
  const diamond = JSON.parse(run('返回 $db_查询 钻石$'));
  assert.strictEqual(diamond['甲'], 9);
});

// 5. 文件后端：进程重启后仍在（用同一进程内的两个实例模拟）
check('文件后端跨实例保留数据', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nebula-rt-'));
  const file = path.join(dir, 'kv.json');
  try {
    const first = createFileBackend(file);
    first.put('money/金币\u001f丙', '7');
    const second = createFileBackend(file);
    assert.deepStrictEqual(JSON.parse(second.get('money/金币\u001f丙')), { v: 7 });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

console.log(`\n运行时测试：${passed} 项通过${process.exitCode ? '，存在失败' : ''}`);
