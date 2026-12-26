async ({ server, admin, password, docs, part, state }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), times = {};
  let at = performance.now();
  const step = (what) => { times[what] = Math.round(performance.now() - at); at = performance.now(); };
  try {
    // As Haven does when it starts and when somebody unlocks it: SQLite in OPFS, and a cache that is kept.
    const [cache, sqlite] = [await import("/src/lib/mindoodb/localCacheEncryption.ts"), await import("/src/lib/mindoodb/opfs/opfsSqliteHost.ts")];
    const { HAVEN_LOCAL_STORAGE_KEYS } = await import("/src/shared/storage/havenStorage.ts"), scope = "0b016362-2352-4c34-a492-1a2cd729fec8";
    localStorage.setItem(HAVEN_LOCAL_STORAGE_KEYS.activeIdentity, scope);
    const { key, sqlKey } = await cache.deriveLocalCacheKey("5".repeat(64), "ada");
    cache.rememberLocalCacheKey(scope, key, { sqlKey, stable: true });
    times.sqlite = !!(await sqlite.startOpfsSqliteHost());
    at = performance.now();
    const open = async (user, pass, bag) => {
      const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(user, pass);
      return { sessionToken: "s", ...keys, keyBag: await s.loadIdentityKeyBag(user, wrappingKey, bag) };
    };
    if (part === "seed") {
      const ada = await s.createUserIdentity("cn=ada/o=test", "ada-pass"), boss = await s.createUserIdentity("cn=admin/o=test", "boss-pass");
      const session = await open(ada, "ada-pass"), connection = { id: "c", name: "c", serverUrl: server, identityId: "ada" };
      const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
        connection, systemAdminIdentity: admin, systemAdminPassword: password, tenantId: `t${crypto.randomUUID().slice(0, 8)}`,
        tenantAdminIdentity: boss, tenantAdminPassword: "boss-pass", firstUserIdentity: ada, callerSession: session,
      });
      const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session });
      const db = await tenant.openDB("main");
      if (!("dbId" in db)) throw new Error("not the core");
      const text = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(8), kinds = ["Task", "Note", "Contact", "Order"];
      const one = async (i) => {
        const doc = await db.createDocument({ initialValues: { form: kinds[i % 4], title: `Document ${i}`, status: i % 3 ? "open" : "done", n: i, body: `${i} ${text}`, tags: ["a", `t${i % 20}`] } });
        if (i % 2) await db.changeDoc(doc, (d) => { d.getData().title = `Document ${i}, changed`; });
      };
      for (let i = 0; i < docs; i += 50) await Promise.all(Array.from({ length: Math.min(50, docs - i) }, (_, k) => one(i + k)));
      await db.pushChangesTo(await tenant.connectToServer(server, "main"));
      const dir = await tenant.openDB("directory"); await dir.pushChangesTo(await tenant.connectToServer(server, "directory"));
      let bag = ""; for (const b of await session.keyBag.save()) bag += String.fromCharCode(b);
      return { times, state: { ada, access, bag: btoa(bag) } };
    }
    const session = await open(state.ada, "ada-pass", state.bag); step("unlock");
    const { tenant } = await s.restoreTenantAccessWithLiveBag({ access: state.access, identity: state.ada, ...session });
    if (part === "first") for (const id of ["directory", "userdirectory"]) {
      const db = await tenant.openDB(id); await db.pullChangesFrom(await tenant.connectToServer(server, id)).catch(() => {});
    }
    step("tenant");
    const db = await tenant.openDB("main"); step("open");
    if (part === "first") { times.received = (await db.pullChangesFrom(await tenant.connectToServer(server, "main"))).transferredEntries; step("pull"); }
    times.ids = (await db.getAllDocumentIds()).length; step("listIds");
    const ask = (n) => db.query({ filter: `v.eq(v.field("status"), v.string("open"))`, sortBy: [{ field: "n", direction: "descending" }], fields: ["title", "n"], limit: n });
    const r = await ask(100); times.found = r.total; step("firstQuery");
    for (let i = 0; i < 10; i++) await ask(100); step("tenQueries");
    const id = r.rows[50].docId; await db.getDocument(id); step("oneDocument");
    await Promise.all(r.rows.map((x) => db.getDocument(x.docId))); step("hundredDocuments");
    await db.changeDoc(await db.getDocument(id), (d) => { d.getData().title = `Edited ${Date.now()}`; }); step("oneChange");
    const next = await ask(100); step("queryAfterChange");
    if (!next.rows.some((x) => String(x.fields.title).startsWith("Edited"))) throw new Error("the change is not in the query");
    if (times.ids !== docs) throw new Error(`${times.ids} documents`);
    // Whoever saves indexes later gets the time for it.
    await new Promise((ok) => setTimeout(ok, 4000)); await s.flushOpenTenantCaches(); await tenant.closeDB?.("main");
    return { times };
  } catch (e) { return { times, error: String(e?.stack ?? e) }; }
}
