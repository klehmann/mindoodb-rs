// The TypeScript administration client against a server.
//   node admin.cjs <serverUrl> <sysadmin.json> <fixture.json of seed.cjs>
const fs = require("fs"), assert = require("assert");
const MDB = process.env.MINDOODB_DIR ?? require("path").resolve(__dirname, "../../mindoodb");
const { MindooDBServerAdmin } = require(`${MDB}/dist/core/MindooDBServerAdmin.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const [url, sys, f] = [process.argv[2], ...process.argv.slice(3, 5).map((p) => JSON.parse(fs.readFileSync(p, "utf8")))];
const print = console.log; console.log = () => {};
(async () => {
  const admin = new MindooDBServerAdmin({ serverUrl: url, systemAdminUser: sys.user, systemAdminPassword: sys.password, cryptoAdapter: new NodeCryptoAdapter() });
  const tenants = async () => (await admin.listTenants()).map((t) => t.tenantId ?? t);
  assert((await tenants()).includes(f.tenantId));
  const keys = { signingPublicKey: f.signingPublicKeyPem, encryptionPublicKey: f.encryptionPublicKeyPem };
  await admin.registerTenant("admin-probe", { adminSigningPublicKey: keys.signingPublicKey, adminEncryptionPublicKey: keys.encryptionPublicKey, publicInfosKey: f.publicInfosKey });
  assert((await tenants()).includes("admin-probe"));
  await admin.updateTenant("admin-probe", { defaultStoreType: "sqlite" });
  await admin.removeTenant("admin-probe");
  assert(!(await tenants()).includes("admin-probe"));
  await admin.addTrustedServer({ name: "CN=probe", ...keys });
  assert((await admin.listTrustedServers()).some((s) => s.name === "CN=probe"));
  await admin.removeTrustedServer("CN=probe");
  assert.equal((await admin.listTrustedServers()).length, 0);
  const before = await admin.getConfig();
  await admin.updateConfig({ ...before, capabilities: { ...before.capabilities, "GET:/system/tenants": [{ username: "CN=reader", publicsignkey: keys.signingPublicKey }] } });
  const [backup] = await admin.listConfigBackups();
  assert.deepEqual((await admin.getConfigBackup(backup.file)).config, before);
  await admin.updateConfig(before);
  print("TypeScript administration client: ok"); process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
