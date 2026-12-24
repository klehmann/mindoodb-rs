// Founds a test tenant on a running Node server, writes DOCS documents with
// the TypeScript client and pushes them. Writes a fixture file with the TEST
// identity's raw keys, which the Rust client reads. Test data only.
//   node seed.cjs <serverUrl> <sysadmin.json> <out.json> <docs> <changesPerDoc>
const fs = require("fs");
const MDB = process.env.MINDOODB_DIR ?? require("path").resolve(__dirname, "../../mindoodb");
const core = require(`${MDB}/dist/core/index.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { decryptPrivateKey } = require(`${MDB}/dist/core/crypto/privateKeyEncryption.js`);

const [, , url, adminFile, out, docsArg = "10000", changesArg = "3"] = process.argv;
const DOCS = Number(docsArg), CHANGES = Number(changesArg), PW = "bench-pass";
const kinds = require("./kinds.cjs");
const quiet = console.log; console.log = () => {};
const say = (...a) => quiet("[seed]", ...a);
const b64 = (b) => Buffer.from(b).toString("base64");

(async () => {
  const crypto = new NodeCryptoAdapter();
  const sys = JSON.parse(fs.readFileSync(adminFile, "utf8"));
  const factory = new core.BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const tenantId = `bench-${Date.now().toString(16)}`;
  const adminUser = await factory.createUserId(`cn=admin/o=${tenantId}`, PW);
  const user = await factory.createUserId(`cn=bench/o=${tenantId}`, PW);
  await factory.ensureUserKeyPair(user, PW);
  const { tenant, keyBag } = await factory.createTenant({ tenantId, adminUser, adminPassword: PW, appUser: user, userPassword: PW });
  tenant.noteUserDirectoryFetched();
  await tenant.reconcileUserKeys({ allowSelfCreate: true });
  const db = await tenant.openDB("main", require("./history.cjs").config);
  let t = Date.now();
  for (let i = 0; i < DOCS; i++) {
    const doc = await db.createDocument();
    for (let c = 0; c < CHANGES; c++) {
      await db.changeDoc(doc, (d) => {
        const x = d.getData();
        x.title = `Document ${i}`; x.status = c % 2 === 0 ? "open" : "done"; x.counter = c;
        x.body = `Doc ${i} rev ${c}: ` + "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(6);
      });
    }
  }
  // One document with every kind of value.
  const all = await db.createDocument({ initialValues: { title: "Alle Arten" } });
  await db.applyDocumentUpdate(all, kinds.update);
  const kindsOf = { id: all.getId(), ...(await kinds.read(db, all.getId())) };
  await require("./files.cjs").add(db, "Datei aus TypeScript", 300000);
  await require("./history.cjs").write(db, "Verlauf aus TypeScript");
  say(`wrote ${DOCS} docs in ${(Date.now() - t) / 1000}s`);
  await tenant.publishToServer(url, { systemAdminUser: sys.user, systemAdminPassword: sys.password, adminUsername: adminUser.username, adminSigningKey: adminUser.userSigningKeyPair.privateKey, adminPassword: PW });
  const push = async (id, auth) => {
    const l = await tenant.openDB(id, id === "directory" ? { adminOnlyDb: true } : undefined);
    await l.pushChangesTo(await tenant.connectToServer(url, id), auth ? { networkAuthOverride: auth } : undefined);
  };
  await push("directory", { user: adminUser, password: PW });
  await push(core.USER_DIRECTORY_DB_ID ?? "userdirectory");
  await db.pushChangesTo(await tenant.connectToServer(url, "main", "attachments"), { storeKind: "attachments" });
  t = Date.now(); await push("main"); say(`pushed main in ${(Date.now() - t) / 1000}s`);

  const raw = async (k, salt) => b64(new Uint8Array(await decryptPrivateKey(crypto, k, PW, salt)));
  const sampleIds = (await db.getAllDocumentIds()).slice(0, 5);
  const samples = [];
  for (const id of sampleIds) samples.push({ id, data: (await db.getDocument(id)).getData() });
  fs.writeFileSync(out, JSON.stringify({
    serverUrl: url, tenantId, dbId: "main", username: user.username, docs: DOCS, changes: CHANGES,
    signingPublicKeyPem: user.userSigningKeyPair.publicKey,
    signingPrivateKeyPkcs8: await raw(user.userSigningKeyPair.privateKey, "signing"),
    encryptedSigningKey: user.userSigningKeyPair.privateKey, password: PW,
    encryptionPublicKeyPem: user.userEncryptionKeyPair.publicKey,
    encryptionPrivateKeyPkcs8: await raw(user.userEncryptionKeyPair.privateKey, "encryption"),
    identity: user, adminSigningPem: adminUser.userSigningKeyPair.publicKey, adminEncryptionPem: adminUser.userEncryptionKeyPair.publicKey,
    publicInfosKey: b64(await keyBag.get("doc", tenantId, "$publicinfos")),
    defaultKey: b64(await keyBag.get("doc", tenantId, "default")), samples, kinds: kindsOf,
  }, null, 1));
  say("fixture written", out); process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
