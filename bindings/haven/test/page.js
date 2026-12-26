async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), done = [];
  const same = (a, b, what) => { if (JSON.stringify(a) !== JSON.stringify(b)) throw new Error(`${what}: ${JSON.stringify(a)} instead of ${JSON.stringify(b)}`); };
  let at = performance.now();
  const step = (what) => { done.push(`${what}: ${Math.round(performance.now() - at)} ms`); at = performance.now(); };
  try {
    const open = async (user, pass, bag) => {
      const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(user, pass);
      return { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(user, wrappingKey, bag) };
    };
    const ada = await s.createUserIdentity("cn=ada/o=test", "ada-pass"), boss = await s.createUserIdentity("cn=admin/o=test", "boss-pass");
    const session = await open(ada, "ada-pass"), connection = { id: "c", name: "c", serverUrl: server, identityId: "ada" };
    const tenantId = `t${crypto.randomUUID().slice(0, 8)}`;
    step("identity");
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection, systemAdminIdentity: admin, systemAdminPassword: password, tenantId, tenantLabel: "Test",
      tenantAdminIdentity: boss, tenantAdminPassword: "boss-pass", firstUserIdentity: ada, callerSession: session,
    });
    step("tenant at the server");
    const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session });
    const db = await tenant.openDB("main");
    if (!("dbId" in db)) throw new Error("not the core");
    step("open");
    const events = []; const off = db.addChangeListener((e) => events.push(e));
    const doc = await db.createDocument({ initialValues: { form: "Task", title: "First", tags: ["a", "b"], sub: { n: 1 } } });
    await db.changeDoc(doc, (d) => {
      const x = d.getData(); x.title = "Changed"; x.tags.push("c"); x.sub.n = 2; x.when = new Date(0); delete x.form; x.form = "Task";
    });
    const { _attachments, _lastModified, ...data } = (await db.getDocument(doc.getId())).getData();
    same(data, { form: "Task", sub: { n: 2 }, tags: ["a", "b", "c"], title: "Changed", when: "1970-01-01T00:00:00.000Z" }, "after changeDoc");
    await db.changeDoc(doc, async (d) => { await d.addAttachment(new TextEncoder().encode("hello"), "a.txt", "text/plain"); });
    same(new TextDecoder().decode(await doc.getAttachment(doc.getAttachments()[0].attachmentId)), "hello", "the file");
    step("write");
    for (let i = 0; i < 50; i++) await db.createDocument({ initialValues: { form: "Task", title: `T${i}`, n: i } });
    step("50 documents");
    const found = await db.query({ filter: `v.gte(v.field("n"), v.number(45))`, sortBy: [{ field: "n", direction: "descending" }], fields: ["title"] });
    done.push(JSON.stringify(found).slice(0, 300));
    same(found.total, 5, "found"); same(found.rows.map((r) => r.fields.title), ["T49", "T48", "T47", "T46", "T45"], "in order");
    step("query");
    await db.deleteDocument(doc.getId());
    const gone = await db.getDocument(doc.getId()).then(() => "there", (e) => e.name); same(gone, "DocumentDeletedError", "deleted");
    same((await db.getAllDocumentIds()).length, 50, "ids");
    let n = 0; for await (const { doc } of db.iterateChangesSince(null)) n += doc.isDeleted() ? 100 : 1; same(n, 150, "changes");
    step("delete and changes");
    await new Promise((ok) => setTimeout(ok, 300)); off();
    if (!events.some((e) => e.origin === "local" && e.changes.length)) throw new Error("nobody was told");
    const remote = await tenant.connectToServer(server, "main");
    const sent = await db.pushChangesTo(remote); step(`push ${JSON.stringify(sent)}`);
    if (!(sent.transferredEntries > 50)) throw new Error("not sent");
    const files = await tenant.connectToServer(server, "main", "attachments");
    await db.pushChangesTo(files, { storeKind: "attachments" });
    // The usual variant reads what the core wrote.
    const usual = await tenant.openDB("main", { ephemeral: true });
    if ("dbId" in usual) throw new Error("the core, too");
    await usual.pullChangesFrom(remote);
    same((await usual.getAllDocumentIds()).length, 50, "read by the usual variant");
    const other = await usual.createDocument({ initialValues: { title: "From the usual variant" } });
    await usual.pushChangesTo(remote);
    await db.pullChangesFrom(remote);
    same((await db.getDocument(other.getId())).getData().title, "From the usual variant", "pulled");
    step("the other way");
    // Haven's own way to a list.
    const target = { mode: "local", access };
    const list = await s.listDocumentsForTargetDbWithLiveBag(target, ada, session, "main").catch((e) => `failed: ${e.message}`);
    done.push(JSON.stringify(list).slice(0, 400)); step("list");
    return { done };
  } catch (e) { return { done, error: String(e?.stack ?? e) }; }
}
