// Opens an identity that Rust wrote (test identity_for_typescript) with the
// TypeScript code: node interop/identity.cjs <file>
const path = require("path"), fs = require("fs");
const MDB = process.env.MDB || path.join(__dirname, "../../mindoodb");
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { decryptPrivateKey } = require(`${MDB}/dist/core/crypto/privateKeyEncryption.js`);
(async () => {
  const crypto = new NodeCryptoAdapter(), subtle = crypto.getSubtle();
  const id = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
  const der = (pem) => Buffer.from(pem.replace(/-----[^-]+-----|\s/g, ""), "base64");
  const open = async (pair, purpose, alg, uses) => [
    await subtle.importKey("pkcs8", await decryptPrivateKey(crypto, pair.privateKey, "testpassword123", purpose), alg, false, [uses[0]]),
    await subtle.importKey("spki", der(pair.publicKey), alg, false, [uses[1]])];
  const data = Buffer.from("hello"), rsa = { name: "RSA-OAEP", hash: "SHA-256" };
  for (const [pair, purpose] of [[id.userSigningKeyPair, "signing"], [id.deviceSelfGrantKeyPair, "deviceselfgrant"]]) {
    const [priv, pub] = await open(pair, purpose, { name: "Ed25519" }, ["sign", "verify"]);
    if (!(await subtle.verify("Ed25519", pub, await subtle.sign("Ed25519", priv, data), data))) throw new Error(purpose);
  }
  for (const [pair, purpose] of [[id.userEncryptionKeyPair, "encryption"], [id.userKeyPair, "userkey"]]) {
    const [priv, pub] = await open(pair, purpose, rsa, ["decrypt", "encrypt"]);
    if (Buffer.from(await subtle.decrypt(rsa, priv, await subtle.encrypt(rsa, pub, data))).toString() !== "hello") throw new Error(purpose);
  }
  console.log("TypeScript opens all four key pairs");
})();
