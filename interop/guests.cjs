// Guests of one implementation on a server of the other, with tickets, a call and a chat that
// the other one opened (throwaway keys):
//   cargo test -p mdb-server --test ts_calls -- --ignored guest_from_typescript
//       starts `guests.cjs guest <info.json>`
//   node interop/guests.cjs host
//       starts `cargo test -p mdb-server --test ts_calls -- --ignored guest_of_typescript`
const path = require("path"), fs = require("fs"), os = require("os"), assert = require("assert");
const MDB = process.env.MINDOODB_DIR ?? path.resolve(__dirname, "../../mindoodb");
const G = require(`${MDB}/dist/guest/index.js`);
const { NodeCryptoAdapter } = require(`${MDB}/dist/node/crypto/NodeCryptoAdapter.js`);
const crypto = new NodeCryptoAdapter();
const log = console.log; console.log = console.info = () => {};
const bytes = (s) => new Uint8Array(Buffer.from(s)), json = (b) => JSON.parse(Buffer.from(b).toString());
const until = async (f, ms = 60000) => {
  for (const end = Date.now() + ms; !f(); await new Promise((r) => setTimeout(r, 20))) if (Date.now() > end) throw new Error(`timed out: ${f}`);
};
const big = new Uint8Array(300 * 1024).map((_, i) => i % 251);

async function guest(info) {
  const upload = G.decodeGuestLink(info.upload), folder = G.decodeGuestLink(info.folder), meet = G.decodeGuestLink(info.meet);
  const at = (part) => ({ serverUrl: upload.serverUrl, tenantId: upload.tenantId, privateKeyPkcs8: part.privateKey, cryptoAdapter: crypto });

  // Hand something in, the second time without the PIN.
  const device = await G.createGuestDeviceKey(crypto), to = { dbId: upload.deposit.dbId, depositPublicKey: upload.deposit.depositKey };
  const first = await G.GuestTicketSession.signIn({ ...at(upload.deposit), pin: info.pin, rememberDevice: device });
  assert.ok(first.rememberedUntil > Date.now());
  const files = [{ name: "belege.bin", type: "application/octet-stream", data: big }];
  const message = { from: { name: "Max", email: "max@example.org" }, subject: "Größe", textBody: "Anbei.", attachments: files };
  assert.deepEqual((await G.depositGuestMessage(first, { ...to, message })).rejected, []);
  const again = await G.GuestTicketSession.renew(at(upload.deposit), device);
  assert.deepEqual((await G.depositGuestDocument(again, { ...to, document: { type: "app.note", fields: { text: "zwei" } } })).rejected, []);

  // Read a document whose key the password opens.
  const reader = await G.GuestTicketSession.signIn({ ...at(folder.read), pin: info.pin });
  const contentKey = await G.unwrapGuestContentKey(folder.read.wrappedKey, info.password, crypto);
  const doc = await G.readGuestDocument(reader, { dbId: folder.read.dbId, docId: folder.read.docId, contentKey });
  assert.deepEqual([doc.data.name, Buffer.from(doc.attachments[0].data).toString()], ["Mappe", "PDF"]);

  // Knock, wait for the answer, talk and write.
  const dbId = meet.meet.dbId, keys = await G.createGuestCallKeys(crypto), here = { serverUrl: meet.serverUrl, tenantId: meet.tenantId, dbId, cryptoAdapter: crypto, keys };
  const knock = await G.GuestTicketSession.signIn({ ...at(meet.meet), pin: "" });
  const lobby = new G.GuestLiveChannel({ ...here, token: () => knock.token }), heard = [], abort = new AbortController();
  let open = false;
  void lobby.listen((e) => heard.push(e), { signal: abort.signal, onOpen: () => (open = true) }).catch(() => undefined);
  await until(() => open);
  await lobby.publish(bytes(JSON.stringify({ signingKey: keys.signingPublicKey, encryptionKey: keys.encryptionPublicKey })), { channel: "lobby" });
  await until(() => heard.length > 0);
  const answer = json(await G.openSealedForKey(crypto, keys.decryptionKey, json((await lobby.open(heard[0])).payload)));
  abort.abort();
  const admitted = await G.signInAdmittedGuest(here);
  const chat = new G.GuestChat({ ...here, groupDocId: "group", writePrefix: answer.own, token: () => admitted.token });
  const docs = await chat.refresh();
  assert.deepEqual(docs.map((d) => [d.docId, d.data.text]), [["m_after", "welcome"]]);
  const [file] = chat.attachmentsOf("m_after");
  assert.equal(Buffer.from(await chat.readAttachment("m_after", file.attachmentId)).toString(), "agenda");
  const mine = await chat.create("one", { text: "hello" }, [{ fileName: "slides.bin", mimeType: "application/octet-stream", data: big }]);
  await chat.update(mine, { text: "hello (edited)" });
  await new G.GuestLiveChannel({ ...here, token: () => admitted.token }).publish(bytes(mine), { channel: "call:c1" });
}

async function host() {
  const { BaseMindooTenantFactory } = require(`${MDB}/dist/core/BaseMindooTenantFactory.js`);
  const { InMemoryContentAddressedStoreFactory } = require(`${MDB}/dist/appendonlystores/InMemoryContentAddressedStoreFactory.js`);
  const { MindooDBServer } = require(`${MDB}/dist/node/server/MindooDBServer.js`);
  const { openLiveSubChannel } = require(`${MDB}/dist/core/live/LiveSubChannel.js`);
  const PW = "guest-pass", UD = "userdirectory", ROOM = "mchat_meeting", DAY = 86400000, cheap = { memoryKiB: 1024, iterations: 1 };
  const factory = new BaseMindooTenantFactory(new InMemoryContentAddressedStoreFactory(), crypto), dir = fs.mkdtempSync(path.join(os.tmpdir(), "mdb-guests-"));
  const sys = await factory.createUserId("cn=sys/o=x", PW), admin = await factory.createUserId("cn=admin/o=x", PW), user = await factory.createUserId("cn=karsten/o=x", PW);
  fs.writeFileSync(`${dir}/server.identity.json`, JSON.stringify(await factory.createUserId("CN=server", PW)));
  fs.writeFileSync(`${dir}/trusted-servers.json`, "[]");
  const config = { capabilities: { "ALL:/system/*": [{ username: sys.username, publicsignkey: sys.userSigningKeyPair.publicKey }] } };
  const server = await new Promise((done) => { const s = new MindooDBServer(dir, PW, undefined, config).getApp().listen(0, "127.0.0.1", () => done(s)); });
  const url = `http://127.0.0.1:${server.address().port}`, tenantId = "guests-of-node";
  await factory.ensureUserKeyPair(user, PW);
  const { tenant } = await factory.createTenant({ tenantId, adminUser: admin, adminPassword: PW, appUser: user, userPassword: PW });
  const db = (id) => tenant.openDB(id, id === "directory" ? { adminOnlyDb: true } : undefined);
  const push = async (id, networkAuthOverride) => {
    const l = await db(id);
    for (const storeKind of id === "directory" ? ["docs"] : ["docs", "attachments"]) {
      const r = await l.pushChangesTo(await tenant.connectToServer(url, id, storeKind), { storeKind, ...(networkAuthOverride && { networkAuthOverride }) });
      assert.deepEqual(r.rejectedEntries ?? [], []);
    }
  };
  tenant.noteUserDirectoryFetched();
  await tenant.reconcileUserKeys({ allowSelfCreate: true });
  await tenant.publishToServer(url, { systemAdminUser: sys, systemAdminPassword: PW, adminUsername: admin.username, adminSigningKey: admin.userSigningKeyPair.privateKey, adminPassword: PW });
  const d = await tenant.openDirectory();
  await d.setDefaultAccessPolicy({ disableAllAccessChecksAndPolicies: true, guestTickets: "members" }, admin.userSigningKeyPair.privateKey, PW);
  await push("directory", { user: admin, password: PW }); await push(UD);
  const grant = (await d.findGrantAccessDocuments(user.username)).find((g) => !g.isDeleted()).getId(), mail = `mmail_${grant}`, share = `mshare_${grant}`;
  const group = await (await db(mail)).createDocument({ recipients: [], initialValues: { name: "Mailbox" } });
  const depositKey = (await (await db(mail)).createDepositKey(group.getId())).publicKeyPem;
  const { keyId, contentKey } = await tenant.createGuestShareKey();
  const doc = await (await db(share)).createDocument({ decryptionKeyId: keyId, initialValues: { name: "Mappe" }, attachments: [{ data: bytes("PDF"), fileName: "a.pdf", mimeType: "application/pdf" }] });
  const pin = "4711 abc", password = "Sommer Regen 2027", issue = (t) => d.createGuestTicket({ displayName: "Karsten", pin, pinParams: cheap, expiresAt: Date.now() + DAY, ...t });
  const part = (t) => ({ ticketId: t.ticketId, privateKey: t.privateKeyPkcs8, dbId: t.record.dbId });
  const drop = await issue({ mode: "deposit", dbId: mail, maxDocs: 5, rememberDays: 7 }), read = await issue({ mode: "read", dbId: share, docId: doc.getId() }), knock = await issue({ mode: "knock", dbId: ROOM, pin: undefined });
  const link = (mode, more) => G.encodeGuestLink({ mode, serverUrl: url, tenantId, displayName: "Karsten", ...more });
  const info = { pin, password, upload: link("upload", { rememberDays: 7, deposit: { ...part(drop), depositKey } }),
    folder: link("folder", { read: { ...part(read), docId: doc.getId(), wrappedKey: await G.wrapGuestContentKey(contentKey, password, crypto, cheap) } }),
    meet: link("meet", { meet: { ...part(knock), lobbyKey: depositKey, gatewayUrl: "https://media.example.com" } }) };
  const room = await db(ROOM);
  const groupDoc = await room.createDocument({ id: "group", assumeUniqueId: true, recipients: [], initialValues: { form: "chat" } });
  const say = (id, text, attachments) => room.createDocument({ id, assumeUniqueId: true, groupKeyDocId: "group", initialValues: { text }, attachments });
  await say("m_before", "before");
  for (const id of [mail, share, ROOM, UD]) await push(id);

  const remote = await tenant.connectToServer(url, ROOM), atLobby = [], atCall = [];
  const lobby = openLiveSubChannel(tenant, remote, { dbId: ROOM, channel: "lobby" }), call = openLiveSubChannel(tenant, remote, { dbId: ROOM, channel: "call:c1" });
  lobby.onMessage((m) => atLobby.push(m)); call.onMessage((m) => atCall.push(m));
  await until(() => lobby.state === "connected" && call.state === "connected");
  fs.writeFileSync(`${dir}/info.json`, JSON.stringify(info));
  const args = ["test", "-q", "-p", "mdb-server", "--test", "ts_calls", "--", "--ignored", "guest_of_typescript"];
  const child = require("child_process").spawn("cargo", args, { cwd: path.resolve(__dirname, ".."), env: { ...process.env, MDB_GUEST: `${dir}/info.json` }, stdio: ["ignore", "inherit", "inherit"] });
  const ended = new Promise((r) => child.on("exit", r));
  let code; void ended.then((c) => (code = c));
  await until(() => atLobby.length > 0 || code !== undefined, 600000);
  assert.deepEqual(atLobby[0]?.sender, { kind: "knock", ticketId: knock.ticketId });
  const keys = json(atLobby[0].payload);
  assert.equal(keys.signingKey, atLobby[0].signingKey);
  const a = await d.createGuestAdmission({ ticketId: knock.ticketId, guestSigningKey: keys.signingKey, guestEncryptionKey: keys.encryptionKey, rights: ["call", "chatRead", "chatWrite", "attachments"],
    readFrom: Date.now(), chat: { groupDocId: "group", readPrefixes: ["m_", "mg_"], writePrefix: "mg_" }, expiresAt: Date.now() + DAY });
  await room.addRecipients(groupDoc, [{ devicePem: keys.encryptionKey, label: "guest" }], { history: "none" });
  await say("m_after", "welcome", [{ data: bytes("agenda"), fileName: "agenda.txt", mimeType: "text/plain" }]);
  await push(ROOM); await push(UD);
  const sealed = await G.sealForPublicKey(crypto, keys.encryptionKey, bytes(JSON.stringify({ own: a.record.chat.writePrefix })));
  await lobby.send(bytes(JSON.stringify(sealed)), { to: atLobby[0].stream });
  assert.equal(await ended, 0);
  await until(() => atCall.length > 0);
  assert.deepEqual(atCall[0].sender, { kind: "guest", admissionId: a.admissionId });
  const mine = Buffer.from(atCall[0].payload).toString();

  for (const id of [mail, ROOM]) {
    const l = await db(id);
    for (const storeKind of ["docs", "attachments"]) await l.pullChangesFrom(await tenant.connectToServer(url, id, storeKind), { storeKind });
    await l.syncStoreChanges();
  }
  const left = [];
  for (const id of await (await db(mail)).getAllDocumentIds()) if (id.startsWith(G.guestTicketDepositPrefix(drop.ticketId))) left.push(await (await db(mail)).getDocument(id));
  left.sort((x, y) => (x.getData().type < y.getData().type ? -1 : 1));
  assert.deepEqual(left.map((x) => x.getData().type), ["app.note", "message"]);
  assert.equal(left[0].getData().text, "zwei");
  assert.equal(left[1].getData().subject, "Größe");
  const same = async (x) => assert.equal(Buffer.compare(Buffer.from(await x.getAttachment(x.getAttachments()[0].attachmentId)), Buffer.from(big)), 0);
  await same(left[1]);
  const said = await room.getDocument(mine);
  assert.equal(said.getData().text, "hello (edited)");
  await same(said);
  fs.rmSync(dir, { recursive: true });
  log("Rust guest on the Node server: ok");
}
(process.argv[2] === "host" ? host() : guest(JSON.parse(fs.readFileSync(process.argv[3], "utf8"))).then(() => log("TypeScript guest on the Rust server: ok")))
  .then(() => process.exit(0), (e) => { console.error(e); process.exit(1); });
