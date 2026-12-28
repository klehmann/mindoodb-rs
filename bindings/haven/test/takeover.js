// What the usual variant left on this device comes into the core: entries that were sent or not, files, drafts.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), done = [], failed = [];
  let count = 0;
  const check = (what, is, more) => { count++; if (!is) failed.push(more === undefined ? what : `${what}: ${JSON.stringify(more)}`); };
  const same = (what, a, b) => check(what, JSON.stringify(a) === JSON.stringify(b), [a, b]);
  try {
    const [ada, boss] = await Promise.all(["cn=ada/o=test", "cn=admin/o=test"].map((n) => s.createUserIdentity(n, "p")));
    await s.ensureUserKeyPairOnIdentity(ada, "p");
    const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s.decryptIdentityCryptoKeys(ada, "p");
    const session = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ada, wrappingKey) };
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: "ada" }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: boss, tenantAdminPassword: "p", firstUserIdentity: ada, callerSession: session,
    });
    const start = async () => (await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session })).tenant;
    // The same tenant with the methods that the core replaced.
    const before = (tenant) => {
      const behind = globalThis.mindoodbCompared.behind.get(tenant), usual = Object.create(behind), own = Object.getPrototypeOf(behind);
      for (const name of ["openDB", "closeDB", "createDraft", "listDrafts", "openDraft", "getActiveDraft", "startDraft"]) Object.defineProperty(usual, name, { value: own[name] });
      return usual;
    };
    let tenant = await start(), usual = before(tenant);
    for (const id of ["directory", "userdirectory"]) {
      const db = await tenant.openDB(id), remote = await tenant.connectToServer(server, id);
      await db.pushChangesTo(remote); await db.pullChangesFrom(remote);
    }
    const old = await usual.openDB("main"), set = async (db, id, f) => db.changeDoc(await db.getDocument(id), f);
    if ("dbId" in old) throw new Error("this is the core already");
    const file = new Uint8Array(600_000);
    for (let i = 0; i < file.length; i += 65536) crypto.getRandomValues(file.subarray(i, i + 65536));
    const make = async (db, id, fields) => { const d = await db.createDocument({ id }); await db.changeDoc(d, (x) => void Object.assign(x.getData(), fields)); };
    for (let i = 0; i < 30; i++) await make(old, `a${i}`, { n: i, title: `Sent ${i}` });
    const remote = async (kind) => tenant.connectToServer(server, "main", kind);
    await old.pushChangesTo(await remote()); await old.pullChangesFrom(await remote());
    for (let i = 0; i < 12; i++) await make(old, `b${i}`, { n: i, title: `Not sent ${i}` });
    await set(old, "a1", async (x) => { x.getData().title = "Changed"; await x.addAttachment(file, "f.bin", "x/y"); });
    await old.deleteDocument("a2");
    const draft = await usual.createDraft({ label: "Before" }), ended = await usual.createDraft({ label: "Goes" });
    await set(await draft.openDB("main"), "a3", async (x) => { x.getData().title = "In the draft"; await x.addAttachment(file.slice(0, 5000), "d.bin", "x/y"); });
    await make(await draft.openDB("Other"), "o1", { title: "Only in the draft" });
    await set(await ended.openDB("main"), "a4", (x) => { x.getData().title = "Accepted"; });

    const plain = async (db) => { const out = []; for (const id of (await db.getAllDocumentIds()).sort()) { const d = await db.getDocument(id), { _attachments, ...data } = d.getData(); out.push([id, d.getCreatedAt(), d.getLastModified(), data, (_attachments ?? []).map((a) => [a.fileName, a.size, a.attachmentId])]); } return JSON.parse(JSON.stringify(out, (_, v) => (v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort()) : v))); };
    const ids = async (store) => (await store.getAllIds()).sort();
    const had = [await plain(old), await ids(old.getStore()), await ids(old.getAttachmentStore()), (await old.getDeletedDocumentIds()).sort()];
    let at = performance.now();
    let db = await tenant.openDB("main");
    done.push(`${had[1].length} entries: ${Math.round(performance.now() - at)} ms`);
    check("the core", "dbId" in db);
    same("documents", await plain(db), had[0]); same("entries", await ids(db.getStore()), had[1]);
    const receipts = async (d) => (await d.getStore().getEntryMetadataBatch?.(had[1]) ?? await d.getStore().getEntries(had[1])).map((m) => [m.id, m.receivedAt ?? null, m.receivedDateSignature ? 1 : 0]).sort();
    same("receipts", await receipts(db), await receipts(old));
    same("files", await ids(db.getAttachmentStore()), had[2]); same("deleted", (await db.getDeletedDocumentIds()).sort(), had[3]);
    const a1 = await db.getDocument("a1");
    check("content of a file", (await a1.getAttachment(a1.getAttachments()[0].attachmentId)).every((b, i) => b === file[i]));
    const revisions = async (d) => { const out = []; for await (const r of d.iterateDocumentHistory("a1")) out.push(r.changeEntryId); return out; };
    same("history", await revisions(db), await revisions(old));

    // Drafts
    const drafts = await tenant.listDrafts();
    same("drafts", drafts.map((d) => [d.id, d.label, d.createdAt, d.databases]), (await usual.listDrafts()).map((d) => [d.id, d.label, d.createdAt, d.databases]));
    let mine = await tenant.openDraft(draft.id);
    const inIt = await mine.openDB("main"), a3 = await inIt.getDocument("a3");
    same("in the draft", [a3.getData().title, (await a3.getAttachment(a3.getAttachments()[0].attachmentId)).length, (await db.getDocument("a3")).getData().title], ["In the draft", 5000, "Sent 3"]);
    const oldIt = await draft.openDB("main");
    same("entries in the draft", [await ids(inIt.getStore()), await ids(inIt.getAttachmentStore())], [await ids(oldIt.getStore()), await ids(oldIt.getAttachmentStore())]);
    same("new in the draft", (await (await mine.openDB("Other")).getDocument("o1")).getData().title, "Only in the draft");
    const changes = async (d) => (await d.listChanges()).map(({ dbId, docs, entries, bytes }) => [dbId, docs.map((x) => [x.docId, x.kind, x.entries]), entries, bytes]);
    same("what the draft changed", await changes(mine), await changes(draft));
    const commit = await (await tenant.openDraft(ended.id)).commit();
    check("committed", commit.finished && (await db.getDocument("a4")).getData().title === "Accepted", commit);

    // What was not sent is sent, and nothing else.
    const unsent = had[1].length + 1 - 2 * 30;
    const sent = await db.pushChangesTo(await remote()), files = await db.pushChangesTo(await remote("attachments"), { storeKind: "attachments" });
    done.push(`sent ${sent.transferredEntries} of ${had[1].length + 1}, not there yet ${unsent}, files ${files.transferredEntries}`);
    check("sent", sent.transferredEntries === unsent && files.transferredEntries === had[2].length, [sent, files]);

    // Gone for good, here and there.
    await db.purgeDocumentHistory("b0");
    check("purged", !(await ids(db.getStore())).some((e) => e.startsWith("b0_")) && !(await ids(old.getStore())).some((e) => e.startsWith("b0_")));
    // Nothing is created for a database that never was there.
    await make(await tenant.openDB("fresh"), "x", { a: 1 });
    check("nothing new", !(await indexedDB.databases()).some((d) => d.name.endsWith("_fresh")));

    // The usual variant went on, and one of its entries is damaged.
    await make(old, "later", { title: "Later" }); await make(old, "worse", { title: "Damaged" });
    const store = old.getStore(), all = await store.getEntries((await ids(store)).filter((e) => e.startsWith("worse_"))), last = all.at(-1);
    await store.deleteEntriesById([last.id]);
    await store.putEntries([{ ...last, encryptedData: last.encryptedData.map((b, i) => (i === 40 ? b ^ 1 : b)), contentHash: "0".repeat(64) }]);
    await s.closeRestoredTargetsForAccess(access.id);
    tenant = await start(); db = await tenant.openDB("main");
    same("later", (await db.getDocument("later")).getData().title, "Later");
    check("the damaged one is left out", !(await ids(db.getStore())).includes(last.id) && (await db.getAllDocumentIds()).length > 40);
    check("purged for good", !(await db.getAllDocumentIds()).includes("b0"));
    same("the ended draft stays away", (await tenant.listDrafts()).map((d) => d.id), [draft.id]);
    mine = await tenant.openDraft(draft.id); await mine.discard();
    await s.closeRestoredTargetsForAccess(access.id); tenant = await start();
    same("a discarded one, too", await tenant.listDrafts(), []);
    at = performance.now(); await tenant.openDB("main"); done.push(`again, with nothing new: ${Math.round(performance.now() - at)} ms`);
    await s.closeRestoredTargetsForAccess(access.id);
    return { count, done, failed, ...(failed.length && { error: "different" }) };
  } catch (e) { return { count, done, failed, error: String(e?.stack ?? e) }; }
}
