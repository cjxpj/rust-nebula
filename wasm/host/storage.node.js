// Node 宿主存储后端：给 `set_storage_backend` 用。
//
// 契约：五个方法**同步**返回 JSON 文本（引擎侧是同步调用，不能返回 Promise）。
//
//   get(key)            → '{"v":<值>}'，未命中为 '{"v":null}'
//   put(key, valueJson) → '{"ok":true}'
//   del(key)            → '{"ok":true}'
//   keys(prefix)        → '{"keys":[...]}'
//   snapshot(prefix)    → '{"items":[[key,值],...]}'
//
// 两种实现：
//   createMemoryBackend()        进程内，测试 / 临时场景
//   createFileBackend(path)      整表落一个 JSON 文件，写入同步刷盘

const fs = require('node:fs');
const path = require('node:path');

function toJson(obj) {
  return JSON.stringify(obj);
}

/** 内存后端：一个 Map 承载全部键值。 */
function createMemoryBackend(initial) {
  const map = new Map(initial || []);
  return buildBackend(map, () => {}, false);
}

/**
 * 文件后端：启动时把整表读进内存，每次写操作同步落盘。
 *
 * 同步写是刻意的：引擎侧调用是全同步的，异步落盘会让「写完立刻崩溃」
 * 这一窗口变得不可预期。代价是每次写一次全量序列化，经济系统量级足够。
 */
function createFileBackend(filePath) {
  const resolved = path.resolve(filePath);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });

  let initial = [];
  if (fs.existsSync(resolved)) {
    try {
      initial = JSON.parse(fs.readFileSync(resolved, 'utf8'));
    } catch (e) {
      throw new Error(`存储文件损坏，拒绝覆盖：${resolved}（${e.message}）`);
    }
    if (!Array.isArray(initial)) {
      throw new Error(`存储文件格式不是键值数组：${resolved}`);
    }
  }
  const map = new Map(initial);
  const persist = () => {
    // 先写临时文件再 rename，避免写到一半崩溃留下半截 JSON。
    const tmp = `${resolved}.tmp`;
    fs.writeFileSync(tmp, toJson([...map]));
    fs.renameSync(tmp, resolved);
  };
  return buildBackend(map, persist, true);
}

function buildBackend(map, persist, persistent) {
  const withPrefix = (prefix) =>
    [...map.keys()].filter((k) => !prefix || k.startsWith(prefix)).sort();

  return {
    // 引擎据此判断结果要不要标「临时」；不落盘的后端必须 explicit false。
    persistent,
    get(key) {
      return toJson({ v: map.has(key) ? map.get(key) : null });
    },
    put(key, valueJson) {
      map.set(key, JSON.parse(valueJson));
      persist();
      return toJson({ ok: true });
    },
    del(key) {
      map.delete(key);
      persist();
      return toJson({ ok: true });
    },
    keys(prefix) {
      return toJson({ keys: withPrefix(prefix) });
    },
    snapshot(prefix) {
      return toJson({
        items: withPrefix(prefix).map((k) => [k, map.get(k)]),
      });
    },
  };
}

module.exports = { createMemoryBackend, createFileBackend };
