// Every call of the directory that the core answers, before and after changes, next to the usual variant's answer.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), done = [], failed = [], times = [];
  const c = () => globalThis.mindoodbCompared;
  // Differences that are meant to be: another order, the time an administrator begins as long as no server has said it, and
  // that the usual variant still names the person of a revoked device until the page is loaded again.
  const accepted = new Set(), gone = [], real = () => c().differences.filter(({ name, args, core, usual }) => {
    if (name === "getGroups") return JSON.stringify([...core].sort()) !== JSON.stringify([...usual].sort());
    if (name === "listAdminKeys") { const cut = (a) => JSON.stringify(a.map(({ validFrom, revisionTime, ...x }) => x)); return cut(core) !== cut(usual); }
    if (/GuestTicket|GuestAdmission/.test(name)) { const cut = (v) => JSON.stringify(Array.isArray(v) ? v.toSorted((a, b) => (a.docId < b.docId ? -1 : 1)) : v, (k, x) => (["createdAtTrusted", "validSince"].includes(k) ? undefined : x)); return cut(core) !== cut(usual); }
    // The core also says why somebody may read. What no server has seen yet is at about now, for each variant in its own way.
    if (name === "evaluateDbAccessModeForSigningKey") { const cut = ({ reason, ...x }) => JSON.stringify(x); return cut(core) !== cut(usual); }
    if (/^getDirectoryState/.test(name)) { const cut = (all) => JSON.stringify(all, (k, x) => (["at", "validFrom", "revisionTime"].includes(k) && !accepted.has(x) ? "pending" : x)); return cut(core) !== cut(usual); }
    return !(name === "getUserBySigningPublicKey" && core === null && gone.includes(args[0]));
  });
  try {
    const open = async (user, pass, bag) => {
      const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(user, pass);
      return { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(user, wrappingKey, bag) };
    };
    const [ada, boss, eva, ben, fay] = await Promise.all([["cn=ada/o=test", "ada-pass"], ["cn=admin/o=test", "boss-pass"], ["cn=eva/ou=lab/o=test", "p"], ["cn=ben/o=test", "p"], ["cn=fay/o=test", "p"]].map((x) => s.createUserIdentity(...x)));
    const session = await open(ada, "ada-pass"), connection = { id: "c", name: "c", serverUrl: server, identityId: "ada" };
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection, systemAdminIdentity: admin, systemAdminPassword: password, tenantId: `t${crypto.randomUUID().slice(0, 8)}`,
      tenantAdminIdentity: boss, tenantAdminPassword: "boss-pass", firstUserIdentity: ada, callerSession: session,
    });
    const { tenant } = await s.restoreTenantAccessWithLiveBag({ access, identity: ada, ...session });
    const dir = await tenant.openDirectory(), key = [boss.userSigningKeyPair.privateKey, "boss-pass"];
    if (!c()) throw new Error("not the core"); c().on = true;
    const pub = (u) => ({ username: u.username, userSigningPublicKey: u.userSigningKeyPair.publicKey, userEncryptionPublicKey: u.userEncryptionKeyPair.publicKey });
    const people = [ada, boss, eva, ben].map((u) => u.username), signing = (u) => u.userSigningKeyPair.publicKey;
    const attempt = async (what, f) => { try { return await f(); } catch (e) { failed.push(`${what}: ${String(e?.message ?? e).slice(0, 300)}`); } };
    // Most changes get a time of the server, the last ones stay without.
    const publish = async () => {
      const db = await tenant.openDB("directory"), remote = await tenant.connectToServer(server, "directory");
      await db.pushChangesTo(remote); await db.pullChangesFrom(remote);
      const store = db.getStore();
      for (const id of await store.getAllIds()) { const at = (await store.getEntryMetadata(id)).receivedAt; if (at) accepted.add(at); }
    };
    const look = async (when, isPublished = true) => {
      if (isPublished) await attempt("publish", publish);
      const before = real().length;
      const each = (names, name, ...rest) => Promise.all(names.map((n) => attempt(name, () => dir[name](n, ...rest))));
      for (const n of ["getUserGrantOverview", "getUserSigningKeyUniverse", "getUserEncryptionPublicKeys", "getUsernameHash", "getUsernameHashCandidates", "getUserNamesList", "getManagedKeyIds", "getAppDistributionsForCurrentUser", "getSyncSetupForCurrentUser", "findGrantAccessDocuments"]) await each(people, n);
      for (const n of ["getUserBySigningPublicKey", "validatePublicSigningKey"]) await each([ada, boss, eva, ben].map(signing), n);
      await each([ada, boss, eva].map(signing), "isAdminAt", Date.now());
      for (const n of ["listDiscoverySigningKeys", "getGroups", "listGroupMailAddresses", "listTeamMailboxes", "listRules", "isAccessControlActive", "canUseLlm", "canUseVoice", "getLlmEndpointPolicy", "getMediaGatewayPolicy", "getEventGatewayPolicy", "getRequireMetadataSignatureSince", "listAdminKeys", "listKeyDistributions", "listAppDistributions", "listSyncSetupPolicies", "listDocHistoryPurges", "getRequestedDocHistoryPurges", "listKnownDBIds"]) await attempt(n, () => dir[n]());
      for (const n of ["getGroupMembers", "getGroupMailAddress"]) await each(["Lab", "All", "none"], n);
      for (const db of ["main", "crm"]) {
        await each([db], "getReadScope"); await each([db], "getEffectiveDefaultCreateKeyId");
        await attempt("listRules", () => dir.listRules({ type: "doc_change", dbid: db }));
        for (const op of ["doc_create", "doc_change", "doc_delete", "doc_undelete", "doc_read", "doc_snapshot"]) {
          await attempt("canDo", () => dir.canDo(op, db)); await attempt("canDo", () => dir.canDo(op, db, { form: "Task", status: "open" }));
          for (const p of people) await attempt("wasAllowedAt", () => dir.wasAllowedAt(op, p, db, Date.now(), { form: "Task", status: "open" }));
        }
      }
      await each(["default", "$publicinfos", "team"], "getKeyVersionManifest");
      for (const n of ["getDirectoryStateHead", "getTenantSettings", "getDatabaseCreationPolicy", "listDeviceCertificates"]) await attempt(n, () => dir[n]());
      times.push(Date.now()); await each(times, "getDirectoryStateAt");
      await each(["main", "crm", "none"], "getDBSettings"); await each(["main", "crm", "directory", "none"], "isDatabaseAllowed"); await each(["none"], "isDatabaseAllowed", { signingKey: signing(boss) });
      await each(people, "isUserRevoked");
      for (const p of people) await attempt("listCertifiedDevices", async () => dir.listCertifiedDevices(await dir.getUsernameHash(p)));
      for (const u of [ada, boss, eva, ben]) for (const dbid of ["main", "crm", "directory", "joinrequests"]) {
        await attempt("mode", () => dir.evaluateDbAccessModeForSigningKey({ dbid, signingKey: signing(u) }));
        for (const op of ["doc_create", "doc_change", "doc_delete", "doc_read", "doc_deposit"]) for (const trustedTime of [Date.now(), Number.MAX_SAFE_INTEGER, times[0]]) await attempt("evaluate", () => dir.evaluateAccessForSigningKey({ op, dbid, signingKey: signing(u), trustedTime, isAuthor: dbid === "crm" }));
      }
      done.push(`${when}: ${real().length - before} differences`);
    };
    await look("at first");
    await attempt("registerUser", () => dir.registerUser(pub(eva), ...key, { email: "eva@example.org" }, "Eva's laptop"));
    await attempt("registerUser", () => dir.registerUser(pub(ben), ...key));
    await attempt("groups", async () => {
      await dir.addUsersToGroup("Lab", [eva.username, "*/ou=lab/o=test"], ...key); await dir.addUsersToGroup("All", ["Lab", ben.username], ...key);
      await dir.setGroupMailAddress("Lab", "lab@example.org", ...key);
    });
    await look("people and groups");
    await attempt("policies", async () => {
      await dir.setDefaultAccessPolicy({ denyDocDelete: true, denyDocCreate: false, llm: { denyUse: false, allowedEndpoints: ["https://llm.example.org"] } }, ...key);
      await dir.setDatabaseAccessPolicy("crm", { denyDocChange: true, defaultReadScope: "own" }, ...key);
    });
    await attempt("rules", async () => {
      await dir.createAccessRule({ ruleId: "r1", type: "doc_change", dbid: "crm", usernames: [ada.username], groups: ["Lab"], withfields: [{ key: "status", op: "equals", value: "open", when: "before" }], description: "Open ones" }, ...key);
      await dir.createAccessRule({ ruleId: "r2", type: "doc_delete", action: "allow", users_hashes: ["$author"] }, ...key);
      await dir.createAccessRule({ ruleId: "r3", type: "doc_create", dbid: "crm", action: "deny", usernames: [ben.username] }, ...key);
    });
    await attempt("settings", async () => {
      await dir.changeTenantSettings((d) => { d.getData().color = "red"; d.getData().list = [1, { a: 2 }]; }, ...key);
      await dir.changeDBSettings("crm", (d) => { d.getData().label = "Customers"; d.getData().form = "wrong"; }, ...key);
    });
    await look("rights", false);
    await attempt("settings again", async () => {
      await dir.changeTenantSettings((d) => { delete d.getData().color; d.getData().list.push(3); }, ...key);
      await dir.changeDBSettings("crm", (d) => { d.getData().label = "Clients"; }, ...key); await dir.changeDBSettings("main", () => {}, ...key);
      const now = (await dir.getTenantSettings()).getData(); if ("color" in now || now.list.length !== 3) throw new Error(JSON.stringify(now));
      await dir.setDefaultAccessPolicy({ denyDocDelete: true, databaseCreationPolicy: "directory-restricted", allowedDbIds: ["crm"] }, ...key);
    });
    await look("only some databases");
    await attempt("open again", () => dir.setDefaultAccessPolicy({ databaseCreationPolicy: "open", denyDocDelete: true }, ...key));
    await attempt("rule", () => dir.deleteRule("r3", ...key));
    await attempt("app", () => dir.publishAppDistribution({ v: 1, appId: "notes", version: "1", title: "Notes", appData: { url: "https://x.example" }, preparedByPublicKey: signing(ada), pushtoUsernames: [ada.username], pushtoGroups: ["All"], pullfromUsernames: [], pullfromGroups: ["Lab"] }, ...key));
    await attempt("sync setup", () => dir.publishSyncSetupPolicy({ v: 1, policyId: "p", mode: "permanent", title: "Main", comment: "for all", databaseIds: ["main", "crm"], preparedByPublicKey: signing(ada), pushtoUsernames: [], pushtoGroups: ["All"], pullfromUsernames: [], pullfromGroups: [] }, ...key));
    await attempt("purge", () => dir.publishDocHistoryPurge({ v: 1, requestId: "q", dbId: "main", docIds: ["a", "b"], reason: "old", preparedByPublicKey: signing(ada) }, ...key));
    await attempt("witness", () => dir.addTrustedWitness({ witnessPublicKey: signing(eva), serverUrl: "https://w.example" }, ...key));
    await attempt("administrator", () => dir.addAdminKey({ signingPublicKey: signing(ben), encryptionPublicKey: ben.userEncryptionKeyPair.publicKey, name: ben.username, label: "Ben" }, ...key));
    await look("apps, databases, purge and administrators");
    await attempt("validity", async () => {
      await dir.setAdminKeyValidity(signing(ben), { validUntil: Date.now() + 3600_000 }, ...key); await publish();
      await dir.setAdminKeyValidity(signing(ben), { validUntil: null }, ...key);
      await dir.registerUsers([{ userId: pub(fay), label: "Phone", userDetails: { email: "fay@example.org" } }], ...key);
      await dir.removeUserKeys(fay.username, [signing(fay)], [], ...key);
    });
    await look("several people", false);
    await attempt("grant", async () => {
      await dir.setKeyPairLabel(eva.username, signing(eva), "Tablet", ...key);
      await dir.updateUserGrant(eva.username, { details: { email: "e@example.org" }, wipeSigningKeys: [signing(eva)] }, ...key);
      await dir.revokeUser(ben.username, { requestDataWipe: true }, ...key); gone.push(signing(ben)); await dir.removeUsersFromGroup("All", ["Lab"], ...key);
      await dir.deleteAppDistribution("notes", ...key); await dir.deleteSyncSetupPolicy("p", ...key); await dir.deleteDocHistoryPurge("q", ...key);
    });
    await look("taken back");
    // Guests and databases of one person.
    await attempt("guests", async () => {
      await dir.setDefaultAccessPolicy({ guestTickets: "members", guestMeetings: "members", guestChats: "members" }, ...key);
      await dir.setGrantPersonalDatabaseRights(eva.username, { depositPrefixes: ["mmail_"], depositDatabases: { mcal_x: ["cinv_"] } }, ...key);
      await dir.setDeviceSelfGrant(eva.username, signing(ada), ...key);
      const [grant] = await dir.findGrantAccessDocuments(ada.username), box = `mmail_${grant.getId()}`, soon = Date.now() + 3600_000;
      const pin = { pin: "4711", pinKind: "generated", pinHint: "by phone" };
      const left = await dir.createGuestTicket({ mode: "deposit", dbId: box, displayName: "Shop", expiresAt: soon, maxDocs: 3, ...pin });
      const knock = await dir.createGuestTicket({ mode: "knock", dbId: "main", displayName: "Call", expiresAt: soon });
      if (!left.privateKeyPkcs8) throw new Error("no key in the link");
      const guest = await s.createUserIdentity("cn=guest", "p");
      const let_in = await dir.createGuestAdmission({ ticketId: knock.ticketId, guestSigningKey: signing(guest), guestEncryptionKey: guest.userEncryptionKeyPair.publicKey });
      const all = async () => {
        for (const o of [[], [{ dbId: "main" }]]) await dir.listGuestTickets(...o);
        for (const t of [left, knock]) { await dir.getGuestTicket(t.ticketId); await dir.getGuestTicketForSigningKey(t.publicKey); }
        await dir.listGuestAdmissions("main"); await dir.getGuestAdmission(let_in.admissionId); await dir.getGuestTicket("unknownunknown");
        for (const db of ["main", "crm", box, "mmail_other", "directory"]) { await dir.canReadDatabase(db); await dir.canDepositDatabase(db); }
        for (const p of people) await dir.getDeviceSelfGrant(p);
        await dir.getPersonalShares(grant.getId()); await dir.listPersonalSharesDelegatedTo(grant.getId()); await dir.getTeamShares("x");
        await dir.getTrustedWitnessKeysAt(Date.now());
      };
      await all();
      await dir.setGuestTicketPin(left.ticketId, "0815", { pinHint: "new" }); await dir.extendGuestAdmission(let_in.admissionId, soon + 1000); await all();
      await dir.revokeGuestTicket(left.ticketId); await dir.revokeGuestAdmission(let_in.admissionId); await dir.setDeviceSelfGrant(eva.username, null, ...key); await all();
    });
    // The usual variant only looks for receipts again once something else has changed.
    await attempt("last change", async () => { await publish(); await dir.addUsersToGroup("Lab", [ada.username], ...key); });
    await look("guests", false);
    // Both directories as databases, next to the usual ones with the same entries.
    let docs = 0;
    for (const id of ["directory", "userdirectory"]) await attempt(`${id} as a database`, async () => {
      const core = await tenant.openDB(id, { adminOnlyDb: id === "directory" }), usual = await Object.getPrototypeOf(tenant).openDB.call(c().behind.get(tenant), id, { adminOnlyDb: id === "directory" });
      if (!("dbId" in core) || "dbId" in usual) throw new Error("not two variants");
      await usual.syncStoreChanges();
      const both = [core, usual], pick = (d) => ({ id: d.getId(), data: d.getData(), deleted: d.isDeleted(), created: d.getCreatedAt(), last: d.getLastModified() });
      const compare = async (what, f) => { const [a, b] = await Promise.all(both.map((db) => f(db).catch((e) => `failed: ${e.message}`))), order = (x) => JSON.stringify(x, (_, v) => (v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).sort(([x], [y]) => (x < y ? -1 : 1))) : v)); if (order(a) !== order(b)) c().differences.push({ name: `${id}: ${what}`, args: [], core: a, usual: b }); return a; };
      const ids = await compare("ids", (db) => db.getAllDocumentIds().then((l) => l.sort())); await compare("deleted", (db) => db.getDeletedDocumentIds().then((l) => l.sort()));
      await compare("is", async (db) => [db.isReadOnly(), db.isTimeTravelMode(), db.getStore().getId()]);
      for (const d of ids) { docs++; await compare(d, async (db) => pick(await db.getDocument(d))); }
      await compare("feed", async (db) => { const out = []; for await (const { doc } of db.iterateChangesSince(null)) out.push(doc.getId()); return out.sort(); });
    });
    // What the app writes there itself is known to the rest at once.
    await attempt("written as a document", async () => {
      const db = await tenant.openDB("userdirectory"), before = (await (await tenant.openDB("directory")).getAllDocumentIds()).length;
      if (!before || (await dir.getDirectoryDB()) !== (await tenant.openDB("directory"))) throw new Error("two directories");
      if (!String(dir.setGrantPersonalDatabaseRights).includes("depositDatabases")) throw new Error("the app does not find the fields");
      const owner = await dir.resolveSignerToGrant(signing(ada), Date.now()); if (owner?.via !== "grant" || !owner.grant.active) throw new Error("no owner");
      if ((await s.findGrantAccessDocIdForSigningKey(dir, signing(ada))) !== (await dir.findGrantAccessDocuments(ada.username))[0].getId()) throw new Error("another grant");
      void db;
    });
    const calls = [...c().calls.values()].reduce((a, b) => a + b, 0), differences = real();
    // Only the values that differ, because the answers can be long.
    const short = (v) => (JSON.stringify(v) ?? "nothing").replace(/-----BEGIN PUBLIC KEY-----([^-]*)-----END PUBLIC KEY-----/g, (_, k) => `KEY${k.slice(-20)}`).slice(0, 300);
    const parts = (a, b, at = "") => a && b && typeof a === "object" && typeof b === "object" && Array.isArray(a) === Array.isArray(b)
      ? [...new Set([...Object.keys(a), ...Object.keys(b)])].flatMap((k) => parts(a[k], b[k], `${at}.${short(k)}`))
      : JSON.stringify(a) === JSON.stringify(b) ? [] : [`${at} core ${short(a)} | usual ${short(b)}`];
    const nodes = []; for (let n = await dir.getDirectoryStateHead(); n; n = n.prev) nodes.push(n.trustedTimeUpperBound);
    return { done, accepted: accepted.size, times: new Set(nodes).size, nodes: nodes.length, calls, docs, kinds: c().calls.size, failed, differences: differences.slice(0, 25).map((d) => [d.name, short(d.args), ...parts(d.core, d.usual).slice(0, 12)]), error: differences.length || failed.length ? `${differences.length} differences, ${failed.length} failed` : undefined };
  } catch (e) { return { done, failed, error: String(e?.stack ?? e) }; }
}
