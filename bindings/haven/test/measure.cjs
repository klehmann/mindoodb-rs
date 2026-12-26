// The core and the TypeScript variant below Haven's own functions, with the same big database:
//   DOCS=20000 interop/joining.sh ts node bindings/haven/test/measure.cjs
// Two dev servers: CORE (with the layer) and USUAL (without), see vite.rust.config.ts of the local copy.
const fs = require("fs"), os = require("os"), path = require("path"), { execSync } = require("child_process"), env = process.env;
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

async function visit(which, profile, part, more = {}) {
  const load = part === "seed" ? 0 : await quiet();
  const ctx = await pw[kind].launchPersistentContext(path.join(dir, profile), { headless: true, args: part === "seed" || !env.BROWSER_ARGS ? [] : env.BROWSER_ARGS.split(" ") });
  const page = ctx.pages()[0] ?? (await ctx.newPage()), problems = [];
  page.on("pageerror", (e) => problems.push(String(e)));
  page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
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
    const out = await page.evaluate(`(${parts})(${JSON.stringify({ ...given, ...more, part })})`);
    if (out.error) throw new Error(`${out.error}\n${JSON.stringify(out.times)}\n${problems.slice(0, 5).join("\n")}`);
    await new Promise((ok) => setTimeout(ok, 3000)); look();
    return { ...out, load, mb: { before, peak, after: now } };
  } finally { clearInterval(timer); await ctx.close(); }
}
(async () => {
  let code = 1;
  try {
    const seeded = env.SEED && fs.existsSync(env.SEED) ? JSON.parse(fs.readFileSync(env.SEED, "utf8")) : (await visit("core", "seed", "seed")).state;
    if (env.SEED) fs.writeFileSync(env.SEED, JSON.stringify(seeded)); console.log("seeded", DOCS);
    if (env.PART) return void ((code = 0), console.log(env.PART, JSON.stringify({ ...(await visit("core", "core", env.PART, { state: seeded })), state: undefined })));
    for (const which of (env.ONLY ?? "core,usual").split(",")) {
      const first = await visit(which, which, "first", { state: seeded }); console.log(which, "first", JSON.stringify({ ...first, state: undefined }));
      for (const n of [1, 2]) console.log(which, "again", n, JSON.stringify(await visit(which, which, "again", { state: seeded })));
    }
    code = 0;
  } catch (e) { console.error(e.message); }
  finally { if (!env.KEEP) fs.rmSync(dir, { recursive: true, force: true }); process.exit(code); }
})();
