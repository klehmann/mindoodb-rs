// Rescue devices, shares and helper packages of one implementation opened by the other
// (throwaway keys):
//   node interop/recovery.cjs fixture    writes crates/core/tests/recovery.json for `ts_recovery`
//   node interop/recovery.cjs check      opens what `ts_recovery` makes
const path = require("path"), fs = require("fs"), assert = require("assert"), { execFileSync } = require("child_process");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const at = (f) => require(`${MDB}/dist/core/recovery/${f}.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const crypto = new NodeCryptoAdapter();
const S = at("shamir"), D = at("rescueDevice"), P = at("recoveryPackage");
const b64 = (b) => Buffer.from(b).toString("base64"), unb64 = (s) => new Uint8Array(Buffer.from(s, "base64"));
const pairs = (all, k) => (k === 0 ? [[]] : all.flatMap((a, i) => pairs(all.slice(i + 1), k - 1).map((r) => [a, ...r])));

async function fixture() {
  const device = await D.generateRescueDevice(crypto), password = P.generateRecoveryPackagePassword(crypto);
  const common = { v: 1, kind: "mindoodb-recovery-share", tenantId: "acme", serverUrl: "https://sync.example.com", username: "cn=alice/o=acme", setupDocId: "rcv_1",
    threshold: 2, rescueSigningKeyFingerprint: device.signingKeyFingerprint, rescueApproval: "admin", rescueBlob: device.blob, helper: "cn=bob/o=acme", createdAt: 1700000000000 };
  const packages = [];
  for (const share of S.splitSecret(crypto, device.secret, 3, 2)) packages.push(await P.encryptRecoveryHelperPackage(crypto, { ...common, share: b64(share) }, password));
  const secret = crypto.getRandomValues(new Uint8Array(32));
  const v = { password, packages, signingPublicKey: device.signingPublicKey, encryptionPublicKey: device.encryptionPublicKey, secret: b64(secret), shares: S.splitSecret(crypto, secret, 5, 3).map(b64) };
  fs.writeFileSync(path.resolve(__dirname, "../crates/core/tests/recovery.json"), JSON.stringify(v, null, 1) + "\n");
}
async function check() {
  const args = ["test", "-q", "-p", "mindoodb-core", "--test", "ts_recovery", "--", "--ignored", "--nocapture", "packages_for_typescript"];
  const out = execFileSync("cargo", args, { cwd: path.resolve(__dirname, ".."), encoding: "utf8" });
  const v = JSON.parse(out.split("\n").find((l) => l.startsWith("@")).slice(1));
  const all = await Promise.all(v.packages.map((t) => P.decryptRecoveryHelperPackage(crypto, t, v.password)));
  for (const pair of pairs(all, 2)) {
    const { rescueDevice: d } = await P.combineRecoveryHelperPackages(crypto, pair);
    assert.deepEqual([d.signingPublicKey, d.encryptionPublicKey], [v.signingPublicKey, v.encryptionPublicKey]);
  }
  for (const some of pairs(v.shares.map(unb64), 3)) assert.equal(b64(S.combineShares(some)), v.secret);
  console.log("recovery packages ok");
}
({ fixture, check })[process.argv[2]]();
