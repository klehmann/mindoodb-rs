// Two people's devices that sync without a server, by Haven's own functions for that. The connection is one within the page.
async ({ server, admin, password, ticket, relay, direct }) => {
  const [s, iroh, usual] = await Promise.all([import("/src/lib/mindoodb/session.ts"), import("/src/lib/mindoodb/irohPeerListener.ts"), import("/src/lib/mindoodb/irohLoader.ts")]);
  const done = {}, failed = [], check = (what, is) => { if (!is) failed.push(what); };
  const attempt = async (what, f) => { try { return await f(); } catch (e) { failed.push(`${what}: ${String(e?.stack ?? e).slice(0, 500)}`); } };
  try {
    // Where the dev server has the package.
    const text = await (await fetch("/src/lib/mindoodb/irohPeerListener.ts")).text(), at = text.match(/["']([^"'\s]*mindoodb_iroh[^"'\s]*)["']/)?.[1];
    const m = await import(at), createLoopbackIrohPair = m.createLoopbackIrohPair ?? m.default.createLoopbackIrohPair;
    const [adaDevice, benDevice] = ["a".repeat(64), "b".repeat(64)], pair = createLoopbackIrohPair({ endpointIdA: benDevice, endpointIdB: adaDevice });
    window.MindooNativeShell = { ...window.MindooNativeShell, createIrohStreamIO: () => ({ ...pair.a, connect: (t, p) => pair.a.connect(t, p), listen: () => pair.b.listen(), endpointId: adaDevice }) };
    await usual.ensureHavenIrohStreamIO();
    const ids = Object.fromEntries(await Promise.all(["ada", "boss", "ben"].map(async (k) => [k, await s.createUserIdentity(`cn=${k}/o=test`, "p")])));
    for (const k of ["ada", "ben"]) await s.ensureUserKeyPairOnIdentity(ids[k], "p");
    const sessions = {}, tenants = {}, accesses = {};
    const open = async (who) => {
      const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(ids[who], "p");
      return (sessions[who] = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ids[who], wrappingKey) });
    };
    const made = await s.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: "ada" }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: ids.boss, tenantAdminPassword: "p", firstUserIdentity: ids.ada, callerSession: await open("ada"),
    });
    const restore = async (who) => (tenants[who] = (await s.restoreTenantAccessWithLiveBag({ access: accesses[who], identity: ids[who], ...sessions[who] })).tenant);
    accesses.ada = made.tenantAccess; await restore("ada");
    const online = async (...who) => { for (const w of who) for (const id of ["directory", "userdirectory"]) { const db = await tenants[w].openDB(id), r = await tenants[w].connectToServer(server, id); await db.pushChangesTo(r); await db.pullChangesFrom(r); } };
    const key = [ids.boss.userSigningKeyPair.privateKey, "p"];
    const uri = await tenants.ada.approveJoinRequest(s.createJoinRequestUri(ids.ben, "Phone"), { adminSigningKey: key[0], adminPassword: "p", serverUrl: server, format: "uri" });
    await online("ada"); await open("ben");
    accesses.ben = (await s.joinTenantLocallyWithLiveBag({ joinResponseUri: uri, identity: ids.ben, identityId: "ben", session: sessions.ben })).tenantAccess;
    await restore("ben"); await online("ben"); await tenants.ben.reconcileUserKeys(); await tenants.ben.reconcileKeyDistributionsForCurrentUser(); await online("ben", "ada");

    // Nothing from here on goes over the server.
    const calls = [], scope = () => iroh.createPeerListenerScope({ tenantId: accesses.ada.tenantId, tenant: tenants.ada, trackedDatabaseIds: ["directory", "userdirectory", "notes"], allowedEndpointIds: [benDevice] });
    const listener = await iroh.startIrohPeerListener([scope()], { onActivity: (a) => calls.push(a) });
    const connection = { id: "p", name: "Ada", kind: "iroh-peer", serverUrl: `iroh:${adaDevice}`, peerEndpointId: adaDevice, identityId: "ben" };
    const sync = (dbId) => s.syncDatabaseTargetToConnectionWithLiveBag({ target: { mode: "local", access: accesses.ben }, identity: ids.ben, ...sessions.ben, connection, dbId });
    const [ada, ben] = [await tenants.ada.openDB("notes"), await tenants.ben.openDB("notes")];
    done.core = [ada.constructor.name, ben.constructor.name];
    const write = async (db, n, name) => { for (let i = 0; i < n; i++) { const doc = await db.createDocument(); await db.changeDoc(doc, (d) => { d.getData().title = `${name} ${i}`; }); } };
    const titles = async (db) => (await Promise.all((await db.getAllDocumentIds()).map((id) => db.getDocument(id)))).map((d) => d.getData().title).sort();
    await write(ada, 60, "Ada"); await write(ben, 40, "Ben");
    const file = Uint8Array.from({ length: 300_000 }, (_, i) => (i * 31 + (i >> 8)) & 255), withFile = await ben.createDocument();
    await ben.changeDoc(withFile, async (d) => { d.getData().title = "File"; await d.addAttachment(file, "a.bin", "application/octet-stream"); });
    await attempt("first sync", async () => {
      const at = performance.now(), r = await sync("notes"); done.first = [r.push.transferredEntries, r.pull.transferredEntries, r.push.rejectedEntries?.length ?? 0, `${Math.round(performance.now() - at)} ms`, r.push.errorMessage, r.pull.errorMessage].filter((x) => x !== undefined);
      const [a, b] = [await titles(ada), await titles(ben)]; check(`both have all: ${a.length} ${b.length}`, a.length === 101 && JSON.stringify(a) === JSON.stringify(b));
      const there = await ada.getDocument(withFile.getId()), att = there.getAttachments()[0], got = await there.getAttachment(att.attachmentId);
      check("the file is whole", got.length === file.length && got.every((x, i) => x === file[i]));
    });
    await attempt("nothing new", async () => { const r = await sync("notes"); done.again = [r.push.transferredEntries, r.pull.transferredEntries]; check("nothing twice", !r.push.transferredEntries && !r.pull.transferredEntries); });
    // What the device must refuse.
    const store = async () => (await (await import("/src/lib/mindoodb/irohPeerSync.ts")).createIrohPeerStores({ connection, tenantId: accesses.ada.tenantId, dbId: "notes" })).docs;
    const change = async () => { await write(ben, 1, "Late"); const all = new Set(await ada.getStore().getAllIds()); return ben.getStore().getEntries((await ben.getStore().getAllIds()).filter((id) => !all.has(id))); };
    const refuses = async (what, entries, words) => { const before = (await ada.getStore().getAllIds()).length; let said = "nothing"; try { await (await store()).putEntries(entries); } catch (e) { said = String(e.message); } check(`${what}: ${said}`, words.test(said) && (await ada.getStore().getAllIds()).length === before); };
    await attempt("forged", async () => {
      const [entry, ...rest] = await change(), bytes = entry.encryptedData.slice(); bytes[20] ^= 1;
      await refuses("other content", [{ ...entry, encryptedData: bytes }, ...rest], /failed verification/);
      await refuses("another time", [{ ...entry, createdAt: entry.createdAt + 1 }, ...rest], /failed verification/);
      const stranger = await s.createUserIdentity("cn=eve/o=test", "p");
      await refuses("a stranger", [{ ...entry, createdByPublicKey: stranger.userSigningKeyPair.publicKey }], /failed verification/);
    });
    await attempt("rules", async () => {
      const entries = await change();
      const d = await tenants.ada.openDirectory(); await d.setDefaultAccessPolicy({ disableAllAccessChecksAndPolicies: false, denyDocDelete: true }, ...key); await d.setDatabaseAccessPolicy("notes", { denyDocCreate: true, denyDocChange: true, denyDocDelete: true }, ...key);
      listener.update([scope()]);
      if (entries.length) await refuses("against the rules", entries, /denied by Tier 1/);
    });
    await attempt("purged", async () => {
      const d = await tenants.ada.openDirectory(); await d.setDatabaseAccessPolicy("notes", { denyDocCreate: false, denyDocChange: false }, ...key);
      const signing = ids.ada.userSigningKeyPair.publicKey, entries = await change(), doc = entries.find((e) => e.entryType === "doc_create").docId;
      await d.publishDocHistoryPurge({ v: 1, requestId: "q", dbId: "notes", docIds: [doc], reason: "old", preparedByPublicKey: signing }, ...key); listener.update([scope()]);
      const r = await (await store()).putEntries(entries); done.purged = r.rejected.map((x) => x.rejectionClass);
      const all = new Set(await ada.getStore().getAllIds()); check("only the others came", entries.every((e) => all.has(e.id) === (e.docId !== doc)));
    });
    await attempt("another tenant", async () => {
      const io = await import("/src/lib/mindoodb/irohPeerSync.ts"), no = await io.createIrohPeerStores({ connection, tenantId: "other", dbId: "notes" });
      check("not served", await no.docs.getStoreHead().then(() => false, (e) => /No such replica/.test(e.message)));
      check("reachable", await io.probePeerAvailability(adaDevice, { tenantId: accesses.ada.tenantId }));
    });
    // Both have the original stores of this page for the directory, so nothing is left to send.
    await attempt("directory", async () => { const r = await sync("directory"); done.directory = [r.push.transferredEntries, r.pull.transferredEntries]; check("the policy came", await (await tenants.ben.openDirectory()).isAccessControlActive()); });
    // Signed in with other keys than those of the tenant, here the same ones.
    const as = (who) => ({ username: ids[who].username, signingPublicKey: ids[who].userSigningKeyPair.publicKey, signingKey: sessions[who].signingKey, encryptionKey: sessions[who].encryptionKey });
    const receipts = async () => (await ada.getStore().findNewEntries([])).filter((e) => e.createdByPublicKey === ids.ada.userSigningKeyPair.publicKey).every((e) => e.receivedAt && e.receivedDateSignature instanceof Uint8Array);
    const through = async (name, o) => {
      const via = (who) => tenants[who].connectToServer(o.url ?? server, "notes", "docs", o(who));
      await write(ada, 5, name); const r = await ada.pushChangesTo(await via("ada")); done[name] = [r.transferredEntries, r.rejectedEntries.length];
      check(`${name}: all have receipts`, await receipts());
      const got = await ben.pullChangesFrom(await via("ben")); check(`${name}: they arrive`, got.transferredEntries >= 5 && (await titles(ben)).filter((t) => t.startsWith(name)).length === 5);
    };
    await online("ada");
    await attempt("as somebody", () => through("As", (who) => ({ authAs: as(who) })));
    await attempt("as an administrator", async () => {
      const { userSigningKeyPair: pair } = ids.boss, bossKeys = await s.decryptIdentityCryptoKeys(ids.boss, "p"), boss = { signingPublicKey: pair.publicKey, signingKey: bossKeys.signingKey, encryptionKey: bossKeys.encryptionKey };
      await (await tenants.ada.openDirectory()).setDatabaseAccessPolicy("other", { denyDocDelete: true }, ...key);
      const directory = await tenants.ada.openDB("directory"), remote = await tenants.ada.connectToServer(server, "directory", "docs", { authAs: boss });
      const r = await directory.pushChangesTo(remote); done.admin = [r.transferredEntries, r.rejectedEntries]; check("the server took them from the administrator", r.transferredEntries > 0 && !r.rejectedEntries.length);
      const stranger = await s.createUserIdentity("cn=eve/o=test", "p"), keys = await s.decryptIdentityCryptoKeys(stranger, "p");
      const no = await tenants.ada.connectToServer(server, "notes", "docs", { authAs: { signingPublicKey: stranger.userSigningKeyPair.publicKey, signingKey: keys.signingKey, encryptionKey: keys.encryptionKey } });
      const said = await ada.pullChangesFrom(no).then(() => "nothing", (e) => String(e.message)); done.stranger = said; check(`a stranger: ${said}`, said !== "nothing");
      const override = await tenants.ada.connectToServer(server, "directory"); override.setSyncAuthOverride({ username: ids.boss.username, signingKey: bossKeys.signingKey, signingPublicKey: pair.publicKey });
      const o = await directory.pushChangesTo(override).then((r) => r.transferredEntries, (e) => String(e.message)); done.override = o; override.clearSyncAuthOverride();
      check("the person again", (await directory.pullChangesFrom(override)).cancelled !== true);
    });
    await attempt("refused by the server", async () => {
      // Ben may not write any more, and this device does not know yet.
      const d = await tenants.ada.openDirectory(); await write(ben, 1, "Too late"); await d.setDatabaseAccessPolicy("notes", { denyDocCreate: true, denyDocChange: true }, ...key); await online("ada");
      const r = await ben.pushChangesTo(await tenants.ben.connectToServer(server, "notes")); done.refused = r.rejectedEntries;
      check("each with its reason", r.rejectedEntries.some((e) => e.rejectionClass === "policy") && r.rejectedEntries.every((e) => e.id && e.reason && /^(policy|purged)$/.test(e.rejectionClass)));
      await d.setDatabaseAccessPolicy("notes", { denyDocCreate: false, denyDocChange: false }, ...key); await online("ada", "ben");
    });
    if (ticket) await attempt("with a ticket", async () => {
      const { Direct } = await import(direct), endpoint = await Direct.start(crypto.getRandomValues(new Uint8Array(32)), relay), asked = [];
      const io = { connect: async (t) => { let answer; return { send: async (f) => { asked.push(JSON.parse(new TextDecoder().decode(f)).method); answer = endpoint.ask([`iroh:${t}`, f]); answer.catch(() => {}); }, recv: () => answer, close: async () => {} }; } };
      const o = (who) => ({ irohTicket: ticket, irohStreamIO: io, ...(who === "ben" && { authAs: as(who) }) }); o.url = "iroh:" + "0".repeat(64);
      const at = performance.now(); await through("Ticket", o); done.iroh = [asked.length, `${Math.round(performance.now() - at)} ms`]; done.irohMethods = [...new Set(asked)].sort();
      await endpoint.close();
    });
    listener.stop();
    done.methods = [...new Set(calls.map((c) => c.method))].sort(); done.calls = calls.length; done.refusals = calls.filter((c) => c.errorMessage).length;
    return { done, failed, error: failed.length ? `${failed.length} failed` : undefined };
  } catch (e) { return { done, failed, error: String(e?.stack ?? e) }; }
}
