// Haven in several tabs.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts");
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
    const newTab = async () => { const w = open(location.href); await new Promise((ok) => (w.document.readyState === "complete" && w.location.href !== "about:blank" ? ok() : (w.onload = ok))); return w; };
    // The core runs where it is needed first: there.
    const first = await newTab(), s1 = await first.eval('import("/src/lib/mindoodb/session.ts")');
    const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s1.decryptIdentityCryptoKeys(ada, "p");
    const session = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s1.loadIdentityKeyBag(ada, wrappingKey) };
    const { tenantAccess: access } = await s1.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: me }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: boss, tenantAdminPassword: "p", firstUserIdentity: ada, callerSession: session,
    });
    localStorage.setItem(h.HAVEN_LOCAL_STORAGE_KEYS.tenantAccesses, JSON.stringify([access]));
    const saved = btoa([...await session.keyBag.save()].map((c) => String.fromCharCode(c)).join(""));
    // What this page and the others have in common. In another tab the modules are other ones.
    const opened = async (w) => {
      const s = await w.eval('import("/src/lib/mindoodb/session.ts")');
      // Each logs in for itself.
      const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s.decryptIdentityCryptoKeys(ada, "p");
      const mine = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ada, wrappingKey, saved) };
      const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...mine });
      return { w, s, tenant, db: await tenant.openDB("main") };
    };
    const tab = async () => opened(await newTab());
    const make = async (db, id, fields) => { const d = await db.createDocument({ id }); await db.changeDoc(d, (x) => void Object.assign(x.getData(), fields)); };
    const until = async (what, is) => { for (let i = 0; i < 200; i++) { if (await is()) return check(what, true); await new Promise((ok) => setTimeout(ok, 50)); } check(what, false); };
    const directories = async ({ tenant }) => { for (const id of ["directory", "userdirectory"]) { const d = await tenant.openDB(id), r = await tenant.connectToServer(server, id); await d.pushChangesTo(r); await d.pullChangesFrom(r); } };
    const one = await opened(first);
    await directories(one);
    const [two, three] = [await opened(window), await tab()];
    const heard = { two: new Set(), three: new Set() };
    two.db.addChangeListener((e) => e.changes.forEach((c) => heard.two.add(c.docId)));
    three.db.addChangeListener((e) => e.changes.forEach((c) => heard.three.add(c.docId)));
    let rows = [];
    const live = two.db.queryLive({ sort: [{ field: "n" }] }, (r) => (rows = (r.documents ?? r.rows ?? r.docs ?? []).map((d) => d.id ?? d.docId)));
    await new Promise((ok) => setTimeout(ok, 300));
    for (const [i, t] of [one, two, three].entries()) await make(t.db, `d${i}`, { n: i });
    for (const t of [one, two, three]) check("all are everywhere", (await t.db.getAllDocumentIds()).sort().join() === "d0,d1,d2", await t.db.getAllDocumentIds());
    await until("everybody hears of the others", () => ["d0", "d1", "d2"].every((d) => heard.two.has(d) && heard.three.has(d)));
    await until("a live query", () => rows.length === 3);
    const cores = async () => (await navigator.locks.query()).held.filter((l) => /^mindoodb.*core/.test(l.name)).map((l) => l.name).join();
    const core = await cores();
    check("one core for all", (await navigator.locks.query()).held.filter((l) => /^mindoodb.*core/.test(l.name)).length === 1);
    // Both change the same document.
    await Promise.all(Array.from({ length: 20 }, (_, i) => { const t = [two, three][i % 2]; return t.db.getDocument("d0").then((d) => t.db.changeDoc(d, (x) => { x.getData()[`f${i}`] = i; })); }));
    const d0 = (await one.db.getDocument("d0")).getData();
    check("no change is lost", Array.from({ length: 20 }, (_, i) => d0[`f${i}`] === i).every(Boolean), d0);
    // A key that one of them makes.
    const draft = await two.tenant.createDraft({ label: "Mine" });
    await (await draft.openDB("main")).changeDoc(await (await draft.openDB("main")).getDocument("d1"), (x) => { x.getData().n = 100; });
    const theirs = await three.tenant.openDraft(draft.id);
    check("a draft of another tab", (await theirs.listChanges()).length === 1);

    // The tab with the core is closed while the others write.
    const file = new Uint8Array(1_500_000).map((_, i) => (i * 7919) >> 5);
    await two.db.changeDoc(await two.db.getDocument("d2"), (x) => x.addAttachment(file, "f.bin", "x/y"));
    const writes = Array.from({ length: 40 }, (_, i) => make([two, three][i % 2].db, `w${i}`, { n: 10 + i }).then(() => `w${i}`, (e) => e));
    await writes[4];
    one.w.close();
    const at = performance.now(), made = await Promise.all(writes), bad = made.filter((m) => typeof m !== "string");
    done.push(`40 writes, after the close: ${Math.round(performance.now() - at)} ms, ${bad.length} failed`);
    check("one at most fails, and says why", bad.length <= 1 && bad.every((e) => /not known whether/.test(e.message)), bad.map(String));
    const now = await two.db.getAllDocumentIds();
    check("what was stored is there", made.every((m) => typeof m !== "string" || now.includes(m)) && new Set(now).size === now.length, now);
    await until("news of the next core", () => now.every((d) => heard.two.has(d) && heard.three.has(d)));
    await until("the live query goes on", () => rows.length === now.length);
    const d2 = await three.db.getDocument("d2"), read = await d2.getAttachment(d2.getAttachments()[0].attachmentId);
    check("the file", read.length === file.length && read.every((x, i) => x === file[i]));
    check("another core", (await cores()) !== core);
    check("the draft", (await (await three.tenant.openDraft(draft.id)).listChanges()).length === 1);

    // Everything reaches the server, from both.
    const remote = await two.tenant.connectToServer(server, "main"), again = await three.tenant.connectToServer(server, "main");
    await Promise.all([two.db.pushChangesTo(remote), three.db.pushChangesTo(again)]);
    const there = new Set(await remote.getAllIds());
    check("sent", (await two.db.getStore().getAllIds()).every((id) => there.has(id)));

    // The last one alone, and then a new one.
    three.w.close();
    check("alone", (await two.db.getAllDocumentIds()).length === now.length);
    const four = await tab();
    check("a new tab", (await four.db.getAllDocumentIds()).length === now.length);
    await make(four.db, "last", { n: 99 });
    await until("and its news", () => heard.two.has("last"));
    live.unsubscribe?.();
    four.w.close();
  } catch (e) { return { count, failed, error: `${e?.stack ?? e}`.slice(0, 1500), done }; }
  return { count, done, failed };
}
