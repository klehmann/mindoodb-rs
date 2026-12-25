// Document archives in both directions, as JSON files next to the fixture: <fixture>.rust.json and <fixture>.ts.json.
const fs = require("fs"), assert = require("assert"), files = require("./files.cjs");
const unpack = (path) => Object.fromEntries(Object.entries(JSON.parse(fs.readFileSync(path, "utf8"))).map(([k, v]) => [k, new Uint8Array(Buffer.from(v, "base64"))]));
/** Reads the archive of the Rust side, if there is one, and writes one with a file and a history. Returns the number of documents read. */
exports.exchange = async (tenant, db, fixture) => {
  let read = 0;
  if (fs.existsSync(`${fixture}.rust.json`)) {
    const copy = await tenant.openDB("archive"), archive = await copy.readDocumentArchive(unpack(`${fixture}.rust.json`));
    assert.strictEqual(archive.exporterSignature, "verified");
    assert.ok(archive.authors.every((a) => a.username), "an author has no name");
    const done = await copy.importDocumentArchive(archive);
    assert.ok(done.importedChunks > 0);
    assert.strictEqual(await files.check(copy), 1);
    assert.strictEqual((await require("./history.cjs").check(copy)).docs, 1);
    read = done.importedDocIds.length;
  }
  const ids = [];
  for (const id of await db.getAllDocumentIds()) {
    if (["Datei aus TypeScript", "Verlauf aus TypeScript"].includes((await db.getDocument(id)).getData().title)) ids.push(id);
  }
  if (ids.length) {
    const packed = Object.entries(await db.exportDocumentArchive(ids)).map(([k, v]) => [k, Buffer.from(v).toString("base64")]);
    fs.writeFileSync(`${fixture}.ts.json`, JSON.stringify(Object.fromEntries(packed)));
  }
  return read;
};
