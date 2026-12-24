// The same life of a document on either side: 0, 1, 2 and back to 1, begun by an agent, with snapshots.
const assert = require("assert");
exports.agent = { v: 1, kind: "agent", via: "webmcp", app: "probe" };
exports.config = { snapshotConfig: { minChanges: 2, cooldownMs: 0 } };
exports.write = async (db, title) => {
  const doc = await db.createDocument({ initialValues: { title, n: 0 }, attribution: exports.agent });
  await db.changeDoc(doc, (d) => { d.getData().n = 1; });
  const good = (await db.getDocumentHistoryPage(doc.getId())).entries.at(-1).entryId;
  await db.changeDoc(doc, (d) => { d.getData().n = 2; });
  await db.restoreDocumentToEntry(doc.getId(), good);
};
/** Returns how many such documents there are, and how many of them came with a snapshot. */
exports.check = async (db) => {
  let docs = 0, snapshots = 0;
  for (const id of await db.getAllDocumentIds()) {
    if (!(await db.getDocument(id)).getData().title?.startsWith("Verlauf")) continue;
    const states = [];
    for await (const h of db.iterateDocumentHistory(id)) states.push([h.doc.getData().n, h.attribution]);
    assert.deepStrictEqual(states, [[0, exports.agent], [1, undefined], [2, undefined], [1, undefined]]);
    docs++;
    const types = (await db.getStore().scanEntriesSince(null, 100, { docId: id })).entries.map((e) => e.entryType);
    if (types.includes("doc_snapshot")) snapshots++;
  }
  return { docs, snapshots };
};
