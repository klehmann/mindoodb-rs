// Haven's views of apps over the core and over the usual variant: the same documents, the same steps, the same rows.
async ({ server, admin, password, sdk }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), v = await import("/src/features/apps/lib/viewNavigatorRuntime.ts");
  // `Spain` and `spain` are one category in SQLite, for the usual variant, too, but two in its memory.
  const done = [], different = [];
  let count = 0;
  const same = (what, core, usual) => {
    count++;
    const [a, b] = [JSON.stringify(core), JSON.stringify(usual)];
    if (a !== b && different.length < 80) different.push({ what, core: a?.slice(0, 700), usual: b?.slice(0, 700) });
  };
  try {
    const language = (await import(sdk)).createViewLanguage();
    const open = async (user, pass) => {
      const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(user, pass);
      return { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(user, wrappingKey) };
    };
    const ada = await s.createUserIdentity("cn=ada/o=test", "ada-pass"), boss = await s.createUserIdentity("cn=admin/o=test", "boss-pass");
    const session = await open(ada, "ada-pass"), connection = { id: "c", name: "c", serverUrl: server, identityId: "ada" };
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection, systemAdminIdentity: admin, systemAdminPassword: password, tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantLabel: "Test",
      tenantAdminIdentity: boss, tenantAdminPassword: "boss-pass", firstUserIdentity: ada, callerSession: session,
    });
    const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session });
    const names = ["main", "other"], cores = [], usuals = [], links = [];
    const values = (i) => ({
      form: i % 7 ? "Task" : "Note",
      title: `${["b", "A", "ä", "z", "10", "9", ""][i % 7]}${i}`,
      area: [["Spain", "Madrid"], "Spain\\Madrid", "Spain\\Barcelona", "Spain", "", null, 7, true, "France", ["x", "y\\z"], "Österreich", undefined][i % 12],
      state: i % 5 ? ["open", "done", 3, 2.5][i % 4] : undefined,
      hours: [1, 2.5, "3", null, undefined, -4, "no"][i % 7],
      when: new Date(1e12 + (i % 9) * 864e5).toISOString(),
      sub: { n: i % 3 },
    });
    const given = (i) => Object.fromEntries(Object.entries(values(i)).filter(([, x]) => x !== undefined));
    for (const [k, name] of names.entries()) {
      const core = await tenant.openDB(name), usual = await tenant.openDB(name, { ephemeral: true });
      if (!("dbId" in core) || "dbId" in usual) throw new Error("not two variants");
      for (let i = 0; i < (k ? 20 : 90); i++) await core.createDocument({ initialValues: given(i), ...(i % 4 ? {} : { idPrefix: "tsk" }) });
      const link = await tenant.connectToServer(server, name);
      await core.pushChangesTo(link); await usual.pullChangesFrom(link);
      cores.push(core); usuals.push(usual); links.push(link);
    }
    const field = (name) => ({ op: "field", path: name });
    const area = { name: "area", title: "Area", role: "category", sorting: "ascending" }, title = { name: "title", title: "Title", role: "sort" };
    const hours = { name: "hours", title: "Hours", role: "display", totalMode: "sum" }, state = { name: "state", title: "State", role: "category", sorting: "descending" };
    const x = language;
    const designs = {
      flat: { columns: [title] },
      down: { columns: [{ ...title, sorting: "descending" }, { name: "when", title: "When", role: "display" }] },
      areas: { columns: [area, title, hours] },
      two: { columns: [state, area, { name: "when", title: "When", role: "sort", sorting: "descending" }, title, { ...hours, totalMode: "average" }] },
      ...(x && {
        formulas: { columns: [{ name: "month", title: "Month", role: "category", sorting: "ascending", expression: x.datePart(x.field("when"), "day") }, { ...title, expression: x.upper(x.field("title")) }, { name: "n", title: "N", role: "display", expression: x.field("sub.n") }], filter: { mode: "expression", expression: x.eq(x.field("form"), x.string("Task")) } },
      }),
    };
    done.push(`formulas: ${!!x}`);
    const said = (e, nav) => e && {
      at: e.getPositionStr(), kind: e.isCategory(), from: e.origin, id: e.isDocument() ? e.docId : null, level: e.getLevel(), up: e.getParentPositionStr(),
      path: e.getCategoryPath(), value: e.getCategoryValue() ?? null, values: Object.fromEntries(Object.entries(e.getColumnValues()).filter(([, x]) => x !== undefined).sort()), totals: Object.entries(e.getTotalValues()).sort(),
      counts: [e.getChildCount(), e.getChildCategoryCount(), e.getChildDocumentCount(), e.getDescendantCount(), e.getDescendantCategoryCount(), e.getDescendantDocumentCount(), e.getSiblingCount(), e.getSiblingIndex()],
      open: e.isCategory() && nav.isExpanded(e), selected: nav.isSelected?.(e.origin, e.docId),
    };
    const both = async (what, navs, f) => {
      const [a, b] = await Promise.all(navs.map(async (nav) => { try { return await f(nav); } catch (e) { return `failed: ${e.message}`; } }));
      same(what, a, b);
      return a;
    };
    const list = async (of, nav) => { const all = []; for await (const e of of) all.push(said(e, nav)); return all; };
    const plain = (all, nav) => all.map((e) => said(e, nav));
    const walk = async (what, navs) => {
      let last = null;
      const step = async (name, ...args) => {
        await both(`${what} ${name} ${JSON.stringify(args)}`, navs, async (nav) => {
          const ok = await nav[name](...args), e = said(await nav.getCurrentEntry(), nav);
          // In which of its categories a document of a merged list is found first differs.
          return ok && e ? (what.includes("rootCategoryPaths") ? [e.from, e.id, e.values] : e) : null;
        });
        // If there is nothing, the core stays where it was. The usual variant is somewhere above it.
        const now = await Promise.all(navs.map(async (nav) => said(await nav.getCurrentEntry(), nav)?.at));
        if (now[0] === now[1]) last = now[0] ?? last;
        else if (isWhole) for (const nav of navs) last ? await nav.gotoPos(last) : await nav.gotoFirst();
        else for (const nav of navs) await nav.gotoFirst();
      };
      const isWhole = !what.includes("rootCategoryPath\"");
      await step("gotoFirst");
      for (let i = 0; i < 6; i++) await step("gotoNext");
      for (const go of ["gotoPrev", "gotoNextSibling", "gotoPrevSibling", "gotoParent", "gotoFirstChild", "gotoLastChild", "gotoParent", "gotoLast", "gotoNext", "gotoPrev", "gotoFirst", "gotoPrev"]) if (navs[0][go]) await step(go);
      // Below a category the usual variant counts from there, but its rows say where they are in all.
      if (!isWhole) { await navs[0].gotoLast(); const e = await navs[0].getCurrentEntry(); same(`${what} back to a row`, !e || (await navs[0].getPos(e.getPositionStr()))?.docId === e.docId, true); }
      else for (const place of ["2", "2.1", "1.2.1", "99", "1"]) {
        await step("gotoPos", place);
        await both(`${what} getPos ${place}`, navs, async (nav) => said(await nav.getPos(place), nav));
      }
      // Haven's own class for merged lists only goes step by step.
      if (what.includes("rootCategoryPaths")) return;
      await both(`${what} forward`, navs, (nav) => list(nav.entriesForward(), nav));
      await both(`${what} backward`, navs, (nav) => list(nav.entriesBackward(), nav));
    };
    const examine = async (what, views) => {
      const nav = (o, state) => Promise.all(views.map((view) => v.createBridgeNavigator(view, o, state)));
      const navs = await nav();
      await walk(`${what} closed`, navs);
      navs.forEach((n) => n.expandAll());
      await walk(`${what} open`, navs);
      const top = await Promise.all(navs.map((n) => n.childEntries(null)));
      same(`${what} top`, plain(top[0], navs[0]), plain(top[1], navs[1]));
      for (const i of [0, 1, 3, top[0].length - 1]) {
        if (!top[0][i]?.isCategory() || !top[1][i]?.isCategory()) continue;
        const at = new Map(navs.map((n, k) => [n, top[k][i]]));
        for (const [name, ...args] of [["childEntries", true], ["childDocuments"], ["childCategories", true], ["childDocumentsBetween", "A", "b5"], ["childCategoriesBetween", "Barcelona", "Madrid"],
          ["childDocumentsByKey", "b", false], ["childCategoriesByKey", "Mad", false], ["childCategoriesByKey", "Madrid", true]])
          await both(`${what} ${name} ${i} ${JSON.stringify(args)}`, navs, async (n) => plain(await n[name](at.get(n), ...args), n));
        navs.forEach((n) => n.collapse(at.get(n).origin, at.get(n).docId));
      }
      for (const [name, ...args] of [["childDocumentsBetween", "A", "b5"], ["childDocumentsBetween", null, "b"], ["childCategoriesBetween", "S", null], ["childCategoriesByKey", "Sp", false], ["childCategoriesByKey", "Spain", true], ["childDocumentsByKey", "b1", false, true]])
        await both(`${what} ${name} top ${JSON.stringify(args)}`, navs, async (n) => plain(await n[name](null, ...args), n));
      await both(`${what} some closed`, navs, (n) => list(n.entriesForward(), n));
      navs.forEach((n) => { n.collapseAll(); n.expandToLevel(1); });
      await both(`${what} to level`, navs, (n) => list(n.entriesForward(), n));
      navs.forEach((n) => { n.expandToLevel(0); n.expandAll(); });
      const docs = (await list(navs[1].entriesForward(), navs[1])).filter((e) => e.id);
      for (const e of [docs[0], docs[3], docs.at(-1)]) if (e) navs.forEach((n) => n.select(e.from, e.id, e === docs[3]));
      await both(`${what} selected`, navs, (n) => list(n.entriesForward("yes"), n));
      await both(`${what} selected backward`, navs, (n) => list(n.entriesBackward("yes"), n));
      await both(`${what} next selected`, navs, async (n) => [await n.gotoFirst(), await n.gotoNextSelected(), said(await n.getCurrentEntry(), n), await n.gotoPrevSelected(), said(await n.getCurrentEntry(), n)]);
      await both(`${what} marks`, navs, async (n) => [n.isSelectAllByDefault(), n.getSelectedOrDeselectedEntries().size, n.isExpandAllByDefault(), n.getExpandLevel()]);
      navs.forEach((n) => { n.selectAllEntries(); docs[1] && n.deselect(docs[1].from, docs[1].id); });
      await both(`${what} all but one`, navs, (n) => list(n.entriesForward("yes"), n));
      for (const [count, more] of [[5, { includeCurrent: true }], [7, {}], [3, { backwards: true }], [40, {}], [4, { backwards: true }]])
        await both(`${what} read ${count} ${JSON.stringify(more)}`, navs, async (n) => { if (more.includeCurrent) await n.gotoFirst(); return [plain(await n.readEntries({ count, ...more }), n), docs.length > 80 && said(await n.getCurrentEntry(), n)]; });
      const ids = docs.filter((_, i) => i % 5 === 0).reverse();
      await both(`${what} sorted`, navs, async (n) => (await n.getSortedDocIdsScoped(new Set(ids.map((e) => ({ origin: e.from, docId: e.id }))))).map((f) => { const g = docs.find((e) => e.id === f.docId); return `${g.at} ${f.origin}`; }));
      for (const path of [["Spain"], ["Spain", "Madrid"], ["nowhere"], ["open", "Spain"], [7], ["true"]])
        await both(`${what} find ${path}`, navs, async (n) => said(await n.findCategoryEntryByParts(path), n));
      for (const o of [{ includeCategories: false }, { includeDocuments: false }, { hideEmptyCategories: true }, { rootCategoryPath: ["Spain"] }, { rootCategoryPath: ["Spain", "nowhere"] }, { rootCategoryPath: ["nowhere"] }, { rootCategoryPath: ["open", "Spain"] }, { rootCategoryPaths: [["Spain"], ["France"], ["done"]] }]) {
        const some = await nav(o);
        some.forEach((n) => n.expandAll?.());
        await walk(`${what} ${JSON.stringify(o)}`, some);
        if (o.rootCategoryPaths && some[0].countDocuments) await both(`${what} merged count`, some, async (n) => [await n.countDocuments(), await n.getDocumentCountUpperBound()]);
      }
      return navs;
    };
    let kept;
    for (const [name, design] of Object.entries(designs)) for (const style of ["document_then_category", "category_then_document"]) for (const wide of [false, true]) {
      if (wide && style !== "document_then_category") continue;
      const what = `${name}${style[0] === "c" ? " categories first" : ""}${wide ? " two databases" : ""}`, at = performance.now();
      const make = async (dbs) => {
        const view = await v.buildDbBridgeView(design, dbs.slice(0, wide ? 2 : 1).map((db, i) => ({ origin: names[i], db })), { categorizationStyle: style, idPrefix: name === "down" ? "tsk" : undefined });
        await view.update(); view.getRoot();
        return view;
      };
      const views = [await make(cores), await make(usuals)];
      if (!views[0].isSqlBacked()) different.push({ what: `${what} is not in the core` });
      const navs = await examine(what, views);
      if (name === "areas" && !wide && style[0] === "d") kept = { views, navs };
      done.push(`${what}: ${Math.round(performance.now() - at)} ms`);
    }
    // Folders for documents, in a database of their own.
    const folders = { core: await tenant.openDB("folders"), usual: await tenant.openDB("folders", { ephemeral: true }), link: await tenant.connectToServer(server, "folders") };
    const cabinet = folders.core.filing("cabinet"), filed = async () => { await folders.core.pushChangesTo(folders.link); await folders.usual.pullChangesFrom(folders.link); };
    const box = await cabinet.createFolder({ name: "Box" }), bin = await cabinet.createFolder({ name: "Bin" }), all = await cores[0].getAllDocumentIds(), whole = (docId) => ({ docId, dbId: "main" });
    for (const [i, id] of all.slice(0, 12).entries()) await cabinet.add(whole(id), i % 3 ? [box.folderId] : [box.folderId, bin.folderId]);
    await filed();
    for (const [name, design] of Object.entries({ filed: { columns: [{ name: "folder", title: "Folder", role: "category", sorting: "ascending", expression: x.folders("cabinet") }, title] }, "in a folder": { columns: [title, hours], filter: { mode: "expression", expression: x.inFolder("cabinet", box.folderId) } } })) {
      const told = [0, 0], views = [];
      for (const [i, dbs] of [cores, usuals].entries()) {
        const view = await v.buildDbBridgeView(design, dbs.map((db, k) => ({ origin: names[k], db })), { categorizationStyle: "document_then_category", filingStores: [{ name: "cabinet", store: "cabinet", db: i ? folders.usual : folders.core }] });
        await view.update(); view.getRoot(); view.onDidUpdate(() => told[i]++); view.bindTo(dbs[0]);
        views.push(view);
      }
      if (!views[0].isSqlBacked()) different.push({ what: `${name} is not in the core` });
      const rows = async (what) => { const navs = await Promise.all(views.map((view) => v.createBridgeNavigator(view))); navs.forEach((n) => n.expandAll()); const found = await both(`${name} ${what}`, navs, (n) => list(n.entriesForward(), n)); done.push(`${name} ${what}: ${found.length}`); return navs; };
      await rows("first");
      await cabinet.move(whole(all[1]), { from: box.folderId, to: bin.folderId }); await cabinet.add(whole(all[20]), [box.folderId]); await cabinet.remove(whole(all[2]));
      await filed();
      // Nobody asks the view, it notices.
      const until = performance.now() + 5000;
      while (told.includes(0) && performance.now() < until) await new Promise((ok) => setTimeout(ok, 50));
      if (told.includes(0)) different.push({ what: `${name}: nobody was told ${told}` });
      await Promise.all(views.map((view) => view.update()));
      await examine(`${name} moved`, views);
      await cabinet.add(whole(all[2]), [box.folderId]); await cabinet.move(whole(all[1]), { from: bin.folderId, to: box.folderId }); await cabinet.remove(whole(all[20])); await filed();
    }
    // Changes arrive while somebody looks.
    const told = [0, 0], { views, navs } = kept;
    const ends = views.map((view, i) => [view.onDidUpdate(() => told[i]++), view.bindTo([cores, usuals][i][0])]);
    navs.forEach((n) => { n.expandAll(); n.deselectAllEntries(); });
    await both("before", navs, async (n) => [await n.gotoPos("3"), said(await n.getCurrentEntry(), n)]);
    const doc = await cores[0].createDocument({ initialValues: { title: "a new one", area: "Aaa", hours: 5 } });
    const [first] = await cores[0].getAllDocumentIds();
    await cores[0].deleteDocument(first);
    await cores[0].changeDoc(doc, (d) => { d.getData().hours = 6; });
    await cores[0].pushChangesTo(links[0]); await usuals[0].pullChangesFrom(links[0]);
    await Promise.all(views.map((view) => view.update()));
    await both("after", navs, async (n) => said(await n.getCurrentEntry(), n));
    await walk("after", navs);
    if (!told[0] || !told[1]) different.push({ what: `told ${told}` });
    ends.flat().forEach((end) => end());
    return { done, count, different: different.length, some: different };
  } catch (e) { return { done, count, some: different, error: String(e?.stack ?? e) }; }
}
