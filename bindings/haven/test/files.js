// Text that the app reads in files, closing a tenant, and deleting it from this device.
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
    for (const name of ["openDB", "closeDB", "createDraft", "listDrafts", "openDraft", "getActiveDraft", "startDraft", "purgeTimeTravelCache", "disposeCacheManager", "wipeLocalTenant"]) Object.defineProperty(usual, name, { value: own[name] });

    const core = await tenant.openDB("main"), old = await usual.openDB("main"), both = [core, old];
    if (!("dbId" in core) || "dbId" in old) throw new Error("not two variants");
    const bytes = (t) => new TextEncoder().encode(t), looked = [[], []], of = ["core_", "usual_"];
    const files = [["a", "one cucumber", "a.pdf", "application/pdf"], ["b", "two cucumber", "b.png", "image/png"], ["c", "three broken", "c.pdf", "application/pdf"], ["d", "four zucchini", "d.pdf", "application/pdf"]];
    for (const [i, db] of both.entries()) {
      db.registerAttachmentTextExtractor({ supports: (type) => type === "application/pdf", extract: async (b, info) => { const t = new TextDecoder().decode(b); looked[i].push(info.fileName); if (t.includes("broken")) throw new Error("broken"); return t; } });
      await db.setFulltextSetup({ enabled: true, attachments: true });
      for (const [id, text, name, type] of files) {
        await db.createDocument({ id: `${of[i]}${id}` });
        await db.changeDoc(await db.getDocument(`${of[i]}${id}`), async (x) => { x.getData().title = `Title ${id}`; const f = await x.addAttachment(bytes(text), name, type); if (id === "d") x.setAttachmentExtractedText(f.attachmentId, { text: "stored mango" }); });
      }
    }
    const search = (db, i, q, o) => db.searchText(q, o).then((r) => r.hits.map((h) => h.docId).filter((d) => d.startsWith(of[i])).sort().map((d) => d.slice(of[i].length)));
    const compare = async (what, f) => { count++; const [a, b] = await Promise.all(both.map((db, i) => f(db, i).catch((e) => `failed: ${e.message}`))); if (text(a) !== text(b)) different.push({ what, core: a, usual: b }); return a; };
    check("a file is found", text(await compare("cucumber", (db, i) => search(db, i, "cucumber"))) === '["a"]');
    for (const q of ["mango", "zucchini", "broken", "title"]) await compare(q, (db, i) => search(db, i, q));
    await compare("only in files", (db, i) => search(db, i, "cucumber", { fields: ["_attachments"] }));
    await compare("in a query", (db, i) => db.query({ text: { query: "cucumber" } }).then((r) => r.rows.map((x) => x.docId).filter((d) => d.startsWith(of[i])).map((d) => d.slice(of[i].length))));
    for (const [i, db] of both.entries()) await db.changeDoc(await db.getDocument(`${of[i]}a`), (x) => { x.getData().title = "Else"; });
    await compare("after a change", (db, i) => search(db, i, "cucumber"));
    check(`each file once: ${looked[0]}`, looked[0].sort().join() === "a.pdf,c.pdf");
    const remote = await tenant.connectToServer(server, "main"); await core.pushChangesTo(remote);

    // Closed, and opened again with all that was there.
    const ids = (await core.getAllDocumentIds()).sort(), again = (token) => s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session, sessionToken: token }).then((r) => r.tenant);
    await s.closeRestoredTargetsForAccess(access.id);
    const second = await again("second"), third = await again("third");
    // Also what the usual variant wrote: it comes over.
    const now = await (await second.openDB("main")).getAllDocumentIds();
    check("all is there again", ids.every((id) => now.includes(id)));
    check("another object of the tenant", await (await second.openDB("main")) !== core);
    await second.disposeCacheManager();
    check("another one still uses it", (await (await third.openDB("main")).getAllDocumentIds()).length === now.length);
    const places = () => Object.keys(JSON.parse(localStorage.getItem("mindoodb-core-places") ?? "{}")).filter((n) => n.includes(access.tenantId));
    check(`one place: ${places()}`, places().length === 1);
    await s.closeRestoredTargetsForAccess(access.id);
    const at = places()[0].match(/-u-(.*)$/)?.[1] ?? null;
    await s.purgeLocalTenantStorage({ tenantId: access.tenantId, identityId: at });
    check("no place any more", places().length === 0);
    await s.closeRestoredTargetsForAccess(access.id);
    // Without the directory nobody has access. It comes from the server again.
    const none = (t) => t.openDB("main").then(() => "opened", (e) => e.message);
    const fourth = await again("fourth"); const early = await none(fourth); check(`nobody has access: ${early}`, /does not have tenant access yet/.test(early));
    for (const id of ["directory", "userdirectory"]) await (await fourth.openDB(id)).pullChangesFrom(await fourth.connectToServer(server, id));
    const fresh = await fourth.openDB("main"); check("the core has nothing any more", (await fresh.getAllDocumentIds()).length === 0);
    await fresh.pullChangesFrom(await fourth.connectToServer(server, "main"));
    check("the server has it", (await fresh.getAllDocumentIds()).filter((d) => d.startsWith("core_")).length === 4);
    await fourth.wipeLocalTenant(["main"]); await s.closeRestoredTargetsForAccess(access.id);
    // Its keys are gone, too, so it cannot even be opened.
    check("wiped", /Missing required directory access key/.test(await again("fifth").then(() => "opened", (e) => e.message)));
    check("no keys", !(await session.keyBag.listKeys()).some((k) => k.includes(access.tenantId)));
  } catch (e) { return { error: String(e?.stack ?? e), done, different, failed }; }
  return { count, done, failed, different };
}
