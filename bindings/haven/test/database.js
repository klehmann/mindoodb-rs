// The rest of a database, over the core and over the usual variant: readers, history, conflicts, copies, archives, words. Each
// side writes, the other side has to see the same.
async ({ server, admin, password, automerge }) => {
  const s = await import("/src/lib/mindoodb/session.ts");
  const done = [], different = [], failed = [];
  let count = 0;
  const sorted = (x) => (Array.isArray(x) ? x.map(sorted) : x && typeof x === "object" && !(x instanceof Uint8Array) ? Object.fromEntries(Object.entries(x).filter(([, v]) => v !== undefined).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, v]) => [k, sorted(v)])) : x);
  const text = (x) => JSON.stringify(sorted(x), (_, v) => (v instanceof Uint8Array ? `${v.length} bytes` : v));
  const same = (what, core, usual) => {
    count++;
    const [a, b] = [text(core), text(usual)];
    if (a === b || different.length > 60) return;
    let i = 0;
    while (a?.[i] === b?.[i] && i < (a?.length ?? 0)) i++;
    different.push({ what, core: a?.slice(Math.max(0, i - 120), i + 200), usual: b?.slice(Math.max(0, i - 120), i + 200) });
  };
  const check = (what, is) => { count++; if (!is) failed.push(what); };
  const part = async (what, f) => { const n = count; try { await f(); } catch (e) { failed.push(`${what}: ${String(e?.stack ?? e).slice(0, 500)}`); } done.push(`${what}: ${count - n}`); };
  try {
    const names = { ada: "cn=ada/o=test", boss: "cn=admin/o=test", eva: "cn=eva/o=test", ben: "cn=ben/o=test" };
    const ids = Object.fromEntries(await Promise.all(Object.entries(names).map(async ([k, n]) => [k, await s.createUserIdentity(n, "p")])));
    for (const k of ["ada", "eva", "ben"]) await s.ensureUserKeyPairOnIdentity(ids[k], "p");
    const open = async (who) => {
      const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s.decryptIdentityCryptoKeys(ids[who], "p");
      return { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ids[who], wrappingKey) };
    };
    const session = await open("ada");
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: "ada" }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: ids.boss, tenantAdminPassword: "p", firstUserIdentity: ids.ada, callerSession: session,
    });
    const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ids.ada, ...session });
    const syncDirectories = async (t) => {
      for (const id of ["directory", "userdirectory"]) {
        const db = await t.openDB(id), remote = await t.connectToServer(server, id);
        await db.pushChangesTo(remote); await db.pullChangesFrom(remote);
      }
    };
    await syncDirectories(tenant); await tenant.reconcileUserKeys(); await syncDirectories(tenant);
    const key = { adminSigningKey: ids.boss.userSigningKeyPair.privateKey, adminPassword: "p" }, others = {};
    for (const w of ["eva", "ben"]) {
      const joinResponseUri = await tenant.approveJoinRequest(s.createJoinRequestUri(ids[w], w), { ...key, serverUrl: server, format: "uri" });
      await syncDirectories(tenant);
      const own = await open(w), joined = await s.joinTenantLocallyWithLiveBag({ joinResponseUri, identity: ids[w], identityId: w, session: own });
      others[w] = (await s.restoreTenantAccessWithLiveBag({ access: joined.tenantAccess, identity: ids[w], ...own })).tenant;
      await syncDirectories(others[w]); await others[w].reconcileUserKeys(); await syncDirectories(others[w]);
    }
    await syncDirectories(tenant);
    const pair = async (name) => {
      const core = await tenant.openDB(name), usual = await tenant.openDB(name, { ephemeral: true });
      if (!("dbId" in core) || "dbId" in usual) throw new Error("not two variants");
      const direct = async () => {
        for (const [a, b] of [[core, usual], [usual, core]]) { await a.pullChangesFrom(b.getStore()); await a.pullChangesFrom(b.getAttachmentStore(), { storeKind: "attachments" }); }
        await usual.syncStoreChanges();
      };
      return { core, usual, sync: direct, both: [core, usual] };
    };
    const main = await pair("main"), { core, usual, both } = main, link = await tenant.connectToServer(server, "main");
    // Over the server, so that all entries have its receipts.
    const sync = async () => {
      for (const db of both) await db.pushChangesTo(link);
      for (const db of both) await db.pullChangesFrom(link);
      await main.sync();
    };
    const compare = async (what, f, on = both) => {
      const [a, b] = await Promise.all(on.map(async (db) => { try { return await f(db); } catch (e) { return `failed: ${e.message}`; } }));
      same(what, a, b);
      return a;
    };
    // Documents with an id of their own start empty.
    let task = null;
    const make = async (db, { id, initialValues, ...o }) => {
      const doc = await db.createDocument({ id, ...o });
      if (!initialValues) return doc;
      const fill = (d) => void Object.assign(d.getData(), initialValues);
      if (task) return db.changeDoc(doc, fill).then(() => doc);
      await sync();
      return change(db, await db.getDocument(id), fill);
    };
    const bytes = (n, k = 7) => Uint8Array.from({ length: n }, (_, i) => (i * k) & 255);
    const every = async (of) => { const all = []; for await (const x of of) all.push(x); return all; };
    const docSaid = (d) => d && { id: d.getId(), data: d.getData(), deleted: d.isDeleted(), created: d.getCreatedAt() };
    const entries = async (db, id) => (await db.getDocumentHistoryPage(id)).entries.map((e) => e.entryId);

    // Entries that reach the server together have the same time, and the usual variant takes those in any order.
    const change = async (db, doc, ...how) => { await db.changeDoc(doc, ...how); await sync(); return db.getDocument(doc.getId()); };
    await part("changing", async () => {
      for (const [i, db] of both.entries()) {
        let doc = await make(db, { id: `task_${i}`, initialValues: { title: "First", tags: ["a", "b"], n: 1, info: { deep: [1, 2] } } });
        doc = await change(db, doc, (d) => { d.getData().title = "Second"; d.updateText("body", "Hello world"); });
        doc = await change(db, doc, async (d) => {
          const a = await d.addAttachment(bytes(5000), "a.bin", "application/x"); const b = await d.addAttachment(bytes(300_000, 3), "b.txt", "text/plain");
          await d.addAttachment(bytes(9), "gone", "x/y"); await d.removeAttachment(d.getAttachments().at(-1).attachmentId);
          check("size of a file in the change", a.size === 5000 && b.size === 300_000 && d.getAttachments().length === 2);
          d.getData().files = d.getAttachments().length; d.getData().cover = a.attachmentId;
        }, { attribution: { kind: "agent", via: "test", tool: "t", model: "m" } });
        doc = await change(db, doc, async (d) => {
          const [a, b] = d.getAttachments();
          await d.appendToAttachment(a.attachmentId, bytes(77));
          await d.setAttachmentExtractedText(b.attachmentId, { text: "words of zebra", status: "done", engine: "e1", extractedAt: 5 });
          d.getData().tags.push("c"); delete d.getData().n;
        });
        doc = await change(db, doc, (d) => { d.getData().info.deep.splice(0, 1); d.getData().title = "Third"; });
        same("entries of the changes", (await entries(db, doc.getId())).length, 6);
        check(`${i}: files`, (await doc.getAttachment(doc.getData().cover)).length === 5077);
        let error; try { await db.changeDoc(doc, async (d) => { d.getData().title = "never"; await d.addAttachment(bytes(5), "n", "x/y"); throw new Error("no"); }); } catch (e) { error = e.message; }
        check(`${i}: a failed change leaves nothing`, error === "no" && (await db.getDocument(doc.getId())).getAttachments().length === 2);
      }
      await sync();
      for (const id of (task = ["task_0", "task_1"])) {
        await compare(`${id} as it is`, async (db) => docSaid(await db.getDocument(id)));
        await compare(`${id} files`, async (db) => { const d = await db.getDocument(id); return Promise.all(d.getAttachments().map(async (a) => [...(await d.getAttachment(a.attachmentId))].reduce((x, y) => (x * 31 + y) % 1e9, 7))); });
      }
    });
    await part("history", async () => {
      await core.deleteDocument("task_0"); await sync(); await usual.undeleteDocument("task_0"); await sync();
      for (const id of [...task, "none"]) {
        await compare(`${id} page`, (db) => db.getDocumentHistoryPage(id));
        await compare(`${id} page with agents`, (db) => db.getDocumentHistoryPage(id, { includeAttribution: true, limit: 3 }));
        await compare(`${id} next page`, (db) => db.getDocumentHistoryPage(id, { limit: 3, cursor: { offset: 3 } }));
        await compare(`${id} graph`, (db) => db.analyzeDocumentDagAtTimestamp(id, Date.now() + 1000).then(({ timestamp: _, ...r }) => r));
        await compare(`${id} revisions`, async (db) => (await every(db.iterateDocRevisionsSince(id, null))).map(({ doc, cursor: _, trustedTime: __, ...r }) => ({ ...r, doc: docSaid(doc) })));
        if (id === "none") continue;
        for (const e of await entries(usual, id)) {
          const [mine, theirs] = await Promise.all(both.map((db) => db.describeDocumentDagEntry(id, e))), touched = (x) => x.decodedChange?.touchedPaths ?? [];
          // The usual variant forgets lists in which something was added or removed.
          check(`${id} paths ${e}`, touched(theirs).every((p) => touched(mine).includes(p)) && touched(mine).every((p) => p.endsWith("[]") || touched(theirs).includes(p)));
          if (theirs.decodedChange) theirs.decodedChange.touchedPaths = mine.decodedChange?.touchedPaths;
          same(`${id} entry ${e}`, mine, theirs);
          await compare(`${id} state ${e}`, async (db) => { const r = await db.materializeDocumentBranchAtEntry(id, e); return r && { ...r, doc: docSaid(r.doc) }; });
          await compare(`${id} heads ${e}`, async (db) => { const r = await db.materializeDocumentAtHeads(id, [e, "x"]); return r && { ...r, doc: docSaid(r.doc) }; });
        }
      }
      await compare("revisions", async (db) => (await every(db.iterateChangeRevisionsSince(null))).map(({ entryId, witnessed, doc }) => ({ entryId, witnessed, doc: docSaid(doc) })).sort((a, b) => (a.entryId < b.entryId ? -1 : 1)));
      const to = async (db, id) => db.restoreDocumentToEntry(id, (await entries(db, id))[2]);
      const [a, b] = [await to(core, "task_0"), await to(usual, "task_1")];
      const plain = ({ docId, restoredFromEntryId, ...r }) => ({ ...r, removedFields: r.removedFields.sort(), removedAttachmentIds: r.removedAttachmentIds.length, restoredAttachmentIds: r.restoredAttachmentIds.length });
      same("restored", plain(a), plain(b));
      await sync();
      for (const id of task) await compare(`${id} restored`, async (db) => docSaid(await db.getDocument(id)));
      await compare("ids then", (db) => db.getAllDocumentIdsAtTimestamp(Date.now()).then((l) => l.sort()));
    });
    await part("conflicts", async () => {
      for (let i = 0; i < 3; i++) await make(core, { id: `c${i}`, initialValues: { title: "base", list: [1, 2], sub: { a: 1 }, keep: "k" } });
      await sync();
      const mark = await Promise.all(both.map((db) => db.getConflictScanCheckpoint()));
      const edit = (db, id, f) => db.getDocument(id).then((d) => db.changeDoc(d, (x) => f(x.getData())));
      await edit(core, "c0", (d) => { d.title = "core"; d.sub.a = 2; }); await edit(usual, "c0", (d) => { d.title = "usual"; d.sub.a = 3; });
      await edit(core, "c1", (d) => { d.title = "one"; }); await edit(usual, "c1", (d) => { d.keep = "two"; });
      await sync();
      // The core names all fields of an entry at once, and may find another one first. With a limit the usual variant
      // returns more than that if the later entry won, which is by chance.
      const byPath = (a, b) => (a.pathString < b.pathString ? -1 : 1);
      const told = (events, some) => {
        const paths = new Map(), out = [];
        for (const e of events) {
          if (e.conflict) paths.set(e.conflict.docId, [...(paths.get(e.conflict.docId) ?? []), ...e.conflict.paths]);
          else out.push(e.type === "scanCheckpoint" ? e.type : { ...e, receiptOrder: 0, ...(some && e.conflictsFound ? { conflictsFound: "some" } : {}) });
        }
        return { out, paths: [...paths].map(([id, all]) => [id, some ? all.length > 0 : all.sort(byPath)]) };
      };
      const report = async (db, id, o) => { const { scanCheckpoint: _, conflicts, ...r } = await db.getDocumentConflictReport(id, o); return { ...r, paths: conflicts.flatMap((c) => c.paths).sort(byPath), resolutions: r.resolutions.map((x) => ({ ...x, receiptOrder: 0 })) }; };
      const look = async (when) => {
        for (const id of ["c0", "c1", "c2", "task_0"]) for (const detail of ["paths-only", "values"]) await compare(`${when} ${id} ${detail}`, (db) => report(db, id, { detail }));
        for (const o of [{}, { mode: "full" }, { mode: "full", maxConflictsPerDoc: 1 }]) await compare(`${when} events ${JSON.stringify(o)}`, async (db) => told(await every(db.analyzeDocumentConflicts(["c0", "c1", "c2"], o)), o.mode !== "full" || !!o.maxConflictsPerDoc));
        same(`${when} since`, ...(await Promise.all(both.map(async (db, i) => (await every(db.analyzeDocumentConflicts(["c0", "c1", "c2"], { mode: "full", since: mark[i] }))).filter((e) => e.conflictsFound).map((e) => [e.docId, e.conflictsFound])))));
        await compare(`${when} base values`, async (db) => {
          const { conflicts } = await db.getDocumentConflictReport("c0");
          return (await db.getDocumentConflictBaseValues("c0", conflicts.flatMap((c) => c.paths.map((p) => ({ location: c.location, path: p.path, pathString: p.pathString }))))).sort(byPath);
        });
      };
      await look("open");
      await edit(core, "c0", (d) => { d.title = "both"; }); await sync();
      await look("one solved");
      await compare("graph of a conflict", (db) => db.analyzeDocumentDagAtTimestamp("c0", Date.now() + 1000).then(({ timestamp: _, ...r }) => r));
    });
    await part("editors", async () => {
      const body = ["body"], am = await import(automerge);
      await compare("cursors", async (db) => {
        const d = await db.getDocument("task_1"), c = await db.getTextCursors(d, body, ["start", 3, 7, "end"]), b = await db.getTextCursors(d, body, [4], { move: "before" });
        return { c, b, back: await db.resolveTextCursors(d, body, c.cursors) };
      });
      const { cursors } = await core.getTextCursors(await core.getDocument("task_1"), body, [6]);
      const d = await usual.getDocument("task_1");
      await usual.changeDoc(d, (x) => x.updateText("body", "Oh, Hello big world")); await sync();
      await compare("cursors later", async (db) => db.resolveTextCursors(await db.getDocument("task_1"), body, cursors));
      await compare("snapshot heads", async (db) => { const x = await db.exportAutomergeSnapshot(await db.getDocument("task_1")); return x.heads; });
      for (const [i, db] of both.entries()) {
        const other = both[1 - i], id = `am${i}`;
        const doc = await make(db, { id, initialValues: { a: 1 } }); await sync();
        const there = await other.getDocument(id), base = there.getHeads?.() ?? (await other.exportAutomergeSnapshot(there)).heads;
        const before = am.load((await other.exportAutomergeSnapshot(there)).binary), after = am.change(before, (x) => { x.b = 2; });
        const r = await db.applyAutomergeChanges(doc, { changes: am.getChanges(before, after), replicaHeads: base });
        check(`changes of an editor ${i}`, r.data.b === 2 && r.doc.getData().b === 2 && r.changesSince.changes.length >= 1);
        try { await db.applyAutomergeChanges(doc, { changes: [] }); check("nothing to apply", false); } catch (e) { check(e.message, /at least one change/.test(e.message)); }
      }
      await sync();
    });
    await part("readers", async () => {
      const list = (d) => d.getRecipients().map(({ historyFrom, ...r }) => ({ ...r, historyFrom: !!historyFrom })).sort((a, b) => (a.keyFingerprint < b.keyFingerprint ? -1 : 1));
      const plain = ({ entryId, ...r }) => ({ ...r, added: r.added.map(({ historyFrom, ...x }) => x), removed: r.removed.map(({ historyFrom, ...x }) => x) });
      const steps = [["addRecipients", [names.eva]], ["addRecipients", [names.eva, "cn=nobody/o=test"]], ["addRecipients", [names.ben], { history: "none" }], ["revealHistory", [names.ben]], ["removeRecipients", [names.eva]], ["setRecipients", [names.eva]], ["repairRecipients"]];
      const made = [];
      for (const [i, db] of both.entries()) {
        const doc = await make(db, { id: `sealed${i}`, assumeUniqueId: true, recipients: [], initialValues: { secret: "s" } }), out = [];
        check(`${i}: sealed`, doc.isSealed() && doc.isEncryptedFor([names.ada]) && !doc.isEncryptedFor([names.ada, names.eva]));
        for (const [name, ...args] of steps) {
          try { out.push([name, plain(await db[name](doc, ...args)), list(doc), doc.getRecipientEpoch()]); } catch (e) { out.push([name, e.message, list(doc)]); }
          out.push(await db.recipientsNeedRepair(doc));
        }
        try { await db.addRecipients(doc, ["cn=nobody/o=test"], { strict: true }); out.push("not strict"); } catch (e) { out.push(e.message); }
        await db.changeDoc(doc, (d) => { d.getData().more = 1; });
        made.push(out);
      }
      made[0].forEach((x, i) => same(`readers, step ${i >> 1}`, x, made[1][i]));
      await sync();
      for (const id of ["sealed0", "sealed1"]) await compare(`${id} on both sides`, async (db) => { const d = await db.getDocument(id); return docSaid(d); });
      // The usual variant forgets them after its own changes until it reads the document again.
      await compare("readers on both sides", async (db) => { const d = await db.getDocument("sealed0"); return [list(d), d.getRecipientEpoch()]; });
      const group = "sealed0";
      for (const db of both) { const k = await db.createDepositKey(group); check("a deposit key", k.groupDocId === group && /BEGIN/.test(k.publicKeyPem)); await sync(); }
      const keys = await compare("deposit keys", (db) => db.listDepositKeys(group));
      check("two deposit keys", keys.length === 2);
      await compare("all deposit keys", (db) => db.listDepositKeys());
      // Eva reads what is for her, over the core as well.
      await core.pushChangesTo(link);
      const her = await others.eva.openDB("main"), hers = await others.eva.connectToServer(server, "main");
      await her.pullChangesFrom(hers); await others.eva.reconcileUserKeys?.();
      check("eva reads it", (await her.getDocument("sealed1")).getData().more === 1);
    });
    await part("setups and folders", async () => {
      for (const [i, db] of both.entries()) {
        await db.setFulltextSetup({ enabled: true, fields: ["title", "body", "secret"], attachments: true }); await db.setSummarySetup({ fields: [{ path: "title" }] }); await db.setExtractionSetup({ enabled: true });
        await sync();
        for (const n of ["getFulltextSetup", "getSummarySetup", "getExtractionSetup", "getHistorySetup"]) await compare(`${i} ${n}`, (x) => x[n]());
      }
      const file = core.filing("cabinet"), there = usual.filing("cabinet");
      const box = await file.createFolder({ name: "Box" }), inBox = await file.createFolder({ name: "In it", parentId: box.folderId });
      await file.add({ docId: "task_1" }, [inBox.folderId]); await sync();
      const said = async (f) => ({ folders: (await f.listFolders()).map(({ folderId, name, parentId }) => ({ folderId, name, parentId })) });
      same("folders", await said(file), await said(there));
      await there.add({ docId: "task_0" }, [box.folderId]); await sync();
      same("folders again", await said(core.filing("cabinet")), await said(usual.filing("cabinet")));
    });
    await part("words", async () => {
      const cities = ["Berlin wall", "Bern and Berlin", "Paris", "Berliner Luft", "a Zebra in Paris", "wall"];
      for (const [i, title] of cities.entries()) await make(both[i % 2], { id: `w${i}`, initialValues: { title, body: i % 2 ? "common words" : "common" } });
      await sync();
      for (const q of ["berlin", "berlin wall", "paris", "zebra", "berlni", "comm", "nothing", ""]) for (const o of [{}, { prefix: false }, { combineWith: "OR" }, { fuzzy: 1 }, { fuzzy: true }, { fields: ["title"] }, { limit: 1 }]) {
        await compare(`words ${q} ${JSON.stringify(o)}`, async (db) => { const r = await db.searchText(q, o); return o.limit ? r.hits.length : r.hits.map((h) => h.docId).sort(); });
      }
    });
    await part("copies", async () => {
      const to = await pair("other"), pairs = [[core, to.core], [usual, to.usual]];
      // Without objects within objects, which the usual variant cannot copy this way.
      const flat = await make(core, { id: "flat", initialValues: { title: "F", tags: ["x", { y: 1 }] } }); await core.changeDoc(flat, async (d) => { await d.addAttachment(bytes(5000), "f.bin", "x/y"); }); await sync();
      const all = [["flat"], ["flat", { targetDocId: "same" }], ["task_1", { targetDocId: "same", mode: "history" }], ["task_1", { mode: "history" }], ["sealed0"], ["sealed0", { recipients: [names.eva] }], ["sealed0", { decryptionKeyId: "default" }], ["w1", { idPrefix: "copy" }], ["none"], ["w2", { targetDocId: "named", authorship: "preserve" }]];
      // The core puts all of a flat copy into one entry, and words reasons its own way.
      const clean = ({ sourceDocId, targetDocId, copiedBytes, copiedEntries, ...r }) => r, feasible = ({ reasons, ...r }) => ({ ...r, reasons: reasons.map((x) => x.code) });
      const run = async (what, f) => { const out = []; for (const p of pairs) { try { out.push(await f(...p)); } catch (e) { out.push(`failed: ${/options/.test(e.message) ? "options" : e.message}`); } } same(what, ...out); };
      const values = ({ _attachments, _lastModified, _provenance, _encryptFor, ...d }) => ({ ...d, from: _provenance?.sourceDocId, readers: _encryptFor && Object.keys(_encryptFor).sort(), files: _attachments?.map((a) => a.fileName) });
      for (const [id, o] of all) {
        await run(`can copy ${id} ${JSON.stringify(o)}`, async (a, b) => feasible(await a.canCopyDocumentTo(id, b, o)));
        await run(`copy ${id} ${JSON.stringify(o)}`, async (a, b) => { const r = await a.copyDocumentTo(id, b, o); return { ...clean(r), doc: values((await b.getDocument(r.targetDocId)).getData()) }; });
      }
      await run("many", async (a, b) => { const seen = [], r = await a.copyDocumentsTo({ docIds: ["w0", "none", "w3"] }, b, { onProgress: (p) => seen.push(p.phase) }); return { ...clean(r), copiedEntries: 0, copiedDocIds: r.copiedDocIds.length, documents: r.documents.map(clean), failed: r.failed.map((f) => f.docId), end: seen.at(-1) }; });
      await run("by prefix", async (a, b) => (await a.copyDocumentsTo({ idPrefix: "w" }, b)).documents.length);
    });
    await part("a search without an index", async () => {
      // By the code of the error an app turns the index on or searches on its own.
      await compare("search without an index", async (db) => { try { await db.query({ text: { query: "x" } }); return "found"; } catch (e) { return [e.name, e.code]; } }, (await pair("unsearched")).both);
    });
    await part("archives", async () => {
      const ids = ["task_1", "c0"], files = [];
      await compare("a sealed document in an archive", (db) => db.exportDocumentArchive(["sealed0"]));
      for (const db of both) files.push(await db.exportDocumentArchive(ids, { location: "here", tenantLabel: "T", note: "n" }));
      same("names of files", Object.keys(files[0]).sort(), Object.keys(files[1]).sort());
      const into = await pair("restored"), more = await pair("again");
      // Each side reads what the other one wrote.
      for (const [i, target] of [[1, into], [0, more]]) {
        const out = [];
        for (const db of [target.core, target.usual]) {
          const a = await db.readDocumentArchive(files[i]), before = await db.checkDocumentArchiveImport(a), r = await db.importDocumentArchive(a, { docIds: ["task_1", "c0"] });
          out.push({ before, r, after: await db.checkDocumentArchiveImport(a), doc: { ...docSaid(await db.getDocument("task_1")), created: 0 }, history: (await db.getDocumentHistoryPage("task_1")).entries.length });
        }
        same(`archive ${i}`, ...out);
      }
      const broken = { ...files[0] }, name = Object.keys(broken).find((n) => /entries|data|chunk/.test(n)) ?? Object.keys(broken).at(-1);
      broken[name] = bytes(10);
      await compare("a damaged archive", async (db) => { try { await db.readDocumentArchive(broken); return "read"; } catch { return "refused"; } });
    });
    await part("care", async () => {
      const p = [await pair("care0"), await pair("care1")], out = [];
      for (const [i, q] of p.entries()) {
        const db = q.both[i], doc = await make(db, { id: "x", initialValues: { a: 1 } });
        await db.changeDoc(doc, async (d) => { await d.addAttachment(bytes(600_000), "big", "x/y"); });
        const r = [await db.reclaimIncompleteAttachmentUploads({ minAgeMs: 0 }), await db.purgeDocumentHistory("x")];
        r.push((await db.getAllDocumentIds()).length, (await db.getStore().getAllIds()).length, (await db.getAttachmentStore().getAllIds()).length);
        try { r.push(await db.requestPurgeOfDeletedDocuments(["x"])); } catch (e) { r.push("refused"); }
        r.push(db.getQuarantineLog(), db.getInaccessibleDocumentCount());
        out.push(r);
      }
      same("care", ...out);
    });
    return { count, done, failed, different };
  } catch (e) { return { count, done, failed, different, error: String(e?.stack ?? e).slice(0, 1500) }; }
}
