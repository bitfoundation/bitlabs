// E2: serves this folder on loopback and runs the evaluation in Chromium, Firefox and WebKit (the browsers the .NET
// browser tests install). Usage: npm install && node run.mjs [count] [size]
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, firefox, webkit } from "playwright-core";

const root = fileURLToPath(new URL(".", import.meta.url));
const count = Number(process.argv[2] ?? 20000);
const size = Number(process.argv[3] ?? 2048);
const types = { ".html": "text/html", ".js": "text/javascript", ".mjs": "text/javascript", ".wasm": "application/wasm" };

const server = createServer(async (request, response) => {
  const path = normalize(decodeURIComponent(new URL(request.url, "http://localhost").pathname)).replace(/^([/\\])+/, "");
  const file = join(root, path || "index.html");
  if (!file.startsWith(root)) {
    response.writeHead(403).end();
    return;
  }
  try {
    const body = await readFile(file);
    response.writeHead(200, { "Content-Type": types[extname(file)] ?? "application/octet-stream" }).end(body);
  } catch {
    response.writeHead(404).end();
  }
});
await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
const url = `http://127.0.0.1:${server.address().port}/index.html?count=${count}&size=${size}`;

const results = {};
for (const [name, type] of [["chromium", chromium], ["firefox", firefox], ["webkit", webkit]]) {
  const browser = await type.launch();
  try {
    const page = await browser.newPage();
    await page.goto(url);
    await page.waitForFunction(() => window.evaluation !== undefined, null, { timeout: 15 * 60_000 });
    results[name] = await page.evaluate(() => window.evaluation);
  } catch (error) {
    results[name] = { error: String(error) };
  } finally {
    await browser.close();
  }
  console.log(name, JSON.stringify(results[name]));
}

server.close();
