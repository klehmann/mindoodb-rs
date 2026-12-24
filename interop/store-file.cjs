// Opens a store file written by Rust with the TypeScript SQLite store and compares it.
//   node store-file.cjs <store.db copy in its own directory, named store.db>
const path = require("path");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const { createHash } = require("crypto");
(async () => {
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
