// Takes over the keys from a file of Rust as Haven does it, adds a new version, and writes its own file of them:
//   MINDOODB_DIR=... cargo test -p mdb-server --test app -- --ignored keys_with_typescript
const path = require("path"), fs = require("fs"), assert = require("assert");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
(async () => {
  const [from, to, password, newPassword] = process.argv.slice(2);
  const crypto = new NodeCryptoAdapter(), factory = new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const user = await factory.createUserId("CN=dora/O=test", "pw");
  const bag = new KeyBag(user.userEncryptionKeyPair.privateKey, "pw", crypto);
  const file = JSON.parse(fs.readFileSync(from, "utf8"));
  assert.equal(file.version, 1);
  await assert.rejects(bag.decryptAndImportKey("doc", file.keys[0].tenantId, file.keys[0].keyId, file.keys[0].encryptedKey, "wrong"));
  for (const k of file.keys) await bag.decryptAndImportKey(k.type, k.tenantId, k.keyId, k.encryptedKey, password);
  const { tenantId, keyId } = file.keys[0];
  assert.equal((await bag.getAllKeys("doc", tenantId, keyId)).length, file.keys.length);
  await new Promise((r) => setTimeout(r, 5));
  await bag.createDocKey(tenantId, keyId, Date.now());
  const keys = [];
  for (let i = 0; i <= file.keys.length; i++)
    keys.push({ type: "doc", tenantId, keyId, encryptedKey: await bag.encryptAndExportKeyVersion("doc", tenantId, keyId, i, newPassword) });
  fs.writeFileSync(to, JSON.stringify({ version: 1, keys }, null, 2));
})().catch((e) => { console.error(e); process.exit(1); });
