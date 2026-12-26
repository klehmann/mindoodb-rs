// Chromium fills MindooDB's IndexedDB store, Haven's SQLite takes it over and encrypts it, Rust reads the file:
//   MINDOODB_DIR=<sources with node_modules> HAVEN_DIR=<sources> PLAYWRIGHT_DIR=<...> node interop/haven/run.cjs
const http = require("http"), fs = require("fs"), os = require("os"), path = require("path"), { execFileSync } = require("child_process");
const pw = require(require.resolve("playwright", { paths: [process.env.PLAYWRIGHT_DIR ?? __dirname] }));
const mdb = path.resolve(process.env.MINDOODB_DIR), cipher = path.resolve(process.env.HAVEN_DIR, "src/vendor/sqlite3mc");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mdb-haven-")), at = (n) => path.join(dir, n);
(async () => {
  let ok = false;
  try {
    fs.writeFileSync(at("empty.js"), "export default {}");
    fs.writeFileSync(at("worker.ts"), fs.readFileSync(path.join(__dirname, "worker.ts"), "utf8").replaceAll("MDB/", `${mdb}/`));
    execFileSync(path.join(mdb, "node_modules/.bin/esbuild"), [at("worker.ts"), "--bundle", "--format=esm", "--external:/sqlite3.mjs", `--alias:crypto=${at("empty.js")}`, `--outfile=${at("worker.js")}`, "--log-level=error"], { stdio: "inherit" });
    const files = { "/": ["text/html", "<title>x</title>"], "/worker.js": ["text/javascript", fs.readFileSync(at("worker.js"))],
      "/sqlite3.mjs": ["text/javascript", fs.readFileSync(path.join(cipher, "sqlite3.mjs"))], "/sqlite3.wasm": ["application/wasm", fs.readFileSync(path.join(cipher, "sqlite3.wasm"))] };
    const web = http.createServer((q, r) => { const f = files[q.url]; if (!f) { r.statusCode = 404; return r.end(); } r.setHeader("content-type", f[0]); r.end(f[1]); });
    await new Promise((done) => web.listen(0, "127.0.0.1", done));
    const ctx = await pw.chromium.launchPersistentContext(at("profile"), { headless: true }), page = await ctx.newPage();
    await page.goto(`http://127.0.0.1:${web.address().port}`);
    const out = await page.evaluate(() => new Promise((done) => {
      const w = new Worker("/worker.js", { type: "module" });
      w.onerror = (e) => done({ error: e.message }); w.onmessage = ({ data }) => done({ ...data, bytes: data.bytes && [...data.bytes] }); w.postMessage(0);
    }));
    await ctx.close(); web.close();
    if (out.error) throw new Error(out.error);
    fs.writeFileSync(at("haven.db"), Buffer.from(out.bytes));
    execFileSync("cargo", ["test", "-q", "-p", "mindoodb-core", "--test", "ts_store", "file_of_haven", "--", "--ignored"], { cwd: path.resolve(__dirname, "../.."), stdio: "inherit", env: { ...process.env, MDB_HAVEN_FILE: at("haven.db") } });
    ok = true;
  } catch (e) { console.error(e); }
  fs.rmSync(dir, { recursive: true, force: true }); process.exit(ok ? 0 : 1);
})();
