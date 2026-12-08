// 宿主后端契约测试：把「引擎对 Backend 的要求」在 JS 侧跑一遍。
//
// 运行：node --test wasm/host/
//
// 这里只测 Node 后端。浏览器后端依赖 IndexedDB，靠 example/index.html 验证。

const test = require('node:test');
const assert = require('node:assert');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const { createMemoryBackend, createFileBackend } = require('./storage.node.js');

const parse = (s) => JSON.parse(s);

/** 一套共用的契约断言，两个实现都跑一遍。 */
function assertContract(backend) {
  // 未命中
  assert.deepStrictEqual(parse(backend.get('money/金币\u001f甲')), { v: null });

  // 写后读
  assert.deepStrictEqual(parse(backend.put('money/金币\u001f甲', '100')), { ok: true });
  assert.deepStrictEqual(parse(backend.get('money/金币\u001f甲')), { v: 100 });

  // 字符串与布尔按 JSON 还原
  backend.put('money/金币\u001f乙', '"文本"');
  backend.put('flag/on', 'true');
  assert.deepStrictEqual(parse(backend.get('money/金币\u001f乙')), { v: '文本' });
  assert.deepStrictEqual(parse(backend.get('flag/on')), { v: true });

  // keys 前缀，升序
  assert.deepStrictEqual(parse(backend.keys('money/')), {
    keys: ['money/金币\u001f乙', 'money/金币\u001f甲'].sort(),
  });
  assert.deepStrictEqual(parse(backend.keys('money/')).keys.length, 2);

  // snapshot 与逐键读一致
  const snap = parse(backend.snapshot('money/'));
  assert.strictEqual(snap.items.length, 2);
  for (const [k, v] of snap.items) {
    assert.deepStrictEqual(parse(backend.get(k)), { v });
  }

  // 删除
  assert.deepStrictEqual(parse(backend.del('money/金币\u001f甲')), { ok: true });
  assert.deepStrictEqual(parse(backend.get('money/金币\u001f甲')), { v: null });
  assert.strictEqual(parse(backend.keys('money/')).keys.length, 1);

  // 空前缀列出全部
  assert.strictEqual(parse(backend.keys('')).keys.length, 2);
}

test('内存后端满足契约', () => {
  assertContract(createMemoryBackend());
});

test('文件后端满足契约且能跨实例读回', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nebula-kv-'));
  const file = path.join(dir, 'kv.json');
  try {
    assertContract(createFileBackend(file));

    // 重新打开 = 模拟进程重启，数据必须还在。
    const again = createFileBackend(file);
    assert.deepStrictEqual(parse(again.get('money/金币\u001f乙')), { v: '文本' });
    assert.deepStrictEqual(parse(again.get('money/金币\u001f甲')), { v: null });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('文件损坏时拒绝覆盖', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'nebula-kv-bad-'));
  const file = path.join(dir, 'kv.json');
  try {
    fs.writeFileSync(file, '{ 不是数组 }');
    assert.throws(() => createFileBackend(file), /存储文件损坏|不是键值数组/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('同步性：五个方法都不返回 Promise', () => {
  const be = createMemoryBackend();
  const results = [be.get('a'), be.put('a', '1'), be.del('a'), be.keys(''), be.snapshot('')];
  for (const r of results) {
    assert.strictEqual(typeof r, 'string', '必须同步返回 JSON 文本');
  }
});
