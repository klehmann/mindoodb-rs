// Opens a store file written by Rust with the TypeScript SQLite store and compares it.
//   node store-file.cjs <store.db copy in its own directory, named store.db>
//   node store-file.cjs --write-files <new directory>   the same as a store of single files, for MDB_FILES_DIR
//   node store-file.cjs --write <new directory>   fills it, for the Rust test with MDB_STORE_DIR
const path = require("path");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const { createHash } = require("crypto");
async function write(dir, asFiles) {
  const { BasicOnDiskContentAddressedStore: Files } = require(`${MDB}/dist/node/appendonlystores/BasicOnDiskContentAddressedStore.js`);
  const quiet = { debug() {}, info() {}, warn() {}, error() {}, createChild() { return quiet; } };
  const { store, close } = asFiles
    ? { store: new Files("main", "docs", quiet, { basePath: dir }), close() {} } : openNodeSqliteStore(dir, "main", "docs");
  await store.putEntries(Array.from({ length: 30 }, (_, i) => {
    const encryptedData = Buffer.alloc(i % 10 ? 40 : 100_000, i + 1);
    return { entryType: "doc_change", id: `d_d_${i}`, docId: "d", dependencyIds: [], createdAt: i, createdByPublicKey: "k",
      contentHash: createHash("sha256").update(encryptedData).digest("hex"), decryptionKeyId: "default",
      signature: new Uint8Array([1]), originalSize: 1, encryptedSize: encryptedData.length, encryptedData };
  }));
  close();
}
if (process.argv[2]?.startsWith("--write")) write(process.argv[3], process.argv[2] === "--write-files");
else (async () => {
  const { store, close } = openNodeSqliteStore(path.dirname(process.argv[2]), "main", "docs");
  const head = await store.getStoreHead(), stats = await store.getStats();
  let cursor = null, n = 0, bad = 0;
  for (;;) {
    const page = await store.scanEntriesSince(cursor, 200);
    for (const e of await store.getEntries(page.entries.map((x) => x.id))) {
      n++; if (createHash("sha256").update(e.encryptedData).digest("hex") !== e.contentHash) bad++;
    }
    cursor = page.nextCursor; if (!page.hasMore) break;
  }
  console.log(JSON.stringify({ ...stats, maxReceiptOrder: head.maxReceiptOrder, read: n, badHashes: bad }));
  close(); process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
