// Runs the browser probe headless: node probe.cjs <fixture.json> <chromium|webkit|firefox> [title]
// PLAYWRIGHT_DIR: a folder whose node_modules has playwright.
const http = require("http"), fs = require("fs"), path = require("path");
const pw = require(require.resolve("playwright", { paths: [process.env.PLAYWRIGHT_DIR ?? __dirname] }));
const [, , fixtureFile, browserName = "chromium", title = ""] = process.argv;
const fixture = JSON.parse(fs.readFileSync(fixtureFile, "utf8")), pkg = path.resolve(__dirname, "../../build/web");
const files = { "/": ["text/html", () => "<!doctype html><title>probe</title>"], "/worker.js": ["text/javascript", () => fs.readFileSync(path.join(__dirname, "worker.js"))] };
for (const f of fs.readdirSync(pkg)) files[`/pkg/${f}`] = [f.endsWith(".wasm") ? "application/wasm" : "text/javascript", () => fs.readFileSync(path.join(pkg, f))];
// Page and sync API share one origin, everything else goes to the MindooDB server.
const server = http.createServer((req, res) => {
  const file = files[req.url];
  if (file) { res.setHeader("content-type", file[0]); return res.end(file[1]()); }
  const up = http.request(fixture.serverUrl + req.url, { method: req.method, headers: { ...req.headers, host: new URL(fixture.serverUrl).host } }, (r) => { res.writeHead(r.statusCode, r.headers); r.pipe(res); });
  up.on("error", () => { res.statusCode = 502; res.end(); }); req.pipe(up);
});
server.listen(0, "127.0.0.1", async () => {
  const profile = fs.mkdtempSync(path.join(require("os").tmpdir(), "mdb-web-"));
  let code = 1;
  try {
    const ctx = await pw[browserName].launchPersistentContext(profile, { headless: true });
    const run = async (t) => {
      const page = await ctx.newPage(); await page.goto(`http://127.0.0.1:${server.address().port}/`);
      const out = await page.evaluate((arg) => new Promise((ok) => {
        const w = new Worker("/worker.js", { type: "module" });
        w.onmessage = (e) => { w.terminate(); ok(e.data); }; w.onerror = (e) => ok({ error: e.message }); w.postMessage(arg);
      }), { fixture, dir: "mdb", title: t });
      await page.close(); return out;
    };
    const first = await run(title), again = await run("");
    console.log(JSON.stringify({ browser: browserName, version: ctx.browser()?.version(), first, afterReload: again }, null, 1));
    code = first.error || again.error ? 1 : 0; await ctx.close();
  } catch (e) { console.error(e); }
  fs.rmSync(profile, { recursive: true, force: true }); process.exit(code);
});
