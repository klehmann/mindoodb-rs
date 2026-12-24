// Writes signing-layout vectors from the TypeScript code (crates/core/tests/vectors.json).
const fs = require("fs"), path = require("path");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { buildEntrySigningBytes, entrySignatureFieldsFromEntry } = require(`${MDB}/dist/core/crypto/EntrySignature.js`);
const { generateDocEntryId } = require(`${MDB}/dist/core/utils/idGeneration.js`);
const base = {
  entryType: "doc_change", id: "d1_d_abc_ff", contentHash: "00ff", docId: "d1", dependencyIds: ["d1_d_0_aa", "ü-✓"],
  createdAt: 1798108491197, createdByPublicKey: "-----BEGIN PUBLIC KEY-----\nAAA=\n-----END PUBLIC KEY-----",
  decryptionKeyId: "default", signature: "AAAA", originalSize: 1, encryptedSize: 2,
};
const refs = [{ attachmentId: "a1", lastChunkId: "c9", size: 5_000_000_000, fileName: "x" }];
const recipients = { v: 1, wraps: [{ to: "k1", ct: "Zm9v", n: 1.5 }], partial: [{ paths: ["/a"], wraps: [] }] };
const provenance = { sourceTenantId: "t0", sourceDbId: "main", sourceMetadataSignature: "AQID",
  source: { ...base, id: "old", attachmentRefs: refs } };
const cases = { plain: base, emptyRefs: { ...base, attachmentRefs: [] }, attachments: { ...base, attachmentRefs: refs },
  recipients: { ...base, recipients }, emptyRecipients: { ...base, recipients: { v: 1, wraps: [] } },
  provenance: { ...base, provenance }, all: { ...base, attachmentRefs: refs, provenance, recipients } };
const out = Object.entries(cases).map(([name, meta]) => ({
  name, meta, bytes: Buffer.from(buildEntrySigningBytes(entrySignatureFieldsFromEntry(meta))).toString("base64"),
}));
fs.writeFileSync(path.join(__dirname, "../crates/core/tests/vectors.json"), JSON.stringify(out, null, 1));

// The id summary of a store has to be the same bit for bit.
const { createIdBloomSummary } = require(`${MDB}/dist/core/appendonlystores/bloom.js`);
const bloom = [[], ["one"], ["ü-✓", "🦀"], Array.from({ length: 500 }, (_, i) => `doc${i}_d_0_${i * 7919}`)]
  .map((ids) => ({ ids, summary: createIdBloomSummary(ids) }));
fs.writeFileSync(path.join(__dirname, "../crates/core/tests/bloom.json"), JSON.stringify(bloom));

// User names, and a key bag saved with a throwaway password.
const names = require(`${MDB}/dist/core/userid/canonicalUsername.js`);
const attempt = (f) => { try { return f(); } catch { return null; } };
const inputs = ["", " ", "alice", "CN=alice", "Alice/Acme", "Alice/HR/West/Acme", "cn=Jane Doe/ou=Sales/o=Acme", "test/o=myorg", "cn=test/myorg",
  "cn=/o=Mindoo", "=x/o=a", "cn=a=b/o=c", " cn = Jane / o = Acme ", "CN=a//O=b/", "O=x/CN=y", "uid=k/OU=dev/OU=ops/O=M", "\ufeffcn=a/o=b",
  "\u0085a/b", "cn=a\nb/o=c", "cn=\uff21lice/o=A\ufb01", "CN=ΟΔΥΣΣΕΥΣ/O=İstanbul", "cn=Straße/o=GROẞ", "a/b=", "cn=a/ou/o=c"];
const nameCases = inputs.map((input) => ({ input, abbreviate: names.abbreviateCanonicalName(input), expand: names.expandAbbreviatedName(input),
  isCanonical: names.isCanonicalName(input), parse: names.parseCanonicalName(input), variants: names.getCanonicalNameVariants(input),
  key: names.normalizeCanonicalNameForComparison(input), canonical: attempt(() => names.canonicalizeUsername(input)),
  label: attempt(() => names.formatCanonicalUsernameLabel(input)) }));
fs.writeFileSync(path.join(__dirname, "../crates/core/tests/names.json"), JSON.stringify(nameCases, null, 1));
(async () => {
  const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
  const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
  const b64 = (b) => Buffer.from(b).toString("base64"), crypto = new NodeCryptoAdapter();
  const userKey = { ciphertext: "", iv: "", tag: "", salt: b64(Buffer.alloc(16, 7)), iterations: 310000 };
  const bag = new KeyBag(userKey, "vector-password", crypto);
  await bag.set("doc", "t1", "default", new Uint8Array(32).fill(1), 1000, 5);
  await bag.set("doc", "t1", "default", new Uint8Array(32).fill(2), 2000, 6);
  await bag.set("doc", "t:2", "named", new Uint8Array([9]), undefined, 7);
  const exported = await bag.encryptAndExportKey("doc", "t1", "default", "export-password");
  const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
  const log = console.log;
  console.log = () => {};
  const identity = await new BaseMindooTenantFactory(null, crypto).createUserId("CN=vector/O=test", "vector-password");
  console.log = log;
  fs.writeFileSync(path.join(__dirname, "../crates/core/tests/identity.json"), JSON.stringify(identity, null, 1));
  fs.writeFileSync(path.join(__dirname, "../crates/core/tests/keybag.json"), JSON.stringify({ userKey, saved: b64(await bag.save()), exported,
    fingerprint: await bag.getDocKeyFingerprint("t1") }, null, 1));
})();
