// Drafts, over the core and over the usual variant: both do the same steps, and what they say on the way has to be the same.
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
    for (const name of ["openDB", "closeDB", "createDraft", "listDrafts", "openDraft", "getActiveDraft", "startDraft"]) Object.defineProperty(usual, name, { value: own[name] });

    const steps = async (t, tell) => {
      const say = async (what, f) => { let r; try { r = await f(); } catch (e) { r = `failed: ${e.name}: ${e.message}`; } tell.push([what, r]); return r; };
      const live = await t.openDB("main"), other = await t.openDB("other");
      if (("dbId" in live) !== (t === tenant)) throw new Error("not two variants");
      const start = async (db, id, fields) => { const d = await db.createDocument({ id }); await db.changeDoc(d, (x) => void Object.assign(x.getData(), fields)); };
      const set = async (db, id, f) => { const d = await db.getDocument(id); await db.changeDoc(d, f); };
      const plain = (d) => { if (!d) return d; const { _attachments, _lastModified, ...r } = d.getData(); return [d.getId(), r, (_attachments ?? []).map((a) => [a.fileName, a.size])]; };
      const all = async (db) => { const out = []; for (const id of (await db.getAllDocumentIds()).sort()) out.push(plain(await db.getDocument(id))); return out; };
      const query = async (db, q) => { const { rows, total } = await db.query(q); return [total, rows.map((r) => [r.docId ?? r.id, r.fields ?? r.values ?? r.data])]; };
      const changes = async (draft, db) => (await draft.listChanges(db)).map(({ bytes, docs, ...r }) => ({ ...r, hasBytes: bytes > 0, docs: docs.map(({ bytes: b, firstChangedAt: a, lastChangedAt: z, ...d }) => ({ ...d, isRight: b > 0 && a <= z && a > 1e12 })) }));
      for (let i = 0; i < 4; i++) await start(live, `a${i}`, { form: "x", n: i, title: `Live ${i}`, tags: ["t"], when: "2026-01-01" });
      await start(other, "o1", { form: "y", title: "Other" });

      await say("none yet", () => t.listDrafts()); await say("no active one", () => t.getActiveDraft()); await say("unknown", () => t.openDraft("0123456789abcdef01234567"));
      const one = await t.createDraft({ label: "Agent" }), two = await t.createDraft();
      const info = ({ id, createdAt, ...r }) => ({ ...r, isRight: /^[0-9a-f]{24}$/.test(id) && Math.abs(Date.now() - createdAt) < 60_000 });
      await say("info", () => [info(one.getInfo()), info(two.getInfo())]);
      await say("listed", async () => (await t.listDrafts()).map(info));
      await say("active", async () => (await t.getActiveDraft()).id === two.id && (await t.startDraft()).id === two.id && (await t.openDraft(one.id)) === one);
      for (const db of ["directory", "userdirectory"]) await say(`no ${db}`, () => one.openDB(db));

      const db = await one.openDB("main");
      await say("which draft", async () => [db.getDraftId() === one.id, live.getDraftId(), (await t.openDB("main", { draftId: one.id })).getDraftId() === one.id, one.getInfo().databases, (await t.listDrafts()).map((d) => d.databases)]);
      await say("reads the live ones", () => all(db));
      const heard = []; let stop = db.addChangeListener((e) => heard.push(...e.changes.map((c) => c.docId)));
      await set(db, "a1", (x) => { x.getData().title = "Drafted"; x.getData().extra = { deep: [1, 2] }; delete x.getData().tags; });
      await set(db, "a1", async (x) => { await x.addAttachment(new Uint8Array(5000), "f.bin", "x/y"); });
      await db.deleteDocument("a2");
      await start(db, "new1", { form: "x", n: 9, title: "New" });
      await set(live, "a3", (x) => { x.getData().title = "Live meanwhile"; }); await db.syncStoreChanges();
      await set(db, "a3", (x) => { x.getData().n = 33; });
      for (let i = 0; i < 100 && !["a1", "a2", "new1", "a3"].every((id) => heard.includes(id)); i++) await new Promise((r) => setTimeout(r, 50));
      await say("heard", () => ["a1", "a2", "new1", "a3"].filter((id) => heard.includes(id))); stop?.();
      await say("in the draft", () => all(db)); await say("live", () => all(live));
      await say("deleted", async () => [await db.getDeletedDocumentIds(), await live.getDeletedDocumentIds()]);
      const files = async (d) => (await d.getAttachment(d.getAttachments()[0].attachmentId)).length;
      await say("a file", async () => files(await db.getDocument("a1")));
      const q = { filter: 'v.eq(v.field("form"), v.string("x"))', fields: ["title", "n"], sortBy: [{ field: "n", direction: "descending" }], includeTotal: true };
      await say("query in the draft", () => query(db, q)); await say("query live", () => query(live, q)); await say("a wrong query", () => query(db, { filter: "form = x" }));
      await say("changes", () => changes(one)); await say("changes of one", () => changes(one, "main")); await say("changes elsewhere", () => changes(one, "other"));
      for (const id of ["a0", "a1", "a2", "a3", "new1", "nothing"]) await say(`diff ${id}`, () => one.diff("main", id).then((d) => ({ ...d, fields: d.fields.map((f) => (f.field === "_attachments" ? f.kind : f)) })));

      const doc = await db.getDocument("a1");
      const never = { addRecipients: [doc, ["cn=x/o=test"]], removeRecipients: [doc, []], setRecipients: [doc, []], repairRecipients: [doc], revealHistory: [doc, []], createDepositKey: [doc], purgeDocumentHistory: ["a1"], requestPurgeOfDeletedDocuments: [["a2"]], setSummarySetup: [{ enabled: true }], setFulltextSetup: [{ enabled: true }], setExtractionSetup: [{ enabled: true }], setHistorySetup: [{ enabled: true }], pullChangesFrom: [other.getStore()], pushChangesTo: [other.getStore()] };
      for (const [name, args] of Object.entries(never)) await say(`refuses ${name}`, () => db[name](...args));

      const db2 = await two.openDB("main");
      await say("the other draft", () => all(db2)); await set(db2, "a0", (x) => { x.getData().title = "Second"; });
      const o1 = await one.openDB("other"); await set(o1, "o1", (x) => { x.getData().title = "Other drafted"; });
      await say("two databases", () => changes(one));
      await say("documents without a database", () => one.commit({ docIds: ["a1"] })); await say("the same to discard", () => one.discard({ docIds: ["a1"] }));
      await say("one document", () => one.commit({ dbId: "main", docIds: ["a1"] }));
      await say("live then", () => all(live)); await say("draft then", () => all(db)); await say("left", () => changes(one)); await say("file then", async () => files(await live.getDocument("a1")));
      await say("discards one", () => one.discard({ dbId: "main", docIds: ["new1"] }));
      await say("draft without", () => all(db)); await say("query without", () => query(db, q));
      await say("discards a database", () => one.discard({ dbId: "other" })); await say("other then", async () => [await all(other), await changes(one)]);
      await say("the rest", () => one.commit()); await say("live at last", () => all(live)); await say("query at last", () => query(live, q));
      await say("ended", async () => [await t.openDraft(one.id), (await t.listDrafts()).length]);
      await say("ended: changes", () => one.listChanges().catch((e) => e.message.replace(one.id, "ID"))); await say("ended: open", () => one.openDB("main").catch((e) => e.message.replace(one.id, "ID")));
      await two.discard(); await say("nothing of the second", () => all(live)); await say("none left", () => t.listDrafts());
      const empty = await t.createDraft(); await empty.openDB("main"); await say("empty", () => empty.commit()); await say("none again", () => t.listDrafts());
    };
    const [core, theirs] = [[], []];
    for (const [t, tell] of [[tenant, core], [usual, theirs]]) {
      try { await steps(t, tell); } catch (e) { failed.push(`${t === tenant ? "core" : "usual"}: ${String(e?.stack ?? e).slice(0, 600)}`); }
    }
    core.forEach(([what, r], i) => {
      count++;
      const [a, b] = [text(r), text(theirs[i]?.[1])];
      if (a !== b) { let k = 0; while (a[k] === b[k] && k < a.length) k++; different.push({ what, core: a.slice(Math.max(0, k - 80), k + 250), usual: b.slice(Math.max(0, k - 80), k + 250) }); }
    });
    // What a draft gave to the live database goes to the server and to others.
    const d = await tenant.createDraft(), into = await d.openDB("shared"), made = await into.createDocument();
    await into.changeDoc(made, (x) => { x.getData().from = "a draft"; });
    const live = await tenant.openDB("shared"), link = await tenant.connectToServer(server, "shared"), there = await usual.openDB("shared");
    await live.pushChangesTo(link); await there.pullChangesFrom(link);
    check("not on the server before", (await there.getAllDocumentIds()).length === 0);
    await d.commit(); await live.pushChangesTo(link); await there.pullChangesFrom(link);
    check("on the server then", (await there.getDocument(made.getId())).getData().from === "a draft");
    // What is open over a draft goes on without errors when it ends: Haven moves it to the live data then.
    const v = await import("/src/features/apps/lib/viewNavigatorRuntime.ts"), design = { columns: [{ name: "from", title: "From", role: "sort" }] };
    for (const end of ["discard", "commit"]) {
      const last = await tenant.createDraft(), over = await last.openDB("shared"), errors = [];
      const one = await over.createDocument();
      await over.changeDoc(one, (x) => { x.getData().from = end; });
      const view = await v.buildDbBridgeView(design, [{ origin: "o", db: over }], { categorizationStyle: "document_then_category" });
      const way = await v.createBridgeNavigator(view);
      await way.gotoFirst();
      check(`a view of a draft before its ${end}`, (await way.getCurrentEntry()) !== null);
      over.addChangeListener(() => {});
      const query = over.queryLive({}, () => {}, { onError: (e) => errors.push(e) });
      await new Promise((r) => setTimeout(r, 200));
      await last[end]();
      check(`the place in a view after the ${end}`, await way.getCurrentEntry().then(() => true, () => false));
      await new Promise((r) => setTimeout(r, 200));
      check(`a live query after the ${end}`, errors.length === 0); query.unsubscribe();
    }
    // An app keeps its place in the changes when Haven moves its database between a draft and the live data.
    const left = await tenant.createDraft(), drafted = await left.openDB("shared");
    await drafted.changeDoc(await drafted.getDocument(made.getId()), (x) => { x.getData().from = "nobody kept this"; });
    const since = async (db, cursor) => { const ids = []; let last = cursor; for await (const c of db.iterateChangeMetadataSince(cursor)) { ids.push(c.docId); last = c.cursor; } return { ids, last }; };
    const inDraft = await since(drafted, null), inLive = await since(live, null);
    check("the draft has its document in the changes", inDraft.ids.includes(made.getId()));
    check("nothing new at the place in the draft", (await since(drafted, inDraft.last)).ids.length === 0);
    check("nothing new at the place in the live data", (await since(live, inLive.last)).ids.length === 0);
    check("all is new in the draft for a place in the live data", (await since(drafted, inLive.last)).ids.includes(made.getId()));
    await left.discard();
    check("all is new in the live data for a place in the draft", (await since(live, inDraft.last)).ids.includes(made.getId()));
    done.push(`steps: ${core.length} and ${theirs.length}`);
  } catch (e) { return { error: String(e?.stack ?? e), done, different, failed }; }
  return { count, done, failed, different };
}
