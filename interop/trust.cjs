// Builds a tenant with a revoked user, a delegated admin whose window ended and
// forged entries, and writes what the TypeScript implementation decides:
//   node trust.cjs <serverUrl> <sysadmin.json> <emptyDir> <acl: on|off>
// Result: <dir>/{directory.db,main.db,case.json}, the format of crates/core/tests/trust/*.
// `MDB_TRUST_DIR=<dir> cargo test -p mindoodb-core --test trust` compares a new one.
const fs = require("fs"), path = require("path");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const core = require(`${MDB}/dist/core/index.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const { stampEntryReceipt } = require(`${MDB}/dist/core/crypto/WitnessReceipt.js`);
const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
const [, , url, adminFile, dir, acl] = process.argv, PW = "bench-pass";
const print = console.log; console.log = console.warn = () => {};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
(async () => {
  const crypto = new NodeCryptoAdapter(), subtle = crypto.getSubtle(), sys = JSON.parse(fs.readFileSync(adminFile, "utf8"));
  const newFactory = () => new core.BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const f = newFactory(), tenantId = `trust-${acl}-${Date.now().toString(16)}`;
  const user = async (n) => { const u = await f.createUserId(`cn=${n}/o=${tenantId}`, PW); await f.ensureUserKeyPair(u, PW); return u; };
  const [admin, ann, alice, bob, bobAdmin, carol, dave, eve] = await Promise.all(["admin", "ann", "alice", "bob", "bobadmin", "carol", "dave", "eve"].map(user));
  const { tenant: annT, keyBag } = await f.createTenant({ tenantId, adminUser: admin, adminPassword: PW, appUser: ann, userPassword: PW });
  const key = async (id) => keyBag.get("doc", tenantId, id);
  const rootKey = admin.userSigningKeyPair.privateKey, bobKey = bobAdmin.userSigningKeyPair.privateKey;
  const open = async (who) => {
    const bag = new KeyBag(who.userEncryptionKeyPair.privateKey, PW, crypto);
    for (const id of ["default", "$publicinfos"]) await bag.set("doc", tenantId, id, await key(id));
    return newFactory().openTenant(tenantId, admin.userSigningKeyPair.publicKey, admin.userEncryptionKeyPair.publicKey, who, PW, bag);
  };
  const db = (t, id) => t.openDB(id, id === "directory" ? { adminOnlyDb: true } : undefined);
  const push = async (t, id, auth) => (await db(t, id)).pushChangesTo(await t.connectToServer(url, id), auth ? { networkAuthOverride: { user: auth, password: PW } } : undefined);
  const pull = async (t, id) => { const l = await db(t, id); await l.pullChangesFrom(await t.connectToServer(url, id)); await l.syncStoreChanges(); };
  const times = {}, mark = async (n) => { await sleep(25); times[n] = Date.now(); await sleep(25); };
  const pub = (u) => ({ username: u.username, userSigningPublicKey: u.userSigningKeyPair.publicKey, userEncryptionPublicKey: u.userEncryptionKeyPair.publicKey });

  await mark("before");
  const annD = await annT.openDirectory();
  if (acl === "on") await annD.setDefaultAccessPolicy({ disableAllAccessChecksAndPolicies: false }, rootKey, PW);
  await annT.publishToServer(url, { systemAdminUser: sys.user, systemAdminPassword: sys.password, adminUsername: admin.username, adminSigningKey: rootKey, adminPassword: PW });
  await annD.registerUser(pub(alice), rootKey, PW);
  await annD.registerUser(pub(bob), rootKey, PW);
  await annD.addAdminKey({ signingPublicKey: bobAdmin.userSigningKeyPair.publicKey, encryptionPublicKey: bobAdmin.userEncryptionKeyPair.publicKey, name: "Bob" }, rootKey, PW);
  await push(annT, "directory", admin); await mark("granted");

  // Alice works while she is granted; Bob registers Carol as delegated admin.
  const aliceT = await open(alice), bobT = await open(bob), docs = {};
  await pull(aliceT, "directory"); await pull(annT, "directory");
  const write = async (t, id, title) => { const l = await db(t, "main"); const d = id ? await l.getDocument(id) : await l.createDocument(); await l.changeDoc(d, (x) => { x.getData().title = title; }); return d.getId(); };
  docs.aliceBefore = await write(aliceT, null, "alice while granted");
  docs.ann = await write(annT, null, "ann");
  await push(aliceT, "main"); await push(annT, "main"); await pull(aliceT, "main"); await pull(annT, "main");
  const bobDir = async (u) => { await pull(bobT, "directory"); await (await bobT.openDirectory()).registerUser(pub(u), bobKey, PW); };
  await bobDir(carol); await push(bobT, "directory", bobAdmin); await pull(annT, "directory"); await mark("delegated");

  // Both lose their rights.
  await annD.revokeUser(alice.username, {}, rootKey, PW);
  await annD.setAdminKeyValidity(bobAdmin.userSigningKeyPair.publicKey, { validUntil: Date.now() }, rootKey, PW);
  await push(annT, "directory", admin); await pull(annT, "directory"); await mark("revoked");

  // Entries that no honest server passes on; an attacker would hand them over directly.
  const annMain = await db(annT, "main"), store = annMain.getStore(), known = new Set((await store.getAllIds()));
  const fresh = async (t, id) => { const s = (await db(t, id)).getStore(), have = id === "main" ? known : new Set(await (await db(annT, id)).getStore().getAllIds()); return s.getEntries((await s.getAllIds()).filter((x) => !have.has(x))); };
  const wit = await subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
  const witPem = `-----BEGIN PUBLIC KEY-----\n${Buffer.from(await subtle.exportKey("spki", wit.publicKey)).toString("base64")}\n-----END PUBLIC KEY-----`;
  const forged = [], take = async (t, f = (e) => e) => { for (const e of await fresh(t, "main")) { known.add(e.id); forged.push(await f(e)); } };
  docs.aliceAfter = await write(aliceT, null, "alice after revocation"); await take(aliceT);
  docs.aliceBackdatedNoSignature = await write(aliceT, null, "backdated without signature"); await take(aliceT, (e) => ({ ...e, receivedAt: times.granted }));
  const real = (await store.getEntries([...known])).find((e) => e.receivedByPublicKey);
  docs.aliceBackdatedWithWitnessKey = await write(aliceT, null, "backdated, names the real witness");
  await take(aliceT, (e) => ({ ...e, receivedAt: times.granted, receivedByPublicKey: real.receivedByPublicKey }));
  docs.aliceForeignWitness = await write(aliceT, null, "stamped by a foreign witness");
  await take(aliceT, async (e) => ({ ...e, ...(await stampEntryReceipt(e, { dbid: "main", receivedAt: times.granted }, { signingPrivateKey: wit.privateKey, publicKeyPem: witPem, subtle })) }));
  // An entry from before witnesses existed is judged at its createdAt. Two that only look like one.
  const now = Date.now; Date.now = () => times.granted + 1;
  docs.aliceLegacy = await write(aliceT, null, "backdated, posing as a legacy entry");
  await take(aliceT, ({ entryVersion, ...e }) => e);
  docs.aliceLegacyUnsigned = await write(aliceT, null, "the same without signed metadata"); Date.now = now;
  await take(aliceT, ({ entryVersion, metadataSignature, ...e }) => e);
  await write(aliceT, docs.ann, "ann, overwritten by revoked alice"); await take(aliceT);
  docs.eve = (await (await db(bobT, "main")).createDocument({ signingKeyPair: eve.userSigningKeyPair, signingKeyPassword: PW, initialValues: { title: "never granted" } })).getId(); await take(bobT);
  docs.exAdminBackdated = (await (await db(bobT, "main")).createDocument({ signingKeyPair: bobAdmin.userSigningKeyPair, signingKeyPassword: PW, initialValues: { title: "backdated by an ended admin" } })).getId();
  await take(bobT, (e) => ({ ...e, receivedAt: times.delegated }));
  await (await bobT.openDirectory()).registerUser(pub(dave), bobKey, PW).catch(() => {}); const bobLate = await fresh(bobT, "directory");
  await store.putEntries(forged); await (await db(annT, "directory")).getStore().putEntries(bobLate);

  // A fresh client reads both databases from SQLite files, which Rust then opens too.
  const copy = async (id) => {
    const src = (await db(annT, id)).getStore(), w = path.join(dir, `ts-${id}`); fs.mkdirSync(w, { recursive: true });
    const h = openNodeSqliteStore(w, id, "docs"); await h.store.putEntries(await src.getEntries(await src.getAllIds())); h.close();
    for (const n of fs.readdirSync(w)) if (n.startsWith("store.db")) fs.copyFileSync(path.join(w, n), path.join(dir, `${id}.db${n.slice(8)}`));
  };
  await copy("directory"); await copy("main");
  const bag = new KeyBag(ann.userEncryptionKeyPair.privateKey, PW, crypto);
  for (const id of ["default", "$publicinfos"]) await bag.set("doc", tenantId, id, await key(id));
  const made = new Map(), createStore = (id, o) => { if (!made.has(id)) made.set(id, { docStore: openNodeSqliteStore(path.join(dir, `ts-${id}`), id, "docs", undefined, o).store, attachmentStore: new InMemoryContentAddressedStoreFactory().createStore(id, o).attachmentStore }); return made.get(id); };
  const reader = await new core.BaseMindooTenantFactory({ createStore }, crypto).openTenant(tenantId, admin.userSigningKeyPair.publicKey, admin.userEncryptionKeyPair.publicKey, ann, PW, bag);
  const rd = await db(reader, "directory"); await rd.syncStoreChanges();
  const rm = await db(reader, "main"); await rm.syncStoreChanges();
  const D = await reader.openDirectory(), keys = { admin, ann, alice, bob, bobAdmin, carol, dave, eve }, verdicts = [];
  times.now = Date.now(); times.head = Number.MAX_SAFE_INTEGER;
  const has = (iter, pem) => [...iter].some((k) => k.replace(/\s+/g, "") === pem.replace(/\s+/g, ""));
  for (const [t, at] of Object.entries(times)) {
    const node = await D.getDirectoryStateAt(at), w = await D.getTrustedWitnessKeysAt(at);
    for (const [k, u] of Object.entries(keys)) { const pem = u.userSigningKeyPair.publicKey; verdicts.push({ t, at, key: k, pem, granted: has(node.bySigningKey.keys(), pem), admin: await reader.isAdminSigningKeyAt(pem, at === times.head ? Date.now() : at) }); }
    for (const [k, pem] of [["server", real.receivedByPublicKey], ["foreign", witPem]]) verdicts.push({ t, at, key: k, pem, witness: has(w, pem) });
  }
  const read = {};
  for (const [n, id] of Object.entries(docs)) read[n] = { id, title: await rm.getDocument(id).then((d) => d.getData().title ?? null, () => null) };
  fs.writeFileSync(path.join(dir, "case.json"), JSON.stringify({ tenantId, adminSigningPem: admin.userSigningKeyPair.publicKey, defaultKey: Buffer.from(await key("default")).toString("base64"), publicInfosKey: Buffer.from(await key("$publicinfos")).toString("base64"), aclActive: await D.isAccessControlActive(), directoryForged: bobLate.length, verdicts, docs: read }, null, 1));
  print(JSON.stringify({ acl, active: await D.isAccessControlActive(), forged: forged.length, directoryForged: bobLate.length, docs: Object.fromEntries(Object.entries(read).map(([k, v]) => [k, v.title])) }, null, 1));
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
