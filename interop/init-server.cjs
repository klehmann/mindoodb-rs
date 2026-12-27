// Creates a server data dir plus a system admin for the benchmark.
//   node init-server.cjs <dataDir> <sysadmin.json>
const fs = require("fs");
const MDB = process.env.MINDOODB_DIR ?? require("path").resolve(__dirname, "../../mindoodb");
const core = require(`${MDB}/dist/core/index.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const [, , dir, adminOut] = process.argv;
(async () => {
  console.log = () => {};
  const f = new core.BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), new NodeCryptoAdapter());
  const server = await f.createUserId("CN=bench-server", "server-pass");
  const user = await f.createUserId("cn=sysadmin/o=bench", "sys-pass");
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(`${dir}/server.identity.json`, JSON.stringify(server, null, 2));
  fs.writeFileSync(`${dir}/trusted-servers.json`, "[]");
  fs.writeFileSync(`${dir}/config.json`, JSON.stringify({
    capabilities: { "ALL:/system/*": [{ username: user.username, publicsignkey: user.userSigningKeyPair.publicKey }],
      // Everybody may bring a tenant.
      ...(process.env.ANYONE && { "POST:/system/tenants/*": [{ username: "*", publicsignkey: "*" }] }) },
    rateLimits: { sync: { windowMs: 60000, max: 1000000 }, auth: { windowMs: 60000, max: 100000 } },
  }, null, 2));
  fs.writeFileSync(adminOut, JSON.stringify({ user, password: "sys-pass" }));
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
