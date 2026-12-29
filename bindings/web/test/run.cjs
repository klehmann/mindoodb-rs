// Runs page.ts in browsers, each test in a profile of its own, with a server of this repository:
// node bindings/web/test/run.cjs [chromium] [webkit]. Before: build.sh, and the examples `team` (mdb-server) and `relay` (mdb-iroh). PLAYWRIGHT_DIR as in check.cjs.
// RELAY=public uses those of n0 instead, over the internet, which let some 50 KB per second through: RELAY=public TEST=irectly node bindings/web/test/run.cjs
// With interop/joining.sh only the ways into a tenant, at its server.
const http = require("http"), fs = require("fs"), path = require("path"), os = require("os"), { spawn } = require("child_process");
const web = path.resolve(__dirname, ".."), root = path.resolve(web, "../.."), names = process.argv.slice(2), env = process.env;
const pw = require(require.resolve("playwright", { paths: [process.env.PLAYWRIGHT_DIR ?? __dirname] }));
const team = process.env.TEAM ?? path.join(root, "target/release/examples/team"), dir = fs.mkdtempSync(path.join(os.tmpdir(), "mdb-web-"));
const relays = process.env.RELAY ?? path.join(path.dirname(team), "relay");
const page = `<!doctype html><title>tests</title><body><script type="importmap">{"imports":{"#core":"/dist/web/src/core.js"}}</script><script type="module" src="/dist/web/test/page.js"></script>`;
const types = { ".js": "text/javascript", ".wasm": "application/wasm" };

(async () => {
  let failed = 0, server, relay;
  try {
    const free = http.createServer().listen(0, "127.0.0.1"); await new Promise((ok) => free.on("listening", ok));
    const port = free.address().port; await new Promise((ok) => free.close(ok));
    const site = http.createServer((req, res) => {
      const at = decodeURIComponent(req.url.split("?")[0]);
      if (at === "/") { res.setHeader("content-type", "text/html"); return res.end(page); }
      if (at === "/user") return res.end(JSON.stringify({ file: fs.readFileSync(env.MINDOODB_SERVER_USER, "utf8"), password: env.MINDOODB_SERVER_PASSWORD }));
      if (at.startsWith("/dist/") && !at.includes("..")) {
        const file = path.join(web, at); res.setHeader("content-type", types[path.extname(file)] ?? "text/plain");
        return fs.createReadStream(file).on("error", () => { res.statusCode = 404; res.end(); }).pipe(res);
      }
      res.statusCode = 404; res.end();
    });
    await new Promise((ok) => site.listen(0, "127.0.0.1", ok));
    const url = `http://127.0.0.1:${site.address().port}`;
    // Of our own: nobody else is needed for the direct connections either.
    if (relays !== "public") relay = spawn(relays, { stdio: ["ignore", "pipe", "inherit"] });
    const relayUrl = relay && await new Promise((ok, no) => (relay.once("exit", () => no(new Error("the relay stopped"))), relay.stdout.once("data", (d) => ok(String(d).trim()))));
    server = spawn(team, [dir, `http://127.0.0.1:${port}`], { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, MINDOODB_CORS_ORIGIN: url, MINDOODB_RELAY: relayUrl ?? "public" } });
    let said = ""; server.stdout.on("data", (d) => (said += d));
    const link = await new Promise((ok, no) => {
      server.once("exit", () => no(new Error("the server stopped")));
      const t = setInterval(() => { const m = /^\S{40,}$/m.exec(said); if (m) { clearInterval(t); ok(m[0]); } }, 50);
    });
    const one = async (type, test) => {
      const ctx = await type.launchPersistentContext(fs.mkdtempSync(path.join(dir, "profile-")), { headless: true });
      try {
        const p = ctx.pages()[0] ?? (await ctx.newPage()), log = [];
        p.on("console", (m) => m.type() === "error" && log.push(m.text())); 
        let tell; const said = new Promise((ok) => (tell = ok)); await p.exposeFunction("report", (r) => tell(r));
        p.on("pageerror", (e) => tell({ error: String(e) }));
        const over = new Promise((ok) => setTimeout(() => ok({ error: `no end\n${log.join("\n")}` }), relay && !env.MINDOODB_SERVER_URL ? 60_000 : 180_000).unref());
        await p.goto(`${url}/?${new URLSearchParams({ link, ...(relayUrl && { relay: relayUrl }), ...(test && { test }), ...(env.MINDOODB_SERVER_URL && { server: env.MINDOODB_SERVER_URL }) })}`);
        return await Promise.race([said, over]);
      } finally { await ctx.close(); }
    };
    for (const name of names.length ? names : ["chromium", "webkit"]) {
      const { names: tests = [], error } = await one(pw[name]), bad = error ? [error] : [];
      const mine = tests.filter((t) => t.includes(env.TEST ?? "") && !env.MINDOODB_SERVER_URL || env.MINDOODB_SERVER_URL && /ways into|more for/.test(t) && t.includes(env.TEST ?? "")), todo = [...mine], work = async () => {
        for (let t; (t = todo.shift()); ) {
          const { error } = await one(pw[name], t); if (!error) continue;
          bad.push(t); console.log(`${name}, ${t}: ${error.split("\n").slice(0, 8).join("\n")}`);
        }
      };
      // There, all tests also share the files.
      await Promise.all(name === "webkit" ? [work()] : [work(), work(), work()]);
      console.log(`${name}: ${mine.length - bad.length} of ${mine.length} fine`); if (error) console.log(error);
      failed += bad.length;
      // A server lets one address ask only a few times in a minute.
      if (env.MINDOODB_SERVER_URL && name !== (names.at(-1) ?? "webkit")) await new Promise((ok) => setTimeout(ok, 60_000));
    }
  } catch (e) { console.error(e); failed++; }
  server?.kill(); relay?.kill(); fs.rmSync(dir, { recursive: true, force: true }); process.exit(failed ? 1 : 0);
})();
