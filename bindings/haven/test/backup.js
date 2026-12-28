// Haven's own backup, and files that are only on the server.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), b = await import("/src/features/backup/lib/browserBackup.ts"), far = await import("/src/lib/mindoodb/remoteAttachmentFallback.ts");
  const h = await import("/src/shared/storage/havenStorage.ts"), done = [], failed = [];
  let count = 0;
  const check = (what, is, more) => { count++; if (!is) failed.push(more === undefined ? what : `${what}: ${JSON.stringify(more)}`); };
  const same = (what, a, b) => check(what, JSON.stringify(a) === JSON.stringify(b), [a, b]);
  try {
    const [ada, boss] = await Promise.all(["cn=ada/o=test", "cn=admin/o=test"].map((n) => s.createUserIdentity(n, "p")));
    await s.ensureUserKeyPairOnIdentity(ada, "p");
    const me = crypto.randomUUID();
    localStorage.setItem(h.HAVEN_LOCAL_STORAGE_KEYS.userIdentities, JSON.stringify([{ id: me, label: "Ada", identity: ada, encryptedKeyBagBase64: "" }]));
    localStorage.setItem(h.HAVEN_LOCAL_STORAGE_KEYS.activeIdentity, me);
    // Without it the list of drafts stays in memory.
    const c = await import("/src/lib/mindoodb/localCacheEncryption.ts"), { key } = await c.deriveLocalCacheKey("ab".repeat(32), "ada");
    c.rememberLocalCacheKey(me, key);
    const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s.decryptIdentityCryptoKeys(ada, "p");
    const session = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ada, wrappingKey) };
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: me }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: boss, tenantAdminPassword: "p", firstUserIdentity: ada, callerSession: session,
    });
    localStorage.setItem(h.HAVEN_LOCAL_STORAGE_KEYS.tenantAccesses, JSON.stringify([access]));
    const start = async () => (await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session })).tenant;
    const make = async (db, id, fields) => { const d = await db.createDocument({ id }); await db.changeDoc(d, (x) => void Object.assign(x.getData(), fields)); };
    const change = async (db, id, f) => db.changeDoc(await db.getDocument(id), f);
    const ids = async (store) => (await store.getAllIds()).sort();
    const state = async (t) => {
      const out = [];
      for (const n of ["main", "other"]) { const db = await t.openDB(n); out.push([n, await ids(db.getStore()), await ids(db.getAttachmentStore())]); }
      for (const d of await t.listDrafts()) out.push([d.id, d.label, d.createdAt, d.databases, await (await t.openDraft(d.id)).listChanges()]);
      return JSON.parse(JSON.stringify(out));
    };
    const file = new Uint8Array(2_000_000).map((_, i) => (i * 7919) >> 5);
    const equal = (a, b) => a.length === b.length && a.every((x, i) => x === b[i]);
    const directories = async () => { for (const id of ["directory", "userdirectory"]) { const d = await tenant.openDB(id), r = await tenant.connectToServer(server, id); await d.pushChangesTo(r); await d.pullChangesFrom(r); } };
    let tenant = await start(), db = await tenant.openDB("main");
    await directories();
    for (let i = 0; i < 20; i++) await make(db, `a${i}`, { n: i });
    await change(db, "a1", (x) => x.addAttachment(file, "f.bin", "x/y"));
    await make(await tenant.openDB("other"), "x", { a: 1 });
    await make(db, "gone", { secret: 1 });
    const draft = await tenant.createDraft({ label: "Mine" }), ended = await tenant.createDraft({ label: "Ends" });
    await change(await draft.openDB("main"), "a2", (x) => { x.getData().n = 200; });
    await change(await ended.openDB("main"), "a3", (x) => { x.getData().n = 300; });

    // A backup, more changes, another backup.
    await b.createBrowserBackupFile("a long password", { identityIds: [me] });
    await ended.discard(); await db.purgeDocumentHistory("gone"); await make(db, "late", { n: 99 });
    const before = await state(tenant);
    const at = performance.now(), { file: kept } = await b.createBrowserBackupFile("a long password", { identityIds: [me] });
    done.push(`backup: ${Math.round(performance.now() - at)} ms, ${Math.round(JSON.stringify(kept).length / 1000)} KB`);
    await make(db, "after", { n: 1 });
    const { payload } = await b.previewBrowserBackupFile(JSON.stringify(kept), "a long password");
    await s.closeRestoredTargetsForAccess(access.id);
    await b.restoreBrowserBackupPayload(payload);
    tenant = await start(); db = await tenant.openDB("main");
    const now = await state(tenant);
    before.forEach((b, i) => { for (const j of b.keys()) same(`as it was, ${b[0]} ${j}`, now[i]?.[j], b[j]); });
    check("nothing newer, nothing that was gone", !(await db.getAllDocumentIds()).some((id) => id === "after" || id === "gone"));
    const a1 = await db.getDocument("a1"), f = a1.getAttachments()[0].attachmentId;
    check("the file", equal(await a1.getAttachment(f), file));

    // Attachments on demand
    const remote = (kind) => tenant.connectToServer(server, "main", kind);
    await db.pushChangesTo(await remote()); await db.pushChangesTo(await remote("attachments"));
    await s.closeRestoredTargetsForAccess(access.id);
    await s.purgeLocalTenantStorage({ tenantId: access.tenantId, identityId: me });
    tenant = await start(); await directories(); db = await tenant.openDB("main");
    await db.pullChangesFrom(await remote());
    check("no files", (await ids(db.getAttachmentStore())).length === 0 && (await db.getAllDocumentIds()).includes("late"));
    let d = await db.getDocument("a1");
    const why = await d.getAttachment(f).catch((e) => e.message);
    check("nobody to ask", /not found in store/.test(why), why);
    let asked = 0;
    const source = await remote("attachments");
    far.setRemoteAttachmentSourceResolver(async (t, id) => (asked++, t === access.tenantId && id === "main" ? source : null));
    const all = async () => { const parts = []; for await (const p of d.streamAttachment(f, 300_001)) parts.push(p); return new Uint8Array(await new Blob(parts).arrayBuffer()); };
    check("from the server", equal(await d.getAttachment(f), file) && asked > 0, asked);
    check("a part", equal(await d.getAttachmentRange(f, 500_000, 900_001), file.slice(500_000, 900_001)));
    check("a stream", equal(await all(), file.slice(300_001)));
    check("it does not stay", (await ids(db.getAttachmentStore())).length === 0);
    const more = new Uint8Array(1000).fill(5);
    await change(db, "a1", (x) => x.appendToAttachment(f, more));
    d = await db.getDocument("a1");
    const whole = new Uint8Array([...file, ...more]);
    check("its end is here", (await ids(db.getAttachmentStore())).length === 1 && equal(await d.getAttachment(f), whole));
    check("the end alone", equal(await d.getAttachmentRange(f, 1_999_990, 2_000_500), whole.slice(1_999_990, 2_000_500)));
    check("a stream over both", equal(await all(), whole.slice(300_001)));
    far.setRemoteAttachmentSourceResolver(async () => { throw new Error("offline"); });
    const off = await d.getAttachment(f).catch((e) => e.message);
    check("offline", /could not be reached|offline/.test(off), off);
    far.setRemoteAttachmentSourceResolver(null);

    // In a personal database its owner wants a document to be erased: also in the stores of before, which have it since this backup.
    const dir = await tenant.openDirectory(), grant = (await dir.findGrantAccessDocuments("cn=ada/o=test")).find((d) => !d.isDeleted()).getId();
    const post = `mmail_${grant}`, mail = await tenant.openDB(post), post_ = await tenant.connectToServer(server, post);
    await make(mail, "m1", { n: 1 }); await make(mail, "m2", { n: 2 });
    await b.createBrowserBackupFile("a long password", { identityIds: [me] });
    const inOld = async (doc) => {
      let n = 0;
      for (const { name } of await indexedDB.databases()) {
        const idb = await new Promise((ok, no) => { const r = indexedDB.open(name); r.onsuccess = () => ok(r.result); r.onerror = no; });
        for (const store of idb.objectStoreNames) n += (await new Promise((ok) => { const r = idb.transaction(store).objectStore(store).getAllKeys(); r.onsuccess = () => ok(r.result); })).filter((k) => String(k).startsWith(`${doc}_`)).length;
        idb.close();
      }
      return n;
    };
    check("they have both", (await inOld("m1")) > 0 && (await inOld("m2")) > 0, [await inOld("m1"), await inOld("m2")]);
    await mail.deleteDocument("m1"); await mail.requestPurgeOfDeletedDocuments(["m1"]);
    await mail.pushChangesTo(post_); await mail.pullChangesFrom(post_);
    check("erased in the core", !(await ids(mail.getStore())).some((e) => e.startsWith("m1_")) && (await mail.getAllDocumentIds()).includes("m2"));
    check("and where it was before", (await inOld("m1")) === 0 && (await inOld("m2")) > 0, [await inOld("m1"), await inOld("m2")]);
    await s.closeRestoredTargetsForAccess(access.id);
    return { count, done, failed, ...(failed.length && { error: "different" }) };
  } catch (e) { return { count, done, failed, error: String(e?.stack ?? e) }; }
}
