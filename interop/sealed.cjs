// Opens documents that Rust sealed for Bob, and writes some for Alice (throwaway keys):
//   MDB_SEALED=DIR cargo test -p mindoodb-core --test ts_sealed -- --ignored sealed_for_typescript
//   node interop/sealed.cjs DIR
//   MDB_SEALED=DIR cargo test -p mindoodb-core --test ts_sealed -- --ignored sealed_from_typescript
const path = require("path"), fs = require("fs"), assert = require("assert");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const { openNodeSqliteStore } = require(`${MDB}/dist/node/appendonlystores/sqlite/NodeSqliteStore.js`);
const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const { KeyBag } = require(`${MDB}/dist/core/keys/KeyBag.js`);
const log = console.log; console.log = console.info = () => {};
(async () => {
  const dir = path.resolve(process.argv[2]), i = JSON.parse(fs.readFileSync(path.join(dir, "info.json"), "utf8"));
  const crypto = new NodeCryptoAdapter(), factory = new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto);
  const bag = new KeyBag(i.bob.userEncryptionKeyPair.privateKey, i.password, crypto);
  await bag.set("doc", i.tenantId, "default", new Uint8Array(32).fill(1));
  await bag.set("doc", i.tenantId, "$publicinfos", new Uint8Array(32).fill(2));
  const tenant = await factory.openTenant(i.tenantId, i.admin.userSigningKeyPair.publicKey, i.admin.userEncryptionKeyPair.publicKey, i.bob, i.password, bag);
  const stores = ["directory", "userdirectory", "main"].map((id) => [id, openNodeSqliteStore(path.join(dir, id, "docs"), id, "docs")]);
  const files = openNodeSqliteStore(path.join(dir, "main", "attachments"), "main", "attachments");
  for (const [id, s] of stores) await (await tenant.openDB(id)).pullChangesFrom(s.store);
  tenant.noteUserDirectoryFetched();
  assert.equal((await tenant.reconcileUserKeys()).state, "approved");
  const db = await tenant.openDB("main");
  await db.getAttachmentStore().putEntries(await files.store.getEntries(await files.store.getAllIds()));
  await db.syncStoreChanges();
  const get = (id) => db.getDocument(id), text = async (id) => (await get(id)).getData().text;

  // What Rust wrote.
  assert.equal(await text(i.doc), "for bob");
  const doc = await get(i.doc);
  assert.equal(Buffer.from(await doc.getAttachment(doc.getAttachments()[0].attachmentId)).toString(), "file");
  assert.equal(await text(i.new), "new");
  const ids = await db.getAllDocumentIds();
  assert.ok(!ids.includes(i.hidden) && !ids.includes(i.old));
  assert.equal(await text(i.mail), "mail");
  assert.equal((await db.listDepositKeys(i.mailbox)).length, 1);
  assert.equal(Buffer.from(await tenant.openSealedValue(i.value)).toString(), "value");
  assert.equal((await db.recipientsNeedRepair(await get(i.forked))).forked, true);

  // And what Rust shall read.
  const out = {}, alice = i.alice.username;
  await db.repairRecipients(await get(i.forked));
  await db.changeDoc(doc, (d) => { d.getData().text = "changed by bob"; });
  const make = async (o, text) => (await db.createDocument({ ...o, initialValues: { text } })).getId();
  out.own = await make({ recipients: [alice], attachments: [{ data: Buffer.from("file 2"), fileName: "b", mimeType: "x/y" }] }, "from bob");
  out.message = await make({ groupKeyDocId: i.group }, "bob in the group");
  await db.removeRecipients(await get(i.group), [i.carol]);
  const [key] = await db.listDepositKeys(i.mailbox);
  out.mail = await make({ recipients: [{ devicePem: key.publicKeyPem, label: "x" }], recipientOptions: { includeSelf: false } }, "mail 2");
  out.left = await make({ recipients: [alice] }, "left");
  await db.removeRecipients(await get(out.left), [i.bob.username]);
  out.value = await tenant.sealValue(Buffer.from("value 2"), [alice]);
  for (const [id, s] of stores) await (await tenant.openDB(id)).pushChangesTo(s.store);
  await files.store.putEntries(await db.getAttachmentStore().getEntries(await db.getAttachmentStore().getAllIds()));
  for (const [, s] of stores) s.close(); files.close();
  fs.writeFileSync(path.join(dir, "ts.json"), JSON.stringify(out));
  log("TypeScript opens what Rust sealed, and wrote its own");
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
