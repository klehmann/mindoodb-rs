// Files whose content follows from their size, so that either side can check what the other wrote.
const assert = require("assert");
const pattern = (n, from = 0) => Uint8Array.from({ length: n }, (_, i) => ((from + i) * 7) % 251);
exports.pattern = pattern;
exports.add = async (db, title, size) => {
  const doc = await db.createDocument({ initialValues: { title } });
  await db.changeDoc(doc, (d) => d.addAttachment(pattern(size), "probe.bin", "application/octet-stream"));
};
/** Reads every file in full and in part; returns how many there are. */
exports.check = async (db) => {
  let n = 0;
  for (const id of await db.getAllDocumentIds()) {
    const doc = await db.getDocument(id);
    for (const a of doc.getAttachments()) {
      assert.ok(Buffer.from(await doc.getAttachment(a.attachmentId)).equals(Buffer.from(pattern(a.size))), `${a.fileName} of ${id}`);
      const part = await doc.getAttachmentRange(a.attachmentId, a.size - 1000, a.size - 1);
      assert.ok(Buffer.from(part).equals(Buffer.from(pattern(999, a.size - 1000))));
      n++;
    }
  }
  return n;
};
/** Continues a file of the other side. */
exports.append = async (db, title) => {
  for (const id of await db.getAllDocumentIds()) {
    const doc = await db.getDocument(id), a = doc.getAttachments()[0];
    if (a && doc.getData().title === title) return db.changeDoc(doc, (d) => d.appendToAttachment(a.attachmentId, pattern(1000, a.size)));
  }
};
