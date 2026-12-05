// E2: SQLite-WASM on OPFS (opfs-sahpool: synchronous access handles, no COOP/COEP needed) in a dedicated worker.
import sqlite3InitModule from "./node_modules/@sqlite.org/sqlite-wasm/dist/index.mjs";

self.onmessage = async (event) => {
  const { count, size, batch } = event.data;
  try {
    const sqlite3 = await sqlite3InitModule();
    const pool = await sqlite3.installOpfsSAHPoolVfs({ name: `eval-${crypto.randomUUID()}`, clearOnInit: true });
    const db = new pool.OpfsSAHPoolDb("/eval.db");
    db.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE records (id TEXT PRIMARY KEY, current TEXT NOT NULL) WITHOUT ROWID;");
    const body = "x".repeat(size);
    let started = performance.now();
    const insert = db.prepare("INSERT INTO records (id, current) VALUES (?, ?)");
    for (let start = 0; start < count; start += batch) {
      db.exec("BEGIN");
      for (let i = start; i < Math.min(count, start + batch); i++) {
        const id = `d${String(i).padStart(6, "0")}`;
        insert.bind([id, JSON.stringify({ id, updatedAt: "5.0.n", deleted: false, title: body })]).stepReset();
      }
      db.exec("COMMIT");
    }
    insert.finalize();
    const write = performance.now() - started;

    started = performance.now();
    const all = db.selectValues("SELECT current FROM records ORDER BY id");
    const joined = "[" + all.join(",") + "]";
    const scan = performance.now() - started;

    started = performance.now();
    const page = db.selectValues("SELECT current FROM records ORDER BY id LIMIT 50");
    const first = performance.now() - started;
    db.close();
    await pool.removeVfs();
    self.postMessage({ write, scan, first, documents: all.length, page: page.length, bytes: joined.length });
  } catch (error) {
    self.postMessage({ error: String(error && error.stack || error) });
  }
};
