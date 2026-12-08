// 浏览器宿主存储后端：IndexedDB + 内存镜像 + 写穿。
//
// 契约要求五个方法**同步**返回，而 IndexedDB 全是异步的，所以这里做典型的
// 「内存镜像 + 写穿」：
//
//   1. 启动时一次 getAll 把整库预载进 Map；
//   2. 引擎的 get / keys / snapshot 全部读内存，同步返回；
//   3. put / del 先改内存，再把操作塞进串行队列异步 flush。
//
// 一致性模型（必须让调用方知道）：
//   - 单实例内强一致；
//   - 页面崩溃 / 刷新可能丢最后一次未 flush 的写；
//   - 多标签页并发不安全，不支持。
//
// 用法：
//   import { createIndexedDbBackend } from './storage.browser.js';
//   const backend = await createIndexedDbBackend();   // 异步只发生在初始化
//   nebula.set_storage_backend(backend);

const DB_NAME = 'nebula-kv';
const STORE = 'kv';
const VERSION = 1;

function openDb(name) {
  return new Promise((resolve, reject) => {
    const req = indexedDB.open(name, VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(STORE)) db.createObjectStore(STORE);
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error);
  });
}

function txDone(tx) {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error);
    tx.onabort = () => reject(tx.error);
  });
}

function preload(db, mirror) {
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE, 'readonly');
    const store = tx.objectStore(STORE);
    const keysReq = store.getAllKeys();
    const valsReq = store.getAll();
    tx.oncomplete = () => {
      const keys = keysReq.result || [];
      const vals = valsReq.result || [];
      for (let i = 0; i < keys.length; i += 1) mirror.set(keys[i], vals[i]);
      resolve();
    };
    tx.onerror = () => reject(tx.error);
  });
}

/**
 * 创建 IndexedDB 后端。
 *
 * @param {string} [dbName] 数据库名；同域跑多个词库实例时用不同名字隔离
 * @param {(err: unknown) => void} [onError] flush 失败的兜底回调（默认只 warn）
 */
export async function createIndexedDbBackend(dbName = DB_NAME, onError) {
  const db = await openDb(dbName);
  const mirror = new Map();
  await preload(db, mirror);

  // 待 flush 的写操作：key → 'put' | 'del'
  const pending = new Map();
  let chain = Promise.resolve();
  const report = onError || ((e) => console.warn('[nebula storage] flush 失败', e));

  const flush = () => {
    chain = chain.then(async () => {
      if (pending.size === 0) return;
      const batch = [...pending];
      pending.clear();
      try {
        const tx = db.transaction(STORE, 'readwrite');
        const store = tx.objectStore(STORE);
        for (const [key, op] of batch) {
          if (op === 'del') store.delete(key);
          else store.put(mirror.get(key), key);
        }
        await txDone(tx);
      } catch (e) {
        report(e);
      }
    });
    return chain;
  };

  const withPrefix = (prefix) =>
    [...mirror.keys()].filter((k) => !prefix || k.startsWith(prefix)).sort();

  return {
    // IndexedDB 是持久化存储。
    persistent: true,
    get(key) {
      return JSON.stringify({ v: mirror.has(key) ? mirror.get(key) : null });
    },
    put(key, valueJson) {
      mirror.set(key, JSON.parse(valueJson));
      pending.set(key, 'put');
      flush();
      return JSON.stringify({ ok: true });
    },
    del(key) {
      mirror.delete(key);
      pending.set(key, 'del');
      flush();
      return JSON.stringify({ ok: true });
    },
    keys(prefix) {
      return JSON.stringify({ keys: withPrefix(prefix) });
    },
    snapshot(prefix) {
      return JSON.stringify({
        items: withPrefix(prefix).map((k) => [k, mirror.get(k)]),
      });
    },
    /** 等所有待写落盘；页面卸载前可调用（不保证一定来得及）。 */
    flush() {
      return flush();
    },
    /** 关闭数据库连接。 */
    close() {
      db.close();
    },
  };
}
