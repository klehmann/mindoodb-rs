// Databases as they were, over the core and over the usual variant.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts");
  const different = [], failed = [], done = [];
  let count = 0;
  const sorted = (x) => (Array.isArray(x) ? x.map(sorted) : x && typeof x === "object" && !(x instanceof Date) && !(x instanceof Uint8Array) ? Object.fromEntries(Object.entries(x).filter(([, v]) => v !== undefined).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, v]) => [k, sorted(v)])) : x);
  const text = (x) => JSON.stringify(sorted(x), (_, v) => (v instanceof Uint8Array ? `${v.length} bytes` : v)) ?? "undefined";
  const check = (what, is) => { count++; if (!is) failed.push(what); };
  try {
    const [ada, boss] = await Promise.all(["cn=ada/o=test", "cn=admin/o=test"].map((n) => s.createUserIdentity(n, "p")));
    await s.ensureUserKeyPairOnIdentity(ada, "p");
    const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s.decryptIdentityCryptoKeys(ada, "p");
    const session = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ada, wrappingKey) };
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: "ada" }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: boss, tenantAdminPassword: "p", firstUserIdentity: ada, callerSession: session,
    });
    const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session });
    for (const id of ["directory", "userdirectory"]) {
      const db = await tenant.openDB(id), remote = await tenant.connectToServer(server, id);
      await db.pushChangesTo(remote); await db.pullChangesFrom(remote);
    }
    // The same tenant with the methods that the core replaced.
    const behind = globalThis.mindoodbCompared.behind.get(tenant), usual = Object.create(behind), own = Object.getPrototypeOf(behind);
    for (const name of ["openDB", "closeDB", "createDraft", "listDrafts", "openDraft", "getActiveDraft", "startDraft", "purgeTimeTravelCache"]) Object.defineProperty(usual, name, { value: own[name] });

    const link = await tenant.connectToServer(server, "main"), files = await tenant.connectToServer(server, "main", "attachments"), core = await tenant.openDB("main"), old = await usual.openDB("main");
    if (!("dbId" in core) || "dbId" in old) throw new Error("not two variants");
    const sync = async () => { for (const db of [core, old, core]) { await db.pushChangesTo(link); await db.pullChangesFrom(link); await db.pushChangesTo(files, { storeKind: "attachments" }); await db.pullChangesFrom(files, { storeKind: "attachments" }); } };
    const wait = () => new Promise((r) => setTimeout(r, 15)), times = [["before", Date.now() - 1000]];
    const mark = async (what) => { await sync(); await wait(); times.push([what, Date.now()]); await wait(); };
    const make = async (db, id, fields) => { const d = await db.createDocument({ id }); await db.changeDoc(d, (x) => void Object.assign(x.getData(), fields)); };
    const set = async (db, id, f) => db.changeDoc(await db.getDocument(id), f);
    await make(core, "a1", { form: "x", n: 1, title: "One", list: ["a"] }); await make(old, "a2", { form: "x", n: 2, title: "Two" }); await mark("two");
    await set(core, "a1", async (x) => { x.getData().title = "One b"; await x.addAttachment(new Uint8Array(3000), "f.bin", "x/y"); }); await old.deleteDocument("a2"); await mark("changed");
    await make(old, "b1", { form: "y", n: 3, title: "Three" }); await core.undeleteDocument("a2"); await set(old, "a1", (x) => { x.getData().list.push("b"); }); await mark("more");
    await set(core, "b1", (x) => { x.getData().title = "Late"; }); await sync();
    const compare = async (what, f, on) => {
      count++;
      const [a, b] = (await Promise.all(on.map(async (x) => { try { return await f(x); } catch (e) { return `failed: ${e.name}: ${e.message}`; } }))).map(text);
      if (a !== b) { let k = 0; while (a[k] === b[k] && k < a.length) k++; different.push({ what, core: a.slice(Math.max(0, k - 80), k + 250), usual: b.slice(Math.max(0, k - 80), k + 250) }); }
    };
    const said = (d) => d && { id: d.getId(), data: d.getData(), deleted: d.isDeleted(), created: d.getCreatedAt(), last: d.getLastModified() };
    const all = async (gen) => { const out = []; for await (const x of gen) out.push(x); return out; };
    for (const [when, at] of times) for (const o of [{ timeTravelDate: at }, { timeTravelDate: new Date(at) }, { timeTravelDate: at, persistTimeTravelCache: true }, { timeTravelDate: at, timeBasis: "trusted" }]) {
      const dbs = [await tenant.openDB("main", o), await usual.openDB("main", o)], name = `${when} ${Object.keys(o).slice(1)}`;
      const c = (what, f) => compare(`${name}: ${what}`, f, dbs);
      await c("what it is", (db) => [db.isTimeTravelMode(), db.isReadOnly(), db.getTimeTravelDate(), db.getTimeBasis(), db.getStore().getId(), db.getDraftId()]);
      await c("ids", async (db) => [(await db.getAllDocumentIds()).sort(), (await db.getDeletedDocumentIds()).sort(), (await db.getAllDocumentIds({ idPrefix: "a1" }))]);
      for (const id of ["a1", "a2", "b1", "none"]) {
        await c(id, async (db) => said(await db.getDocument(id)));
        await c(`${id} history`, async (db) => (await all(db.iterateDocumentHistory(id))).map((h) => [h.changeEntryId, said(h.doc)]));
        await c(`${id} at a time`, async (db) => said(await db.getDocumentAtTimestamp(id, times[2][1])));
      }
      await c("a file", async (db) => { const d = await db.getDocument("a1"), f = d.getAttachments()[0]; return f && (await d.getAttachment(f.attachmentId)).length; });
      for (const filter of [undefined, 'v.eq(v.field("form"), v.string("x"))']) await c(`query ${filter}`, async (db) => { const r = await db.query({ filter, fields: ["title", "n"], sortBy: [{ field: "n", direction: "descending" }] }); return r.rows.map((x) => [x.docId, x.fields ?? x.values ?? x.data]); });
      await c("aggregate", (db) => db.aggregate({ groupBy: ["form"], totals: { sum: { op: "sum", field: "n" } } }).then(({ stats, durationMs, ...r }) => r));
      // The usual variant does not know when a deleted one was made.
      await c("changes", async (db) => (await all(db.iterateChangesSince(null))).map(({ doc }) => ({ ...said(doc), ...(doc.isDeleted() ? { created: 0 } : {}) })).sort((a, b) => (a.id < b.id ? -1 : 1)));
      const doc = await dbs[0].getDocument("a1").catch(() => null), doc2 = await dbs[1].getDocument("a1").catch(() => null);
      if (doc) for (const [call, args] of Object.entries({ createDocument: [{}], deleteDocument: ["a1"], undeleteDocument: ["a2"], changeDoc: ["DOC", () => {}], purgeDocumentHistory: ["a1"], requestPurgeOfDeletedDocuments: [["a1"]], restoreDocumentToEntry: ["a1", "x"], applyAutomergeChanges: ["DOC", { changes: [] }], pullChangesFrom: [link], pushChangesTo: [link], addRecipients: ["DOC", []] })) {
        await c(`refuses ${call}`, (db) => db[call](...args.map((a) => (a === "DOC" ? (db === dbs[0] ? doc : doc2) : a))));
      }
    }
    await compare("no time", (t) => t.openDB("main", { timeTravelDate: "never" }), [tenant, usual]);
    const day = times[1][1];
    await compare("closing", async (t) => [await t.closeDB("main", { timeTravelDate: day }), await t.closeDB("main", { timeTravelDate: 12345 })], [tenant, usual]);
    await tenant.purgeTimeTravelCache("main", day);
    check("forgotten and opened again", (await (await tenant.openDB("main", { timeTravelDate: day, persistTimeTravelCache: true })).getAllDocumentIds()).length === 2);
    done.push(`times: ${times.length}`);
  } catch (e) { return { error: String(e?.stack ?? e), done, different, failed }; }
  return { count, done, failed, different };
}
