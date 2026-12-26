// Devices with an SDK of this repository and with the TypeScript package get into the same tenants, in
// both directions and with everything that lets a device in. In bindings/react-native after `build.sh test`:
//   MINDOODB_DIR=<checkout> ../../interop/joining.sh ts|rust node --import tsx ../../interop/mixed.mjs sdk|ts
// The last word says who founds the tenant. Servers limit how often devices ask, so each has its own server.
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Tenant } from '../bindings/react-native/src/index.ts';

const print = console.log;
console.log = console.warn = () => {};
const load = createRequire(import.meta.url), M = load(`${process.env.MINDOODB_DIR}/dist/node/index.js`);
const { decryptPrivateKey } = load(`${process.env.MINDOODB_DIR}/dist/core/crypto/privateKeyEncryption.js`);
const url = process.env.MINDOODB_SERVER_URL, file = readFileSync(process.env.MINDOODB_SERVER_USER, 'utf8');
const password = process.env.MINDOODB_SERVER_PASSWORD, dir = mkdtempSync(join(tmpdir(), 'mixed'));
const crypto = new M.NodeCryptoAdapter(), PW = 'secret';

// ---- the TypeScript side

const newFactory = () => new M.BaseMindooTenantFactory(new M.InMemoryContentAddressedStoreFactory(), crypto);
const push = async (t, name, networkAuthOverride) => (await t.openDB(name)).pushChangesTo(await t.connectToServer(url, name), { networkAuthOverride });
const pull = async (t, name) => {
  const db = await t.openDB(name);
  await db.pullChangesFrom(await t.connectToServer(url, name));
  await db.syncStoreChanges();
  return db;
};
const keys = (r) => ({ signingPublicKey: r.signingPublicKey, encryptionPublicKey: r.encryptionPublicKey });
/** A device before it is let in. */
async function tsDevice(name, isNewPerson) {
  const factory = newFactory(), user = await factory.createUserId(name, PW);
  if (isNewPerson) await factory.ensureUserKeyPair(user, PW);
  const request = factory.createJoinRequest(user, { label: 'TypeScript', format: 'uri' });
  const enter = async () => {
    const [found, ...more] = await factory.discoverTenantsOnServer(url, { user, password: PW });
    assert.ok(found && !more.length, 'TypeScript was not let in');
    return side((await factory.bootstrapTenantFromDelivery(found, { user, password: PW, serverUrl: url })).tenant);
  };
  return { factory, user, request, enter };
}
/** The same for both sides. */
const side = (tenant) => ({
  tenant,
  async titles() {
    for (const name of ['directory', 'userdirectory']) await pull(tenant, name);
    const db = await pull(tenant, 'notes'), out = [];
    for (const id of await db.getAllDocumentIds()) out.push((await db.getDocument(id)).getData().title);
    return out.sort();
  },
  async add(title) {
    const db = await tenant.openDB('notes');
    await db.changeDoc(await db.createDocument(), (d) => void (d.getData().title = title));
    await push(tenant, 'notes');
  },
});

// ---- the side of the SDK

const sdk = (team) => ({
  team,
  async titles() {
    assert.equal((await team.sync(['notes'])).refused, 0);
    return (await team.database('notes').query({ sortBy: [{ field: 'title' }] })).map((r) => r.fields.title);
  },
  async add(title) {
    await team.database('notes').create({ title });
    assert.equal((await team.sync(['notes'])).refused, 0);
  },
});
const ask = (at, name) => Tenant.requestToJoin(`${dir}/${at}`, { name, password: PW, device: at });
const enter = async (at, server) => {
  const team = await Tenant.enter(`${dir}/${at}`, { password: PW, server });
  assert.ok(team, `${at} was not let in`);
  return sdk(team);
};
const all = async (...sides) => {
  const want = [];
  for (const [i, s] of sides.entries()) {
    await s.add(`by ${i}`);
    want.push(`by ${i}`);
  }
  for (const [i, s] of sides.entries()) assert.deepEqual(await s.titles(), want, `side ${i}`);
};

async function foundedWithSdk() {
  const anna = sdk(await Tenant.create(`${dir}/anna`, { label: 'Our team', name: 'Anna Smith/Acme', password: PW }));
  await anna.team.publish(url, { file, password });
  // Her second device runs TypeScript, and lets a third one in, which has the SDK again.
  const laptop = await tsDevice('cn=Anna Smith/o=Acme');
  await anna.team.addOwnDevice(laptop.request);
  const second = await laptop.enter();
  assert.ok(await second.tenant.canIssueDeviceCertificates());
  const third = M.decodeJoinRequestUri(await ask('tablet', 'Anna Smith/Acme'));
  await second.tenant.issueDeviceCertificate(keys(third), 'Tablet');
  await push(second.tenant, 'userdirectory');
  const tablet = await enter('tablet', url);
  await anna.team.sync();
  assert.deepEqual((await anna.team.ownDevices()).map((d) => d.label).sort(), ['Tablet', 'TypeScript']);
  // Somebody with TypeScript follows a link that the SDK made.
  const link = M.parseInvitationLinkFragment(await anna.team.invite({ person: 'Ben Miller/Acme' }));
  const ben = await tsDevice('cn=Ben Miller/o=Acme', true);
  const signing = await crypto.getSubtle().importKey('pkcs8', await decryptPrivateKey(crypto, ben.user.userSigningKeyPair.privateKey, PW, 'signing'), { name: 'Ed25519' }, false, ['sign']);
  const invitation = await M.fetchInvitationForLink(crypto, link);
  await M.submitJoinRequest(crypto, { link, invitation, joinRequestUri: ben.request, deviceSigningKey: signing });
  const [waiting] = await anna.team.joinRequests();
  assert.ok(waiting.isProven && !waiting.problems.length);
  await anna.team.decideRequest(waiting, true);
  await all(anna, second, tablet, await ben.enter());
}

async function foundedWithTypeScript() {
  const factory = newFactory(), adminUser = await factory.createUserId('cn=admin/o=Acme', PW), user = await factory.createUserId('cn=Anna Smith/o=Acme', PW);
  await factory.ensureUserKeyPair(user, PW);
  const { tenant } = await factory.createTenant({ tenantId: `mixed-${Date.now()}`, adminUser, adminPassword: PW, appUser: user, userPassword: PW });
  const adminSigningKey = adminUser.userSigningKeyPair.privateKey, auth = { user: adminUser, password: PW };
  await tenant.publishToServer(url, { adminUsername: adminUser.username, systemAdminUser: JSON.parse(file), systemAdminPassword: password, adminSigningKey, adminPassword: PW });
  const send = async () => { await push(tenant, 'directory', auth); await push(tenant, 'userdirectory'); };
  await send();
  const anna = side(tenant);
  // Her second device has the SDK, and lets a third one in, which runs TypeScript again.
  const phone = await ask('phone', 'Anna Smith/Acme');
  await tenant.issueDeviceCertificate(keys(M.decodeJoinRequestUri(phone)), 'Phone');
  await push(tenant, 'userdirectory');
  const second = await enter('phone', url);
  assert.ok(await second.team.canAddDevices());
  const laptop = await tsDevice('cn=Anna Smith/o=Acme');
  await second.team.addOwnDevice(laptop.request);
  const third = await laptop.enter();
  // Somebody with the SDK gets the answer of the administrator, and not the address.
  const response = await tenant.approveJoinRequest(await ask('ben', 'Ben Miller/Acme'), { adminSigningKey, adminPassword: PW, serverUrl: url, allowDeviceSelfGrant: true, format: 'uri' });
  await send();
  const ben = await enter('ben', response);
  assert.ok(await ben.team.canAddDevices());
  // And one follows a link.
  const admin = await M.unlockInvitationAdmin(crypto, adminUser, PW);
  const invitation = await M.createInvitation(tenant, admin, { kind: 'personal', serverUrl: url, label: 'x', rows: [{ username: 'Cleo Jones/Acme' }] });
  await push(tenant, 'directory', auth);
  const link = `https://haven.example/welcome/join#${M.invitationLinkFragment(tenant.getId(), invitation, invitation.rows[0], { tenantLabel: 'Our team' })}`;
  const code = await Tenant.askToJoin(`${dir}/cleo`, { link, name: 'Cleo Jones/Acme', password: PW, device: 'Phone' });
  await M.syncJoinRequestInbox(tenant, url, admin);
  const items = await M.listJoinRequests(tenant, admin);
  assert.deepEqual(items.map((i) => [i.match, i.verificationCode]), [['match', code]]);
  await M.admitJoinRequests(tenant, admin, items, { serverUrl: url });
  await send();
  await M.syncJoinRequestInbox(tenant, url, admin);
  await all(anna, second, third, ben, await enter('cleo'));
}

try {
  await (process.argv[2] === 'ts' ? foundedWithTypeScript() : foundedWithSdk());
  print(`founded with ${process.argv[2]}: fine`);
} finally {
  rmSync(dir, { recursive: true, force: true });
}
process.exit(0);
