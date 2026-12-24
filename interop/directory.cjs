// Opens a tenant that Rust wrote (test directory_for_typescript, throwaway keys)
// with the TypeScript code: node interop/directory.cjs <directory>
const path = require("path"), fs = require("fs"), assert = require("assert");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
const { readTenantSetupLabel, readTenantSetupAdministrators } = require(`${MDB}/dist/core/tenantSetup.js`);
const log = console.log; console.log = console.info = () => {};
(async () => {
  const dir = path.resolve(process.argv[2]), i = JSON.parse(fs.readFileSync(path.join(dir, "info.json"), "utf8"));
  const crypto = new NodeCryptoAdapter(), factory = new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const bag = new KeyBag(i.me.userEncryptionKeyPair.privateKey, i.password, crypto);
  await bag.set("doc", i.tenantId, "default", new Uint8Array(32).fill(1));
  await bag.set("doc", i.tenantId, "$publicinfos", new Uint8Array(32).fill(2));
  const tenant = await factory.openTenant(i.tenantId, i.admin.userSigningKeyPair.publicKey, i.admin.userEncryptionKeyPair.publicKey, i.me, i.password, bag);
  for (const id of ["directory", "main"]) {
    const { store, close } = openNodeSqliteStore(path.join(dir, id, "docs"), id, "docs");
    await (await tenant.openDB(id)).pullChangesFrom(store);
    close();
  }
  const directory = await tenant.openDirectory();
  const devices = await directory.getUserKeyPairs(i.me.username);
  assert.deepEqual(devices.map((d) => [d.signingPublicKey, d.encryptionPublicKey, d.label]),
    [[i.me.userSigningKeyPair.publicKey, i.me.userEncryptionKeyPair.publicKey, "desktop"]]);
  assert.equal((await directory.getUserBySigningPublicKey(i.me.userSigningKeyPair.publicKey)).username, i.me.username);
  assert.equal(await directory.validatePublicSigningKey(i.me.userSigningKeyPair.publicKey), true);
  assert.equal(await directory.validatePublicSigningKey(i.other.userSigningKeyPair.publicKey), false);
  assert.equal(await directory.isUserRevoked(i.other.username), true);
  assert.deepEqual(await directory.getGroupMembers("developers"), ["CN=bob/O=x"]);
  assert.ok((await directory.getUserNamesList("CN=bob/O=x")).includes("developers"));
  const db = await tenant.openDB("directory");
  assert.equal(await readTenantSetupLabel(db, tenant), "Acme");
  assert.deepEqual((await readTenantSetupAdministrators(db, tenant)).map((a) => [a.username, a.keyPairs[0].signingPublicKey]),
    [[i.admin.username, i.admin.userSigningKeyPair.publicKey]]);
  assert.equal((await directory.getDBSettings("main")).getData().maxDocuments, 7);
  const data = (await (await tenant.openDB("main")).getDocument("d")).getData();
  assert.equal(data.title, "from Rust");
  assert.deepEqual(JSON.parse(JSON.stringify(data.list)), ["a", { b: 1 }]);
  // And TypeScript can go on with what Rust wrote.
  await directory.registerUser(factory.toPublicUserId(i.other), i.admin.userSigningKeyPair.privateKey, i.password);
  assert.equal(await directory.isUserRevoked(i.other.username), false);
  log("TypeScript reads users, revocation, groups, settings and documents");
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
