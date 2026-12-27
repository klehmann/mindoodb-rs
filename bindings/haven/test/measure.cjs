// The core and the TypeScript variant below Haven's own functions, with the same big database:
//   ROUNDS=3 DOCS=20000 interop/joining.sh ts node bindings/haven/test/measure.cjs
// Two dev servers: CORE (with the layer) and USUAL (without), see vite.rust.config.ts of the local copy.
const fs = require("fs"), os = require("os"), path = require("path"), { execSync, spawn } = require("child_process"), env = process.env;
const at = { core: env.CORE_URL ?? "http://127.0.0.1:6174", usual: env.USUAL_URL ?? "http://127.0.0.1:6175" };
const pw = require(require.resolve("playwright", { paths: [env.PLAYWRIGHT_DIR ?? __dirname] })), DOCS = Number(env.DOCS ?? 20000);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "haven-m-")), kind = env.BROWSER ?? "chromium";
const given = { server: env.MINDOODB_SERVER_URL, admin: JSON.parse(fs.readFileSync(env.MINDOODB_SERVER_USER, "utf8")), password: env.MINDOODB_SERVER_PASSWORD, docs: DOCS };
const parts = fs.readFileSync(`${__dirname}/measure.page.js`, "utf8");

// Others may keep the computer busy. At most an hour.
async function quiet() {
  for (let i = 0; i < 360 && os.loadavg()[0] > os.cpus().length / 2; i++) await new Promise((ok) => setTimeout(ok, 10000));
  return Math.round(os.loadavg()[0] * 10) / 10;
}

// Playwright keeps every answer of the server in the browser's memory, so it only makes the documents. The rest needs no more than this.
const shell = pw.chromium.executablePath().replace("/chromium-", "/chromium_headless_shell-").replace(/chrome-(mac[^/]*).*/, "chrome-headless-shell-$1/chrome-headless-shell");
async function plainPage(at, args) {
  // Otherwise it opens the page of the last time, too.
  fs.rmSync(path.join(at, "Default/Sessions"), { recursive: true, force: true });
  const browser = spawn(shell, ["--remote-debugging-port=0", "--no-first-run", `--user-data-dir=${at}`, ...args, "about:blank"], { stdio: "ignore" });
  const file = path.join(at, "DevToolsActivePort"); fs.rmSync(file, { force: true });
  for (let i = 0; i < 200 && !(fs.existsSync(file) && fs.readFileSync(file, "utf8").includes("\n")); i++) await new Promise((ok) => setTimeout(ok, 50));
  const port = fs.readFileSync(file, "utf8").split("\n")[0], pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  const line = new WebSocket(pages.find((p) => p.type === "page").webSocketDebuggerUrl), asked = new Map(); let n = 0;
  await new Promise((ok, no) => { line.onopen = ok; line.onerror = no; });
  const send = (method, params = {}, sessionId) => new Promise((ok, no) => { setTimeout(() => no(new Error(`${method}: no answer`)), 180_000).unref(); asked.set(++n, ok); line.send(JSON.stringify({ id: n, method, params, sessionId })); });
  // With PROFILE=<directory>: where the page and its workers spend their time, one file for each.
  const watched = new Map();
  const watch = async (id, what) => {
    watched.set(id, what);
    await send("Profiler.enable", {}, id); await send("Profiler.setSamplingInterval", { interval: 500 }, id); await send("Profiler.start", {}, id);
    await send("Target.setAutoAttach", { autoAttach: true, waitForDebuggerOnStart: false, flatten: true }, id);
  };
  line.onmessage = ({ data }) => {
    const m = JSON.parse(data); asked.get(m.id)?.(m); asked.delete(m.id);
    if (m.method === "Target.attachedToTarget") watch(m.params.sessionId, m.params.targetInfo.url.split("/").pop().split("?")[0]).catch(() => {});
  };
  return {
    async goto(url) { await send("Page.navigate", { url }); await new Promise((ok) => setTimeout(ok, 1000)); },
    async evaluate(what) {
      const { result: r, error } = await send("Runtime.evaluate", { expression: typeof what === "string" ? what : `(${what})()`, awaitPromise: true, returnByValue: true });
      if (error || r.exceptionDetails) throw new Error(JSON.stringify(error ?? r.exceptionDetails).slice(0, 500));
      return r.result.value;
    },
    startProfile: () => env.PROFILE && watch(undefined, "page"),
    async saveProfile(name) {
      if (!env.PROFILE) return;
      for (const [i, [id, what]] of [...watched].entries()) {
        const { result } = await send("Profiler.stop", {}, id);
        if (result?.profile) fs.writeFileSync(path.join(env.PROFILE, `${name}-${i}-${what}.cpuprofile`), JSON.stringify(result.profile));
      }
      watched.clear();
    },
    async close() { const over = new Promise((ok) => browser.once("exit", ok)); send("Browser.close").catch(() => {}); await over; },
  };
}

async function visit(which, profile, part, more = {}) {
  const load = part === "seed" ? 0 : await quiet(), problems = [], args = part === "seed" || !env.BROWSER_ARGS ? [] : env.BROWSER_ARGS.split(" ");
  let page, ctx;
  if (part === "seed" || kind !== "chromium") {
    ctx = await pw[kind].launchPersistentContext(path.join(dir, profile), { headless: true, args });
    page = ctx.pages()[0] ?? (await ctx.newPage());
    page.on("pageerror", (e) => problems.push(String(e)));
    page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
  } else { fs.mkdirSync(path.join(dir, profile), { recursive: true }); ctx = page = await plainPage(path.join(dir, profile), args); }
  // Memory of all processes of this browser that run pages and workers, while the part runs.
  let peak = 0, now = 0;
  const look = () => {
    try {
      const all = execSync("ps -axo pid,ppid,rss,command", { maxBuffer: 1 << 26 }).toString().split("\n").map((l) => /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(.*)/.exec(l)).filter(Boolean);
      const main = all.find((l) => l[4].includes(`--user-data-dir=${path.join(dir, profile)}`) && !l[4].includes("--type="))?.[1];
      const sum = all.filter((l) => l[2] === main && l[4].includes("--type=renderer")).reduce((n, l) => n + Number(l[3]), 0);
      now = Math.round(sum / 1024); peak = Math.max(peak, now);
    } catch {}
  };
  const timer = setInterval(look, 400);
  try {
    await page.goto(`${at[which]}/favicon.png`);
    // Loading the program is not what is compared.
    await page.evaluate(() => import("/src/lib/mindoodb/session.ts").then(() => 0)); look(); const before = now; peak = now;
    await page.startProfile?.();
    const out = await page.evaluate(`(${parts})(${JSON.stringify({ ...given, ...more, part })})`);
    await page.saveProfile?.(`${which}-${part}`);
    if (out.error) throw new Error(`${out.error}\n${JSON.stringify(out.times)}\n${problems.slice(0, 5).join("\n")}`);
    await new Promise((ok) => setTimeout(ok, 14000)); look();
    return { ...out, load, mb: { before, peak, after: now } };
  } finally { clearInterval(timer); await ctx.close(); }
}
(async () => {
  let code = 1;
  try {
    const seeded = env.SEED && fs.existsSync(env.SEED) ? JSON.parse(fs.readFileSync(env.SEED, "utf8")) : (await visit("core", "seed", "seed")).state;
    if (env.SEED) fs.writeFileSync(env.SEED, JSON.stringify(seeded)); console.log("seeded", DOCS);
    if (env.PART) return void ((code = 0), console.log(env.PART, JSON.stringify({ ...(await visit("core", "core", env.PART, { state: seeded })), state: undefined })));
    // Each round starts with nothing on the device, and the other one goes first.
    const both = (env.ONLY ?? "core,usual").split(",");
    for (let round = 0; round < Number(env.ROUNDS ?? 1); round++) for (const which of round % 2 ? [...both].reverse() : both) {
      const first = await visit(which, which + round, "first", { state: seeded }); console.log(which, "first", JSON.stringify({ ...first, state: undefined }));
      if (!env.PROFILE) for (const n of [1, 2]) console.log(which, "again", n, JSON.stringify(await visit(which, which + round, "again", { state: seeded })));
      fs.rmSync(path.join(dir, which + round), { recursive: true, force: true });
    }
    code = 0;
  } catch (e) { console.error(e.message); }
  finally { if (!env.KEEP) fs.rmSync(dir, { recursive: true, force: true }); process.exit(code); }
})();
