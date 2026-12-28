// The phone of Alice in TypeScript, while `admin_parts.rs` is her laptop. They exchange over the stores in DIR, and
// wait for each other with files. The Rust test starts this:
//   MINDOODB_DIR=<checkout with dist> cargo test -p mindoodb-core --test admin_parts -- --ignored
const path = require("path"), fs = require("fs"), assert = require("assert");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
const { readAdminEmergencyCode } = require(`${MDB}/dist/core/recovery/adminKeyParts.js`);
const log = console.log; console.log = console.info = () => {};
(async () => {
  const dir = path.resolve(process.argv[2]), i = JSON.parse(fs.readFileSync(path.join(dir, "info.json"), "utf8"));
  const crypto = new NodeCryptoAdapter(), factory = new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const bag = new KeyBag(i.phone.userEncryptionKeyPair.privateKey, i.password, crypto);
  await bag.set("doc", i.tenantId, "default", new Uint8Array(32).fill(1));
  await bag.set("doc", i.tenantId, "$publicinfos", new Uint8Array(32).fill(2));
  const tenant = await factory.openTenant(i.tenantId, i.admin.userSigningKeyPair.publicKey, i.admin.userEncryptionKeyPair.publicKey, i.phone, i.password, bag);
  const each = async (what) => {
    for (const id of ["directory", "userdirectory"]) {
      const s = openNodeSqliteStore(path.join(dir, id, "docs"), id, "docs");
      await (await tenant.openDB(id))[what](s.store);
      s.close();
    }
  };
  const done = (name, v = {}) => { const f = path.join(dir, name); fs.writeFileSync(`${f}.new`, JSON.stringify(v)); fs.renameSync(`${f}.new`, f); };
  const wait = async (name) => {
    for (let n = 0; !fs.existsSync(path.join(dir, name)); n++) { assert.ok(n < 600, `no ${name}`); await new Promise((ok) => setTimeout(ok, 50)); }
  };
  await each("pullChangesFrom");
  tenant.noteUserDirectoryFetched();
  assert.equal((await tenant.reconcileUserKeys()).state, "approved");

  // The laptop shared the key and asks this device.
  const [shared, more] = await tenant.listSharedAdminKeys();
  assert.ok(shared.docId === i.shared && !more);
  assert.deepEqual((await tenant.listAdminKeyPartHolders(shared.docId)).map((h) => h.label).sort(), ["device", "phone"]);
  const sheet = readAdminEmergencyCode(i.sheet);
  assert.equal(sheet.secret, i.secret);
  assert.equal(await tenant.openSharedAdminKey(shared.docId, sheet.parts[0]), i.secret);
  const requests = await tenant.listAdminKeyPartRequests();
  assert.deepEqual(requests.map((r) => [r.id, r.device, r.reason]), [[i.request, "device", "Let Ben in"]]);
  await tenant.answerAdminKeyPartRequest(i.request, true);
  await each("pushChangesTo");
  done("answered.json");

  // And the other way round.
  await wait("read.json");
  const next = await tenant.shareAdminKey({ admin: shared.admin, adminPassword: i.secret });
  const asked = await tenant.requestAdminKeyPart(next.docId, "Remove Ben");
  await each("pushChangesTo");
  done("asked.json", { shared: next.docId, request: asked.id, secret: next.secret, sheet: next.emergencyCode });
  await wait("allowed.json");
  await each("pullChangesFrom");
  const answer = await tenant.readAdminKeyPartAnswer(asked);
  assert.equal(answer.state, "allowed");
  assert.equal(await tenant.openSharedAdminKey(next.docId, answer.part), next.secret);
  log("an administrator's key in parts: both ways");
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
