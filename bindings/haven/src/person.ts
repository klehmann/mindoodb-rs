// What a tenant knows about the user themselves, answered by the core: their keys and devices, the ways
// back after losing them, and what they encrypt or sign.
import * as usual from 'mindoodb/browser';
import { bytesOf } from './keys.ts';
import { fromBase64, toBase64, typed } from './wire.ts';
import type { RustTenant } from './tenant.ts';
import { compared, compare, isKey } from './directory.ts';

const READS = [
  'getUserKeyEnrollmentStatus', 'listPendingUserKeyDevices', 'listUserKeyDevices', 'getDeviceSelfGrantPublicKey', 'findPublishedDeviceSelfGrantKey',
  'canIssueDeviceCertificates', 'listOwnDeviceCertificates', 'getRecoveryContactsSetup', 'getRecoveryContactsStatus', 'listRecoveryContactRequests',
  'listRescueDeviceSigningKeys', 'listPaperRescueDevices', 'getPaperRescueStatus', 'getRecoveryProtectionState', 'getOwnGrantDocId', 'getOwnPersonalShares',
];
/** What comes out is different each time, or takes no comparing. */
const PLAIN = [
  'createRecoveryHelperPackage', 'encryptPayload', 'decryptPayload', 'signPayload', 'verifySignature', 'signDomainStatement', 'verifyDomainStatement', 'sealValue',
  'openSealedValue',
];
const WRITES = [
  'reconcileUserKeys', 'rotateUserKey', 'reconcileKeyDistributionsForCurrentUser', 'approveUserKeyDevice', 'declineUserKeyDevice', 'undoDeclineUserKeyDevice',
  'issueDeviceCertificate', 'revokeOwnDeviceCertificate', 'setupRecoveryContacts', 'removeRecoveryContacts', 'createPaperRescueDevice',
  'removePaperRescueDevices', 'approveOwnRescueDevices', 'publishPersonalShares', 'publishTeamShares', 'createGuestShareKey', 'importGuestShareKey',
];

const fromTyped = (v: any): any => (v?.$mindoo === 'bytes' ? fromBase64(v.value) : v);

/** Replaces the functions of the usual tenant. `rust` is there once the core has opened it. */
export function personOver(ts: any, rust: Promise<RustTenant>): void {
  const ask = async (call: string, given: any[], ready = true): Promise<any> => {
    const t = await rust;
    if (ready) await t.ready();
    if (ts.userKeys.hasFetchedUserDirectory()) await t.open.person(JSON.stringify({ call: 'userDirectoryFetched' }));
    const at = given.findIndex(isKey);
    const admin = at < 0 ? undefined : { key: given[at], password: given[at + 1] };
    const args = (at < 0 ? given : [...given.slice(0, at), ...given.slice(at + 2)]).map((a) => (a === undefined ? null : typed(a)));
    const { value, failed } = JSON.parse((await t.open.person(JSON.stringify({ call, args, admin })))!);
    if (failed) throw new (usual as any).RecoveryContactsError(failed.code, failed.message, failed.usernames);
    return fromTyped(value);
  };
  const write = async (call: string, args: any[]): Promise<any> => {
    const t = await rust;
    const value = await ask(call, args);
    await t.handOver(ts, value?.removed);
    await t.giveBack('userdirectory');
    await t.giveBack('directory');
    return value ?? undefined;
  };
  for (const name of READS) {
    const original = ts[name].bind(ts);
    ts[name] = async (...args: any[]) => {
      const value = await ask(name, args);
      if (compared.on) await compare(name, args, value, { [name]: original });
      return value;
    };
  }
  for (const name of PLAIN) ts[name] = (...args: any[]) => ask(name, args);
  for (const name of ['encryptPayload', 'decryptPayload']) {
    const [own, original] = [ts[name], usual.BaseMindooTenant.prototype[name as 'encryptPayload'].bind(ts)];
    ts[name] = async (bytes: Uint8Array, key: string) => {
      // The usual variant has this key from the entries of the document. It uses it for drafts and earlier states.
      if (key.startsWith('$sealed:')) return original(bytes, key);
      return own(bytes, key).catch((e: Error) => {
        throw /^no (key|version of key) /.test(e.message) ? new usual.SymmetricKeyNotFoundError(key) : e;
      });
    };
  }
  for (const name of WRITES) ts[name] = (...args: any[]) => write(name, args);
  for (const name of ['approveJoinRequest', 'approveAdminRequest']) ts[name] = (request: unknown, { adminSigningKey, adminPassword, ...options }: any) =>
    write(name, [request, { ...options, rootEncryptionKey: ts.administrationEncryptionPublicKey }, adminSigningKey, adminPassword]);

  // These run after each time a directory was synced.
  for (const name of ['reconcileUserKeysSafe', 'reconcileKeyDistributionsForCurrentUserSafe']) {
    const original = ts[name].bind(ts);
    ts[name] = async () => {
      (await rust).lookAgain();
      return original();
    };
  }
  const keys = ts.getUserKeyManager();
  const seed = keys.seedDecryptedSelfGrantKeyBytes.bind(keys);
  keys.seedDecryptedSelfGrantKeyBytes = (bytes: Uint8Array) => {
    seed(bytes);
    const publicKey = ts.getCurrentPrivateUser().deviceSelfGrantKeyPair?.publicKey;
    if (publicKey) void rust.then((t) => t.open.person(JSON.stringify({ call: 'takePersonKeys', args: [{ selfGrant: { publicKey, private: toBase64(bytes) } }] })));
  };
  keys.publishedUserKeyFor = (username: string) => ask('publishedUserKeyFor', [username]);
  keys.deletePublishedUserKeyFor = ({ username, signingKeyPair, signingKeyPassword }: any) =>
    write('deletePublishedUserKeyFor', [username, signingKeyPair.privateKey, signingKeyPassword]);
}

/** The keys of the person as the usual tenant has them after it was opened. */
export async function personKeys(ts: any, user: any, keys: any): Promise<Record<string, unknown>> {
  const own = ts.getUserKeyManager();
  const bytes = async (given: unknown, ask: () => Promise<Uint8Array | null>) =>
    given instanceof Uint8Array ? given : (bytesOf(given as CryptoKey) ?? (await ask().catch(() => null)) ?? undefined);
  const pair = async (kept: any, given: unknown, ask: () => Promise<Uint8Array | null>) => {
    if (!kept) return undefined;
    const b = await bytes(given, ask);
    return { publicKey: kept.publicKey, private: b ? toBase64(b) : '' };
  };
  return {
    userKey: await pair(user.userKeyPair, keys.userKeyPrivateBytes ?? keys.userKey, () => own.getDecryptedUserKeyBytes()),
    selfGrant: await pair(user.deviceSelfGrantKeyPair, undefined, async () => own.decryptedSelfGrantBytes ?? own.seededSelfGrantBytes),
  };
}
