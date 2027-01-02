// The TypeScript client as counterpart: pulls the directory and `main` from <mainUrl> into an
// empty replica, checks documents written by Rust, edits one, pushes it.
//   node ts-client.cjs <fixture.json> <mainUrl> [expected titles prefix]
const fs = require("fs");
const MDB = process.env.MINDOODB_DIR ?? require("path").resolve(__dirname, "../../mindoodb");
const core = require(`${MDB}/dist/core/index.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
// TS_SQLITE=<empty dir>: keep the replica in SQLite files like the Rust client, instead of in memory.
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const path = require("path"), stores = new Map();
const sqliteFactory = { createStore: (db, o) => {
  if (!stores.has(db)) stores.set(db, {
    docStore: openNodeSqliteStore(path.join(process.env.TS_SQLITE, db, "docs"), db, "docs", undefined, o).store,
    attachmentStore: openNodeSqliteStore(path.join(process.env.TS_SQLITE, db, "att"), db, "attachments", undefined, o).store });
  return stores.get(db);
} };
const print = console.log; console.log = () => {};
const f = JSON.parse(fs.readFileSync(process.argv[2], "utf8")), mainUrl = process.argv[3];
(async () => {
  const crypto = new NodeCryptoAdapter();
  const factory = new core.BaseMindooTenantFactory(process.env.TS_SQLITE ? sqliteFactory : new InMemoryContentAddressedStoreFactory(), crypto);
  const bag = new KeyBag(f.identity.userEncryptionKeyPair.privateKey, f.password, crypto);
  await bag.set("doc", f.tenantId, "default", Buffer.from(f.defaultKey, "base64"));
  await bag.set("doc", f.tenantId, "$publicinfos", Buffer.from(f.publicInfosKey, "base64"));
  const tenant = await factory.openTenant(f.tenantId, f.adminSigningPem, f.adminEncryptionPem, f.identity, f.password, bag);
  const dir = await tenant.openDB("directory", { adminOnlyDb: true });
  await dir.pullChangesFrom(await tenant.connectToServer(mainUrl, "directory"));
  await dir.syncStoreChanges();
  const db = await tenant.openDB("main"), remote = await tenant.connectToServer(mainUrl, "main");
  let t = Date.now();
  await db.pullChangesFrom(remote); await db.syncStoreChanges();
  const pullSeconds = (Date.now() - t) / 1000;
  const pullPeakRssMb = Math.round(process.resourceUsage().maxRSS / 1024);
  const ids = await db.getAllDocumentIds();
  let fromRust = 0, editedByRust = 0, readable = 0, target = null;
  for (const id of ids) {
    const d = (await db.getDocument(id)).getData();
    if (typeof d.title === "string") readable++;
    if (d.title?.startsWith("Aus Rust") && d.title.endsWith("geändert ✓") && d.done === true) { fromRust++; target ??= id; }
    if (d.editedBy === "rust") editedByRust++;
  }
  // The same update written by either side reads the same.
  const kinds = require("./kinds.cjs"), { id: kindsId, ...want } = f.kinds ?? {};
  let kindsFromRust = 0;
  for (const id of f.kinds ? ids : []) {
    if (id === kindsId || (await db.getDocument(id)).getData().kRich === undefined) continue;
    require("assert").deepStrictEqual(await kinds.read(db, id), want);
    kindsFromRust++;
  }
  // Files of both sides, and one of Rust's continued.
  const files = require("./files.cjs"), remoteFiles = await tenant.connectToServer(mainUrl, "main", "attachments");
  await db.pullChangesFrom(remoteFiles, { storeKind: "attachments" });
  const filesRead = await files.check(db);
  await files.append(db, "Datei aus Rust");
  await db.pushChangesTo(remoteFiles, { storeKind: "attachments" });
  await db.pushChangesTo(remote);
  // With a key that only reads, the same entries come.
  const { fetchInBackground } = require(`${MDB}/dist/appendonlystores/network/fetchInBackground.js`);
  const copy = new InMemoryContentAddressedStoreFactory().createStore("main").docStore;
  const fetched = await fetchInBackground(crypto, mainUrl, await tenant.createFetchKey(), [{ dbId: "main", target: copy }]);
  require("assert").deepStrictEqual((await copy.getAllIds()).sort(), (await db.getStore().getAllIds()).sort());
  const history = await require("./history.cjs").check(db);
  const archivesRead = await require("./archive.cjs").exchange(tenant, db, process.argv[2]);
  let edited = null;
  if (target) {
    await db.changeDoc(await db.getDocument(target), (d) => { d.getData().title = "Zurück aus TypeScript"; });
    await db.pushChangesTo(remote); edited = target;
  }
  print(JSON.stringify({ docs: ids.length, readable, fromRust, kindsFromRust, filesRead, archivesRead, history, editedByRust, editedByTs: edited, fetched: fetched.received.main, pullSeconds, pullPeakRssMb, peakRssMb: Math.round(process.resourceUsage().maxRSS / 1024) }));
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
