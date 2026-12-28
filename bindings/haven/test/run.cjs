// Haven's own functions over the core, at the server of interop/joining.sh, in a browser:
//   interop/joining.sh ts|rust node bindings/haven/test/run.cjs [chromium], with PAGE=directory for the directory
// HAVEN is the address of a running dev server with the layer, see vite.rust.config.ts of the local copy.
const fs = require("fs"), path = require("path"), env = process.env, HAVEN = env.HAVEN ?? "http://127.0.0.1:6174";
const pw = require(require.resolve("playwright", { paths: [env.PLAYWRIGHT_DIR ?? __dirname] }));
const admin = JSON.parse(fs.readFileSync(env.MINDOODB_SERVER_USER, "utf8"));
const body = fs.readFileSync(`${__dirname}/${env.PAGE ?? "page"}.js`, "utf8").replace(/^\/\/.*\n/gm, "");
(async () => {
  // WebKit keeps no files without a profile.
  const dir = fs.mkdtempSync(path.join(require("os").tmpdir(), "haven-"));
  const ctx = await pw[process.argv[2] ?? "chromium"].launchPersistentContext(dir, { headless: true });
  let code = 1;
  try {
    const page = await ctx.newPage(), log = [];
    page.on("console", (m) => (m.type() === "error" || /\[core\]/.test(m.text())) && log.push(m.text()));
    page.on("pageerror", (e) => log.push(String(e)));
    await page.goto(`${HAVEN}/favicon.png`);
    // WebKit has one place for all profiles.
    await page.evaluate(async () => { const root = await navigator.storage.getDirectory(); for await (const name of root.keys()) await root.removeEntry(name, { recursive: true }); });
    const given = { automerge: `/@fs${require("fs").realpathSync(`${__dirname}/../../../../haven-rust/node_modules/@automerge/automerge`)}/dist/mjs/entrypoints/fullfat_base64.js`, sdk: `/@fs${require.resolve("mindoodb-app-sdk", { paths: [`${__dirname}/../../../../haven-rust`] })}`, server: env.MINDOODB_SERVER_URL, ticket: env.MINDOODB_SERVER_TICKET, relay: env.MINDOODB_RELAY, direct: `/@fs${path.resolve(__dirname, "../../web/dist/web/src/direct.js")}`, admin, password: env.MINDOODB_SERVER_PASSWORD };
    const over = new Promise((ok) => setTimeout(() => ok({ error: "no end" }), 240_000).unref());
    const out = await Promise.race([page.evaluate(`(${body})(${JSON.stringify(given)})`).catch((e) => ({ error: String(e) })), over]);
    console.log(JSON.stringify(out, null, 1));
    if (log.length) console.log(log.slice(0, 30).join("\n"));
    code = out.error ? 1 : 0;
  } finally { await ctx.close(); fs.rmSync(dir, { recursive: true, force: true }); process.exit(code); }
})();
