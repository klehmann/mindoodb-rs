// What a tenant says about its user: devices, keys and ways back of several people, next to the usual variant's answers.
async ({ server, admin, password }) => {
  const s = await import("/src/lib/mindoodb/session.ts"), done = [], failed = [], results = {};
  const c = () => globalThis.mindoodbCompared;
  // The order of devices and certificates means nothing, and the usual variant adds an empty list of files.
  const real = () => c().differences.filter(({ core, usual }) => {
    const text = (v) => JSON.stringify(v, (k, x) => (k === "_attachments" ? undefined : x)), sorted = (v) => (Array.isArray(v) ? JSON.stringify(v.map(text).sort()) : text(v));
    return sorted(core) !== sorted(usual);
  });
  const attempt = async (what, f) => { try { return await f(); } catch (e) { failed.push(`${what}: ${String(e?.message ?? e).slice(0, 300)}`); } };
  const check = (what, is) => { if (!is) failed.push(what); };
  const refused = async (what, code, f) => { try { await f(); failed.push(`${what}: not refused`); } catch (e) { check(`${what}: ${e.code} ${e.message}`, e.code === code); } };
  try {
    const names = { ada: "cn=ada/o=test", boss: "cn=admin/o=test", eva: "cn=eva/o=test", ben: "cn=ben/o=test", tablet: "cn=ada/o=test", old: "cn=ada/o=test" };
    const ids = Object.fromEntries(await Promise.all(Object.entries(names).map(async ([k, n]) => [k, await s.createUserIdentity(n, "p")])));
    for (const [k, id] of Object.entries(ids)) if (k !== "boss") await s.ensureUserKeyPairOnIdentity(id, "p");
    const sessions = {}, tenants = {};
    const open = async (who) => {
      const { wrappingKey, deviceSelfGrantPrivateBytes, ...keys } = await s.decryptIdentityCryptoKeys(ids[who], "p");
      return (sessions[who] = { sessionToken: crypto.randomUUID(), ...keys, keyBag: await s.loadIdentityKeyBag(ids[who], wrappingKey) });
    };
    const key = { adminSigningKey: ids.boss.userSigningKeyPair.privateKey, adminPassword: "p" }, signing = (who) => ids[who].userSigningKeyPair.publicKey;
    const { tenantAccess: access } = await s.createAndPublishTenantWithLiveBag({
      connection: { id: "c", name: "c", serverUrl: server, identityId: "ada" }, systemAdminIdentity: admin, systemAdminPassword: password,
      tenantId: `t${crypto.randomUUID().slice(0, 8)}`, tenantAdminIdentity: ids.boss, tenantAdminPassword: "p", firstUserIdentity: ids.ada, callerSession: await open("ada"),
    });
    const sync = async (...who) => {
      for (const w of who) for (const id of ["directory", "userdirectory"]) {
        const db = await tenants[w].openDB(id), remote = await tenants[w].connectToServer(server, id);
        await db.pushChangesTo(remote); await db.pullChangesFrom(remote);
      }
    };
    tenants.ada = (await s.restoreTenantAccessWithLiveBag({ access, identity: ids.ada, ...sessions.ada })).tenant;
    if (!c()) throw new Error("not the core"); c().on = true;
    const join = async (who, label) => {
      const joinResponseUri = await tenants.ada.approveJoinRequest(s.createJoinRequestUri(ids[who], label), { ...key, serverUrl: server, allowDeviceSelfGrant: true, format: "uri" });
      await sync("ada");
      const session = await open(who), joined = await s.joinTenantLocallyWithLiveBag({ joinResponseUri, identity: ids[who], identityId: who, session });
      tenants[who] = (await s.restoreTenantAccessWithLiveBag({ access: joined.tenantAccess, identity: ids[who], ...session })).tenant;
      await sync(who); await tenants[who].reconcileUserKeys(); await tenants[who].reconcileKeyDistributionsForCurrentUser(); await sync(who, "ada");
    };
    const look = async (when) => {
      const before = real().length;
      for (const [who, t] of Object.entries(tenants)) {
        for (const n of ["getUserKeyEnrollmentStatus", "listPendingUserKeyDevices", "listUserKeyDevices", "getDeviceSelfGrantPublicKey", "canIssueDeviceCertificates", "listOwnDeviceCertificates", "getRecoveryContactsSetup",
          "getRecoveryContactsStatus", "listRecoveryContactRequests", "listRescueDeviceSigningKeys", "listPaperRescueDevices", "getPaperRescueStatus", "getRecoveryProtectionState", "getOwnGrantDocId", "getOwnPersonalShares"]) {
          await attempt(`${who} ${n}`, () => t[n]());
        }
        for (const p of new Set(Object.values(names))) await attempt(`${who} find`, () => t.findPublishedDeviceSelfGrantKey(p));
      }
      done.push(`${when}: ${real().length - before} differences`);
    };
    await look("one person");
    await attempt("eva", () => join("eva", "Eva's laptop")); await attempt("ben", () => join("ben", "Ben's laptop"));
    for (const w of ["eva", "ben"]) check(`${w} has no key of the tenant`, await tenants[w].hasDecryptionKey("default") && (await sessions[w].keyBag.getAllKeyVersions("doc", access.tenantId, "default")).length === 1);
    await look("three people");
    // Another administrator, as in the app: a request, the answer of the root, and what they do is valid for everybody.
    await attempt("administrator", async () => {
      const nadia = await s.createUserIdentity("cn=nadia-admin/o=test", "p"), hers = nadia.userSigningKeyPair.publicKey;
      const uri = await tenants.ada.approveAdminRequest(s.createAdminRequestUri(nadia, { tenantId: access.tenantId, name: "Nadia", label: "Her laptop" }), { ...key, serverUrl: server, format: "uri" });
      const { tenantId, signingPublicKey, name, label, adminSigningPublicKey } = s.decodeAdminResponse(uri);
      check("the answer for her", tenantId === access.tenantId && signingPublicKey === hers && name === "Nadia" && label === "Her laptop" && adminSigningPublicKey === signing("boss"));
      await sync("ada", "eva");
      const at = (w) => tenants[w].openDirectory(), row = async (w) => (await (await at(w)).listAdminKeys()).find((r) => r.signingPublicKey === hers);
      for (const w of ["ada", "eva"]) check(`${w} knows her: ${JSON.stringify(await row(w))}`, (await row(w))?.status === "active");
      await (await at("ada")).addUsersToGroup("Nadias group", [names.eva], nadia.userSigningKeyPair.privateKey, "p"); await sync("ada", "eva");
      check("what she did counts", (await (await at("eva")).getGroups()).some((g) => g.toLowerCase() === "nadias group"));
      let stopped = ""; try { await tenants.ada.approveAdminRequest(s.createAdminRequestUri(ids.ben, { tenantId: access.tenantId, name: "Ben" }), { adminSigningKey: nadia.userSigningKeyPair.privateKey, adminPassword: "p", format: "uri" }); } catch (e) { stopped = e.message; }
      check("only the root appoints", stopped !== ""); results.administrator = stopped.slice(0, 90);
    });
    // A second device of a person, approved, declined and with a certificate.
    await attempt("tablet", () => join("tablet", "Tablet"));
    await look("two devices");
    const print = async (w) => (await tenants.ada.listUserKeyDevices()).find((d) => d.signingPublicKey === signing(w))?.fingerprint;
    await attempt("devices", async () => {
      const device = await print("tablet"); await tenants.ada.declineUserKeyDevice(device); await tenants.ada.undoDeclineUserKeyDevice(device); await tenants.ada.approveUserKeyDevice(device);
      await sync("ada", "tablet"); check("the tablet is approved", (await tenants.tablet.reconcileUserKeys()).state === "approved");
      const { docId } = await tenants.ada.issueDeviceCertificate({ signingPublicKey: signing("old"), encryptionPublicKey: ids.old.userEncryptionKeyPair.publicKey }, "Old phone");
      await sync("ada", "tablet"); results.certificate = docId;
    });
    await look("a certificate");
    // Ways back.
    await refused("one contact", "too-few-contacts", () => tenants.ada.setupRecoveryContacts([names.eva]));
    await refused("own contact", "contact-is-self", () => tenants.ada.setupRecoveryContacts([names.eva, names.ada]));
    await refused("unknown", "contact-without-key", () => tenants.ada.setupRecoveryContacts([names.eva, "cn=nobody/o=test"]));
    await attempt("contacts", async () => {
      const set = await tenants.ada.setupRecoveryContacts([names.eva, names.ben], { rescueDeviceLabel: "Way back" });
      const sheet = await tenants.ada.createPaperRescueDevice({ label: "Paper" }); await sync("ada", "eva", "ben", "tablet");
      results.contacts = [set.payload.contacts.length, set.joinRequestUri ? "asks the administrator" : "certified", sheet.rescueDevicesToRemove.length];
      const packages = [await tenants.eva.createRecoveryHelperPackage(names.ada, { serverUrl: server }), await tenants.ben.createRecoveryHelperPackage(names.ada, { serverUrl: server })];
      check("both help", packages.every((p) => p.setupDocId === set.docId && p.share) && packages[0].share !== packages[1].share);
    });
    await refused("no setup", "no-setup", () => tenants.eva.createRecoveryHelperPackage(names.ben));
    await look("ways back");
    await attempt("ways back end", async () => { await tenants.ada.removePaperRescueDevices(); await tenants.ada.removeRecoveryContacts(); await tenants.ada.revokeOwnDeviceCertificate(results.certificate); await sync("ada", "tablet", "eva", "ben"); });
    await look("no ways back");
    // Values.
    await attempt("values", async () => {
      const plain = crypto.getRandomValues(new Uint8Array(1000)), same = (a, b) => a?.length === b.length && a.every((x, i) => x === b[i]), t = tenants;
      check("encrypted for the tenant", same(await t.eva.decryptPayload(await t.ada.encryptPayload(plain, "default"), "default"), plain));
      const sealed = await t.ada.sealValue(plain, [names.eva], { includeSelf: false });
      check("eva opens it", same(await t.eva.openSealedValue(sealed), plain)); check("ben does not", (await t.ben.openSealedValue(sealed)) === null); check("ada does not", (await t.ada.openSealedValue(sealed)) === null);
      const signature = await t.eva.signPayload(plain);
      check("signed", await t.ben.verifySignature(plain, signature, signing("eva"))); check("not by ben", !(await t.ada.verifySignature(plain, signature, signing("ben"))));
      const statement = await t.eva.signDomainStatement("mindoodb-seal/v1", plain);
      check("statement", await t.ben.verifyDomainStatement("mindoodb-seal/v1", plain, statement, signing("eva")));
      const { keyId, contentKey } = await t.ada.createGuestShareKey(); await t.eva.importGuestShareKey(keyId, contentKey);
      check("the key of a link", same(await t.eva.decryptPayload(await t.ada.encryptPayload(plain, keyId), keyId), plain));
      const depositKeys = { mmail_: { publicKey: ids.ada.userEncryptionKeyPair.publicKey, fingerprint: "f" } };
      await t.ada.publishPersonalShares({ depositKeys, delegates: [{ grant: await t.eva.getOwnGrantDocId(), rights: { mmail_: "read" } }] });
      check("revision", (await t.ada.publishPersonalShares({ delegates: [] })).revision === 2); await sync("ada", "eva", "ben");
    });
    // Another key for the person, which the app has to keep.
    await attempt("another key", async () => {
      const before = tenants.ada.getCurrentPrivateUser().userKeyPair.publicKey; await tenants.ada.rotateUserKey();
      const now = tenants.ada.getCurrentPrivateUser().userKeyPair.publicKey; check("the identity has the new key", now !== before && now === (await tenants.ada.getUserKeyManager().publishedUserKeyFor(names.ada)).publicKey);
      await sync("ada", "tablet"); check("the tablet still works", (await tenants.tablet.reconcileUserKeys()).state === "approved");
    });
    await look("another key");
    const short = (v) => (JSON.stringify(v) ?? "nothing").replace(/-----BEGIN PUBLIC KEY-----([^-]*)-----END PUBLIC KEY-----/g, (_, k) => `KEY${k.slice(-20)}`).slice(0, 300);
    const parts = (a, b, at = "") => a && b && typeof a === "object" && typeof b === "object" && Array.isArray(a) === Array.isArray(b)
      ? [...new Set([...Object.keys(a), ...Object.keys(b)])].flatMap((k) => parts(a[k], b[k], `${at}.${short(k)}`))
      : JSON.stringify(a) === JSON.stringify(b) ? [] : [`${at} core ${short(a)} | usual ${short(b)}`];
    const calls = [...c().calls.values()].reduce((a, b) => a + b, 0), all = real();
    return { done, results, calls, kinds: c().calls.size, failed, differences: all.slice(0, 25).map((d) => [d.name, short(d.args), ...parts(d.core, d.usual).slice(0, 12)]), error: all.length || failed.length ? `${all.length} differences, ${failed.length} failed` : undefined };
  } catch (e) { return { done, results, failed, error: String(e?.stack ?? e) }; }
}
