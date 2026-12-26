// Every call of the directory that the core answers, before and after changes, next to the usual variant's answer.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), done = [], failed = [];
  const c = () => globalThis.mindoodbCompared;
  // Differences that are meant to be: another order, the time an administrator begins as long as no server has said it, and
  // that the usual variant still names the person of a revoked device until the page is loaded again.
  const gone = [], real = () => c().differences.filter(({ name, args, core, usual }) => {
    if (name === "getGroups") return JSON.stringify([...core].sort()) !== JSON.stringify([...usual].sort());
    if (name === "listAdminKeys") { const cut = (a) => JSON.stringify(a.map(({ validFrom, revisionTime, ...x }) => x)); return cut(core) !== cut(usual); }
    if (/GuestTicket|GuestAdmission/.test(name)) { const cut = (v) => JSON.stringify(Array.isArray(v) ? v.toSorted((a, b) => (a.docId < b.docId ? -1 : 1)) : v, (k, x) => (["createdAtTrusted", "validSince"].includes(k) ? undefined : x)); return cut(core) !== cut(usual); }
    return !(name === "getUserBySigningPublicKey" && core === null && gone.includes(args[0]));
  });
  try {
    const open = async (user, pass, bag) => {
      const { wrappingKey, ...keys } = await s.decryptIdentityCryptoKeys(user, pass);
      return { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(user, wrappingKey, bag) };
    };
    const [ada, boss, eva, ben] = await Promise.all([["cn=ada/o=test", "ada-pass"], ["cn=admin/o=test", "boss-pass"], ["cn=eva/ou=lab/o=test", "p"], ["cn=ben/o=test", "p"]].map((x) => s.createUserIdentity(...x)));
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
    const look = async (when) => {
      const before = real().length;
      const each = (names, name, ...rest) => Promise.all(names.map((n) => attempt(name, () => dir[name](n, ...rest))));
      for (const n of ["getUserGrantOverview", "getUserSigningKeyUniverse", "getUserEncryptionPublicKeys", "getUsernameHash", "getUsernameHashCandidates", "getUserNamesList", "getManagedKeyIds", "getAppDistributionsForCurrentUser", "getSyncSetupForCurrentUser"]) await each(people, n);
      for (const n of ["getUserBySigningPublicKey", "validatePublicSigningKey"]) await each([ada, boss, eva, ben].map(signing), n);
      await each([ada, boss, eva].map(signing), "isAdminAt", Date.now());
      for (const n of ["listDiscoverySigningKeys", "getGroups", "listGroupMailAddresses", "listTeamMailboxes", "listRules", "isAccessControlActive", "canUseLlm", "canUseVoice", "getLlmEndpointPolicy", "getMediaGatewayPolicy", "getEventGatewayPolicy", "getRequireMetadataSignatureSince", "listAdminKeys", "listKeyDistributions", "listAppDistributions", "listSyncSetupPolicies", "listDocHistoryPurges", "getRequestedDocHistoryPurges", "listKnownDBIds"]) await attempt(n, () => dir[n]());
      for (const n of ["getGroupMembers", "getGroupMailAddress"]) await each(["Lab", "All", "none"], n);
      for (const db of ["main", "crm"]) {
        await each([db], "getReadScope");
        await attempt("listRules", () => dir.listRules({ type: "doc_change", dbid: db }));
        for (const op of ["doc_create", "doc_change", "doc_delete", "doc_undelete", "doc_read", "doc_snapshot"]) {
          await attempt("canDo", () => dir.canDo(op, db)); await attempt("canDo", () => dir.canDo(op, db, { form: "Task", status: "open" }));
          for (const p of people) await attempt("wasAllowedAt", () => dir.wasAllowedAt(op, p, db, Date.now(), { form: "Task", status: "open" }));
        }
      }
      await each(["default", "$publicinfos", "team"], "getKeyVersionManifest");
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
    await look("rights");
    await attempt("rule", () => dir.deleteRule("r3", ...key));
    await attempt("app", () => dir.publishAppDistribution({ v: 1, appId: "notes", version: "1", title: "Notes", appData: { url: "https://x.example" }, preparedByPublicKey: signing(ada), pushtoUsernames: [ada.username], pushtoGroups: ["All"], pullfromUsernames: [], pullfromGroups: ["Lab"] }, ...key));
    await attempt("sync setup", () => dir.publishSyncSetupPolicy({ v: 1, policyId: "p", mode: "permanent", title: "Main", comment: "for all", databaseIds: ["main", "crm"], preparedByPublicKey: signing(ada), pushtoUsernames: [], pushtoGroups: ["All"], pullfromUsernames: [], pullfromGroups: [] }, ...key));
    await attempt("purge", () => dir.publishDocHistoryPurge({ v: 1, requestId: "q", dbId: "main", docIds: ["a", "b"], reason: "old", preparedByPublicKey: signing(ada) }, ...key));
    await attempt("witness", () => dir.addTrustedWitness({ witnessPublicKey: signing(eva), serverUrl: "https://w.example" }, ...key));
    await attempt("administrator", () => dir.addAdminKey({ signingPublicKey: signing(ben), encryptionPublicKey: ben.userEncryptionKeyPair.publicKey, name: ben.username, label: "Ben" }, ...key));
    await look("apps, databases, purge and administrators");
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
    await look("guests");
    const calls = [...c().calls.values()].reduce((a, b) => a + b, 0), differences = real();
    return { done, calls, kinds: c().calls.size, failed, differences: differences.slice(0, 25), error: differences.length || failed.length ? `${differences.length} differences, ${failed.length} failed` : undefined };
  } catch (e) { return { done, failed, error: String(e?.stack ?? e) }; }
}
