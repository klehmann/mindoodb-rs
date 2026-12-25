// Runs the tests of crates/wasm/src/checks.rs in browsers, each test by itself, with a server of
// this repository: node bindings/web/check.cjs [chromium] [webkit] [firefox]
// Needs wasm-pack. PLAYWRIGHT_DIR: a folder whose node_modules has playwright.
const http = require("http"), fs = require("fs"), path = require("path"), os = require("os"), { spawn, execFileSync } = require("child_process");
const pw = require(require.resolve("playwright", { paths: [process.env.PLAYWRIGHT_DIR ?? __dirname] }));
const root = path.resolve(__dirname, "../.."), pkg = path.join(root, "build/web-checks"), names = process.argv.slice(2);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "mdb-check-"));
const sysroot = execFileSync("rustc", ["--print", "sysroot"], { cwd: root }).toString().trim();
const host = /host: (.*)/.exec(execFileSync("rustc", ["-vV"], { cwd: root }).toString())[1];
const env = { ...process.env, AR_wasm32_unknown_unknown: `${sysroot}/lib/rustlib/${host}/bin/llvm-ar` };
const quiet = { cwd: root, env, stdio: ["ignore", "ignore", "inherit"] };
execFileSync("wasm-pack", ["build", "crates/wasm", "--profile", "checks", "--no-opt", "--target", "web", "--no-pack", "--out-dir", pkg, "--features", "checks"], quiet);
execFileSync("cargo", ["build", "-q", "--release", "-p", "mdb-server", "--example", "team"], quiet);

const worker = `import init, { use_opfs, check_names, run_check } from "/pkg/mindoodb_wasm.js";
onmessage = async ({ data: { name, args } }) => {
  const log = []; console.error = (...a) => log.push(a.join(" "));
  try { await init(); if (!name) return postMessage({ names: check_names() });
    await use_opfs("checks"); run_check(name, args); postMessage({}); }
  catch (e) { postMessage({ error: log.join("\\n") || String(e?.stack ?? e) }); }
};`;
const files = { "/": ["text/html", "<!doctype html><title>checks</title>"], "/worker.js": ["text/javascript", worker] };
for (const f of fs.readdirSync(pkg)) files[`/pkg/${f}`] = [f.endsWith(".wasm") ? "application/wasm" : "text/javascript", fs.readFileSync(path.join(pkg, f))];

(async () => {
  let failed = 0, team;
  try {
    const free = http.createServer().listen(0, "127.0.0.1"); await new Promise((ok) => free.on("listening", ok));
    const port = free.address().port; await new Promise((ok) => free.close(ok));
    team = spawn(path.join(root, "target/release/examples/team"), [dir, `http://127.0.0.1:${port}`], { stdio: ["ignore", "pipe", "inherit"] });
    await new Promise((ok, no) => { team.stdout.once("data", ok); team.once("exit", () => no(new Error("the server stopped"))); });
    // Page and server share one origin.
    const web = http.createServer((req, res) => {
      const file = files[req.url];
      if (file) { res.setHeader("content-type", file[0]); return res.end(file[1]); }
      const up = http.request({ port, host: "127.0.0.1", path: req.url, method: req.method, headers: req.headers }, (r) => { res.writeHead(r.statusCode, r.headers); r.pipe(res); });
      up.on("error", () => { res.statusCode = 502; res.end(); }); req.pipe(up);
    });
    await new Promise((ok) => web.listen(0, "127.0.0.1", ok));
    const url = `http://127.0.0.1:${web.address().port}`;
    const args = JSON.stringify({ server: url, password: "only-for-trying", account: JSON.parse(fs.readFileSync(path.join(dir, "anna/account.json"))), keys: [...fs.readFileSync(path.join(dir, "anna/keys.bag"))] });
    for (const name of names.length ? names : ["chromium", "webkit"]) {
      const ctx = await pw[name].launchPersistentContext(path.join(dir, name), { headless: true });
      const run = async (check) => {
        const page = await ctx.newPage(); await page.goto(url);
        const out = await page.evaluate((arg) => new Promise((ok) => {
          const w = new Worker("/worker.js", { type: "module" });
          w.onmessage = (e) => { w.terminate(); ok(e.data); }; w.onerror = (e) => ok({ error: e.message }); w.postMessage(arg);
        }), { name: check, args });
        await page.close(); return out;
      };
      const all = await run(), bad = all.names ? [] : [all.error];
      for (const check of all.names ?? []) { const { error } = await run(check); if (error) bad.push(`${check}: ${error.split("\n").slice(0, 6).join("\n")}`); }
      console.log(`${name}: ${(all.names?.length ?? 0) - bad.length} of ${all.names?.length ?? 0} fine`); bad.forEach((b) => console.log(b));
      failed += bad.length; await ctx.close();
    }
  } catch (e) { console.error(e); failed++; }
  team?.kill(); fs.rmSync(dir, { recursive: true, force: true }); process.exit(failed ? 1 : 0);
})();
