#!/usr/bin/env node
// Which TypeScript tests have a Rust counterpart. A Rust test names its originals
// with `// ts: <File> › <title>`. Writes PARITY.md; fails on a name that does not
// exist in TypeScript, so renamed or removed tests show up.
// node interop/parity.cjs [path to mindoodb] [pattern: list the open titles of these suites]
const fs = require("node:fs"), path = require("node:path");
const root = path.join(__dirname, ".."), tsRoot = path.resolve(process.argv[2] ?? process.env.MINDOODB_DIR ?? path.join(root, "../mindoodb"));
const ts = require(require.resolve("typescript", { paths: [tsRoot] }));

const walk = (d) => fs.readdirSync(d, { withFileTypes: true }).flatMap((e) =>
  ["node_modules", "target", "build", ".data"].includes(e.name) ? [] : e.isDirectory() ? walk(path.join(d, e.name)) : [path.join(d, e.name)]);

// First match wins; the numbers give the order of the work.
const AREAS = [
  ["10 benchmarks, logging, platform adapters", /Logging|browser-runtime|Bench|\.stress|profile\.spec|DynamicImportInterop|NeutralBundle|ReactNativeCrypto|WasmSqliteDriver|AutomergeBinary|Cloudflare/],
  ["1 entries, signatures, stores, codec", /BinaryEntryFraming|WitnessReceipt$|^WitnessReceipt|ReceiptValidation|StoreEntryTime|EntrySignature|ContentAddressedStore|Sqlite|StoreMigration|WitnessField|Ed25519|IdGeneration|V2Format|IndexedD|indexeddb|StoreBytes|Compression/],
  ["2 keys, identity, tenant", /KeyBag|Tenant(?!Http)|IdentityTools|canonicalUsername|CanonicalSetup|UsernameHashing|PublicInfosKey|KeyVisib|KeyDistribution|UserKey|DeviceKey|DeviceCert|DeviceDisc|MultiKey|SystemAdmin/],
  ["3 documents and attachments", /^(Document(?!FullText|Summary)|ChangeDoc|Create|Counter|Attachments|TextPatch|JsonPatch|RichText|StringWrites|TypedValues|LargeNumbers|CustomId|IdPrefix|ConcurrentChange|BulkDocument|ApplyChanges|AssumeUnique|Copy|Restore|Drafts|Ephemeral|DocState|ChangeAttribution|EncryptedFields|DatabaseId|Inaccessible|Undecrypt|Personal(Job|Shelf))/],
  ["4 directory, access control, quarantine", /Access|Directory|Userdirectory|Trust|Tier2|Quarantine|Policy|Evaluate|Grant|Admin|Capab|Guard|Builtin|Invariant|Author|Witness|Group|Crm|Rejection|RegisterUser|ReadIssued|PushQ/],
  ["5 sync and transport", /Sync|HttpTransport|AuthChallenge|Rpc|Network|RequestScheduler|Epoch|Peer|Iroh|ChunkedPull|Layered|UrlSafety|LiveChannel|TimestampProxy|SingleFlight|TokenExpiry|add-to-network|Changefeed|Reactive/],
  ["6 sealed documents, recovery, purge, wipe", /Sealed|Recovery|Purge|RemoteWipe|PaperRescue|Rescue|MultiDevice/],
  ["7 cache, materialization, history", /Cache|Materializ|History|TimeTravel|Activity|IterateChanges|LargeScale/],
  ["8 queries, views, full text", /Query|View|virtual-view|Sql|Summary|Fulltext|FullText|Expression|Aggregate|Collation|Filing|QueryAcross|VectorSearch|GeoSearch/],
  ["9 server, join, guests, media", /Server|Join|Guest|Deposit|Mail|Cors|Gateway|Endpoint|Domain|Ip|Shard|MindooURI|PersonalDelegation|Delivery/],
];
const areaOf = (f) => (AREAS.find(([, re]) => re.test(f)) ?? ["other"])[0];

// Titles come from the syntax tree; one built at run time counts by its source text.
function titles(file) {
  const src = ts.createSourceFile(file, fs.readFileSync(file, "utf8"), ts.ScriptTarget.Latest, true), out = [];
  const visit = (n) => {
    if (ts.isCallExpression(n) && n.arguments.length > 1) {
      let c = n.expression;
      while (ts.isPropertyAccessExpression(c) || ts.isCallExpression(c) || ts.isTaggedTemplateExpression(c)) c = c.expression ?? c.tag;
      if (ts.isIdentifier(c) && ["it", "test", "maybeIt"].includes(c.text) && !/\.(describe|step|beforeEach|afterEach|beforeAll|afterAll)$/.test(n.expression.getText())) {
        const t = n.arguments[0];
        out.push(ts.isStringLiteralLike(t) ? t.text : t.getText());
      }
    }
    ts.forEachChild(n, visit);
  };
  visit(src);
  return out;
}

// Tests about something that does not exist in Rust: [suite, how many of its tests are open, reason].
// They stay in the count as open. Another number means that someone has to look at them again.
const NOT_HERE = require("./not-in-rust.cjs");

const suites = new Map();
for (const f of walk(path.join(tsRoot, "src")).filter((f) => /\.(test|spec)\.ts$/.test(f)).sort())
  suites.set(path.basename(f).replace(/\.(test|spec)\.ts$/, (m) => (m === ".spec.ts" ? ".spec" : "")), { titles: titles(f), done: new Set() });

const unknown = [];
for (const f of walk(path.join(root, "crates")).filter((f) => f.endsWith(".rs")))
  for (const [, suite, title] of fs.readFileSync(f, "utf8").matchAll(/^\s*\/\/ ts: (.+?) › (.+)$/gm)) {
    const s = suites.get(suite);
    if (s?.titles.includes(title.trim())) s.done.add(title.trim());
    else unknown.push(`${path.relative(root, f)}: ${suite} › ${title}`);
  }

const openOf = (n) => [...(suites.get(n)?.titles ?? [])].filter((t) => !suites.get(n).done.has(t));
for (const [suite, count] of NOT_HERE) if (openOf(suite).length !== count)
  unknown.push(`interop/not-in-rust.cjs: ${suite} has ${openOf(suite).length} open tests, not ${count}`);
const explained = new Set(NOT_HERE.map(([suite]) => suite));
const toDo = [...suites.keys()].filter((n) => !explained.has(n)).flatMap((n) => openOf(n).map((t) => `${n} › ${t}`));

if (process.argv[3]) for (const [name, s] of suites) if (new RegExp(process.argv[3]).test(name))
  for (const t of s.titles) if (!s.done.has(t)) console.log(`${name} › ${t}`);

const areas = new Map([...AREAS.slice(1), ["other"], AREAS[0]].map(([n]) => [n, { suites: [], all: 0, done: 0 }]));
for (const [name, s] of suites) {
  const a = areas.get(areaOf(name)), done = s.titles.filter((t) => s.done.has(t)).length;
  a.suites.push(`${name} ${done}/${s.titles.length}`); a.all += s.titles.length; a.done += done;
}
const rows = [...areas].filter(([, a]) => a.all), sum = (k) => rows.reduce((n, [, a]) => n + a[k], 0);
const version = JSON.parse(fs.readFileSync(path.join(tsRoot, "package.json"))).version;
fs.writeFileSync(path.join(root, "PARITY.md"), `# Test parity with TypeScript ${version}

Goal: feature parity, with every TypeScript test reimplemented and passing. Generated by
\`node interop/parity.cjs\`; do not edit. A parameterised test counts once, so the total is
lower than the number Jest reports. A counted test names its original in the Rust source; whether it
passes is what \`cargo test\` says.

| Area | Suites | Tests | Ported |
|---|---|---|---|
${rows.map(([n, a]) => `| ${n} | ${a.suites.length} | ${a.all} | ${a.done} |`).join("\n")}
| **Total** | ${sum("suites") && suites.size} | ${sum("all")} | ${sum("done")} |

${rows.map(([n, a]) => `## ${n}\n\n${a.suites.join(", ")}`).join("\n\n")}

## Not ported

${sum("all") - sum("done") - toDo.length} tests are about something that does not exist in Rust. They count as open above.

${NOT_HERE.map(([suite, , why]) => `- **${suite}**: ${why}\n${openOf(suite).map((t) => `  - ${t}`).join("\n")}`).join("\n")}

${toDo.length ? `Still to do:\n\n${toDo.map((t) => `- ${t}`).join("\n")}` : "Nothing else is open."}
`);
console.log(`${sum("done")} of ${sum("all")} tests in ${suites.size} suites, ${toDo.length} still to do`);
if (unknown.length) { console.error("These names or numbers do not fit TypeScript:\n" + unknown.join("\n")); process.exit(1); }
