// E2: IndexedDB in the page against SQLite-WASM on OPFS in a dedicated worker, for the IndexedDB store's access patterns.
const params = new URLSearchParams(location.search);
const count = Number(params.get("count") ?? 20000);
const size = Number(params.get("size") ?? 2048);
const batch = 1000;

function document(i) {
  return JSON.stringify({ id: `d${String(i).padStart(6, "0")}`, updatedAt: "5.0.n", deleted: false, title: "x".repeat(size) });
}

function request(req) {
  return new Promise((resolve, reject) => { req.onsuccess = () => resolve(req.result); req.onerror = () => reject(req.error); });
}

async function indexedDbRun() {
  const name = `eval-${crypto.randomUUID()}`;
  const open = indexedDB.open(name, 1);
  open.onupgradeneeded = () => open.result.createObjectStore("records", { keyPath: "id" });
  const db = await request(open);
  let started = performance.now();
  for (let start = 0; start < count; start += batch) {
    const tx = db.transaction("records", "readwrite", { durability: "strict" });
    const store = tx.objectStore("records");
    for (let i = start; i < Math.min(count, start + batch); i++) {
      store.put({ id: `d${String(i).padStart(6, "0")}`, current: document(i) });
    }
    await new Promise((resolve, reject) => { tx.oncomplete = resolve; tx.onerror = () => reject(tx.error); tx.onabort = () => reject(tx.error); });
  }
  const write = performance.now() - started;

  started = performance.now();
  const all = await request(db.transaction("records", "readonly").objectStore("records").getAll());
  const joined = "[" + all.map((r) => r.current).join(",") + "]";
  const scan = performance.now() - started;

  started = performance.now();
  const page = await request(db.transaction("records", "readonly").objectStore("records").getAll(null, 50));
  const first = performance.now() - started;
  db.close();
  indexedDB.deleteDatabase(name);
  return { write, scan, first, documents: all.length, page: page.length, bytes: joined.length };
}

function sqliteRun() {
  return new Promise((resolve, reject) => {
    const worker = new Worker(new URL("./sqlite-worker.js", import.meta.url), { type: "module" });
    worker.onmessage = (event) => { worker.terminate(); event.data.error ? reject(new Error(event.data.error)) : resolve(event.data); };
    worker.onerror = (event) => { worker.terminate(); reject(new Error(event.message)); };
    worker.postMessage({ count, size, batch });
  });
}

const result = { count, size, userAgent: navigator.userAgent };
try {
  result.indexedDb = await indexedDbRun();
} catch (error) {
  result.indexedDb = { error: String(error) };
}
try {
  result.sqliteOpfs = await sqliteRun();
} catch (error) {
  result.sqliteOpfs = { error: String(error) };
}

window.evaluation = result;
window.document.getElementById("out").textContent = JSON.stringify(result, null, 2);
