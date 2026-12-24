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
