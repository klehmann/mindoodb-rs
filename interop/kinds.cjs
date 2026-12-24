// What the update in kinds.json leaves in a document, as the TypeScript client reads it.
const path = require("path");
const fields = ["kStatus", "kHuge", "kEmoji", "kMap", "kList", "kNew", "kNote", "kRich"];
const typed = [...fields, "kMap.due", "kMap.votes", "kMap.none", "kList.0", "kList.1", "kList.2", "kList.3"];
exports.update = require(path.join(__dirname, "kinds.json"));
exports.read = async (db, id) => {
  const doc = await db.getDocument(id), data = doc.getData();
  const at = (f) => f.split(".").map((s) => (/^\d+$/.test(s) ? Number(s) : s));
  return JSON.parse(JSON.stringify({
    data: Object.fromEntries(fields.map((f) => [f, data[f]])),
    types: Object.fromEntries(typed.map((f) => [f, doc.getFieldType(at(f))])),
    spans: (await db.getRichTextSnapshot(doc, ["kRich"])).spans,
  }));
};
