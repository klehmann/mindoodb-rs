// Haven's own views, whose formulas and rules it computes itself. The result must be the same with the usual variant: `HAVEN` can be such a page.
async ({ server, admin, password, sdk, count = 3000 }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), v = await import("/src/lib/mindoodb/virtualViews.ts"), took = {}, failed = [], out = {};
  const timed = async (what, f) => { const at = performance.now(), r = await f(); took[what] = Math.round(performance.now() - at); return r; };
  const hash = async (x) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(JSON.stringify(x))))].slice(0, 6).map((b) => b.toString(16).padStart(2, "0")).join("");
  try {
    const x = (await import(sdk)).createViewLanguage();
    // Without a key Haven stores nothing.
    const h = await import("/src/shared/storage/havenStorage.ts"), c = await import("/src/lib/mindoodb/localCacheEncryption.ts"), secret = "ab".repeat(32), me = crypto.randomUUID();
    const { key, sqlKey, stable } = await c.deriveLocalCacheKey(secret, me);
    localStorage.setItem(h.HAVEN_LOCAL_STORAGE_KEYS.activeIdentity, me); c.rememberLocalCacheKey(me, key, { sqlKey, stable });
    const made = [], [ada, boss] = await Promise.all(["cn=ada/o=test", "cn=admin/o=test"].map((n) => s.createUserIdentity(n, "p")));
    const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(ada, "p"), session = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ada, wrappingKey) };
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({ connection: { id: "c", name: "c", serverUrl: server, identityId: "ada" }, systemAdminIdentity: admin, systemAdminPassword: password, tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantLabel: "Test", tenantAdminIdentity: boss, tenantAdminPassword: "p", firstUserIdentity: ada, callerSession: session });
    const replica = { ...access, id: "r", identityId: "ada", appIdentity: ada, trackedDatabases: ["main", "other"], adminSigningPublicKey: access.adminSigningPublicKey ?? boss.userSigningKeyPair.publicKey, adminEncryptionPublicKey: access.adminEncryptionPublicKey ?? boss.userEncryptionKeyPair.publicKey };
    const { tenant } = await s.restoreTenantWithLiveBag(replica, session), dbs = await Promise.all(["main", "other"].map((n) => tenant.openDB(n)));
    out.isCore = "dbId" in dbs[0];
    await timed("documents", async () => {
      for (const [k, db] of dbs.entries()) for (let i = 0; i < (k ? 50 : count); i += 50) await Promise.all(Array.from({ length: 50 }, (_, j) => i + j).map(async (n) => { const d = await db.createDocument({ initialValues: { form: n % 6 ? "Task" : "Note", title: `${"bAäz1"[n % 5]} ${n}`, area: ["Spain", "France", "", "Italy"][n % 4], hours: n % 9, text: n % 3 ? "some common words ".repeat(20) : "zebra crossing", sub: { n: n % 7 } } }); if (!k) made[n] = d.getId(); }));
    });
    const column = (name, role, expression, more) => ({ ...v.createDefaultColumn(role), id: name, title: name, name, expression, ...more }), field = (f) => ({ mode: "field", field: f }), formula = (e) => ({ mode: "formula", expression: e });
    const make = (id, sources, more) => ({ id: `${id}-${access.tenantId}`, name: id, description: "", categorizationStyle: "document_then_category", previewMode: "table", filter: { mode: "rules", match: "all", rules: [] }, createdAt: "", updatedAt: "", sources: sources.map((n) => v.createVirtualViewSourceDefinition(replica, n, "localReplica", true)), columns: [column("area", "category", field("area")), column("title", "sort", field("title")), column("hours", "total", field("hours"))], ...more });
    const designs = {
      fields: make("fields", ["main"]),
      rules: make("rules", ["main", "other"], { filter: { mode: "rules", match: "all", rules: [{ id: "1", field: "form", operator: "eq", value: "Task" }, { id: "2", field: "hours", operator: "gte", value: "4" }] } }),
      formulas: make("formulas", ["main"], { filter: { mode: "formula", expression: x.gt(x.field("sub.n"), x.number(2)) }, columns: [column("first", "category", formula(x.upper(x.field("form")))), column("title", "sort", formula(x.lower(x.field("title"))), { sorting: "descending" })] }),
    };
    const session2 = () => session, rows = async (view) => { const all = []; for await (const r of v.loadExpandedRows(view)) all.push([r.type, r.level, r.type === "document" ? null : r.categoryValue, r.position, r.values, r.totals, r.descendantDocumentCount]); return all; };
    const kept = {};
    for (const [name, design] of Object.entries(designs)) {
      const runtime = (kept[name] = await v.createVirtualViewRuntime(design, [replica], session2)), all = [];
      await timed(`${name} built`, () => v.runVirtualViewUpdate(runtime));
      await timed(`${name} read`, async () => all.push(...(await rows(runtime.view))));
      out[name] = [runtime.storageKind, all.length, await hash(all), all.slice(0, 3)];
      await timed(`${name} nothing new`, () => v.runVirtualViewUpdate(runtime));
    }
    await dbs[0].changeDoc(await dbs[0].getDocument(made[7]), (d) => { d.getData().title = "changed"; }); await dbs[0].deleteDocument(made[8]); await dbs[0].createDocument({ initialValues: { form: "Task", title: "new", area: "Peru", hours: 5, sub: { n: 5 } } });
    for (const [name, design] of Object.entries(designs)) {
      await timed(`${name} three changes`, () => v.runVirtualViewUpdate(kept[name]));
      const now = await rows(kept[name].view); out[`${name} changed`] = [now.length, await hash(now)];
      await v.disposeVirtualViewRuntime(kept[name]);
      const again = await v.createVirtualViewRuntime(design, [replica], session2), then = await rows(again.view);
      if (JSON.stringify(then) !== JSON.stringify(now)) failed.push(`${name}: not the same after opening it again, ${then.length} of ${now.length}`);
      await v.disposeVirtualViewRuntime(again);
    }
    return { out, took, failed, ...(failed.length && { error: `${failed.length} failed` }) };
  } catch (e) { return { out, took, failed, error: String(e?.stack ?? e) }; }
}
