// The directory of a tenant, answered by the core. What it does not answer yet goes to the other variant.
import type { RustTenant } from './tenant.ts';
import { RustDoc } from './doc.ts';
import { typed } from './wire.ts';

type Fn = (...args: any[]) => Promise<any>;
const READS = [
  'getUserGrantOverview', 'getUserSigningKeyUniverse', 'getUserBySigningPublicKey', 'listDiscoverySigningKeys', 'validatePublicSigningKey',
  'getUserEncryptionPublicKeys', 'getUsernameHash', 'getUsernameHashCandidates', 'getGroups', 'getGroupMembers', 'getUserNamesList',
  'getGroupMailAddress', 'listGroupMailAddresses', 'listTeamMailboxes', 'listRules', 'isAccessControlActive', 'canDo', 'wasAllowedAt',
  'canUseLlm', 'canUseVoice', 'getLlmEndpointPolicy', 'getMediaGatewayPolicy', 'getEventGatewayPolicy', 'getRequireMetadataSignatureSince',
  'getReadScope', 'isAdminAt', 'listAdminKeys', 'getAdminKeysAt', 'getKeyVersionManifest', 'wrapKeyForUserDevices', 'wrapKeyForUser',
  'listKeyDistributions', 'getManagedKeyIds', 'listAppDistributions', 'getAppDistributionsForCurrentUser', 'listSyncSetupPolicies',
  'getTrustedWitnessKeysAt', 'getDeviceSelfGrant', 'canReadDatabase', 'canDepositDatabase', 'getPersonalShares', 'getTeamShares',
  'listPersonalSharesDelegatedTo', 'listGuestTickets', 'getGuestTicket', 'getGuestTicketForSigningKey', 'listGuestAdmissions', 'getGuestAdmission',
  'getSyncSetupForCurrentUser', 'listDocHistoryPurges', 'getRequestedDocHistoryPurges', 'listKnownDBIds',
  'isUserRevoked', 'listCertifiedDevices', 'listDeviceCertificates', 'evaluateAccessForSigningKey', 'evaluateDbAccessModeForSigningKey',
  'getDatabaseCreationPolicy', 'isDatabaseAllowed', 'getEffectiveDefaultCreateKeyId', 'resolveUsernameHashForSigningKey',
];
const WRITES = [
  'registerUser', 'registerUsers', 'removeUserKeys', 'setAdminKeyValidity', 'revokeUser', 'addUserKeys', 'setKeyPairLabel', 'updateUserGrant', 'requestDeviceWipe', 'cancelDeviceWipe', 'addUsersToGroup',
  'removeUsersFromGroup', 'deleteGroup', 'setGroupMailAddress', 'setGroupTeamMailboxId', 'setDefaultAccessPolicy', 'setDatabaseAccessPolicy',
  'createAccessRule', 'deleteRule', 'addTrustedWitness', 'removeTrustedWitness', 'addAdminKey', 'publishKeyDistribution', 'deleteKeyDistribution',
  'autoDistributeKeysToUser', 'publishAppDistribution', 'deleteAppDistribution', 'publishSyncSetupPolicy', 'deleteSyncSetupPolicy',
  'setDeviceSelfGrant', 'setGrantPersonalDatabaseRights', 'createGuestTicket', 'revokeGuestTicket', 'setGuestTicketPin', 'createGuestAdmission',
  'revokeGuestAdmission', 'extendGuestAdmission', 'publishDocHistoryPurge', 'deleteDocHistoryPurge',
];
/** Where the other variant says `undefined`. */
const UNDEFINED = new Set(['getRequireMetadataSignatureSince', 'getEffectiveDefaultCreateKeyId']);
const SETS = new Set(['getTrustedWitnessKeysAt']);
export const isKey = (a: any) => !!a && typeof a === 'object' && 'ciphertext' in a && 'salt' in a;

const over = new WeakMap<object, any>();
export function directoryOver(ts: any, tenant: RustTenant): any {
  let made = over.get(ts);
  if (!made) over.set(ts, (made = make(ts, tenant)));
  return made;
}
/** For tests: the answers of both variants side by side. */
export const compared: { on: boolean; behind: WeakMap<object, any>; calls: Map<string, number>; differences: { name: string; args: any[]; core: any; usual: any }[] } = { on: false, behind: new WeakMap(), calls: new Map(), differences: [] };
(globalThis as any).mindoodbCompared = compared;

function make(ts: any, tenant: RustTenant): any {
  const ask = async (call: string, given: any[]): Promise<{ value: any } | null> => {
    const at = given.findIndex(isKey);
    const admin = at < 0 ? undefined : { key: given[at], password: given[at + 1] };
    const args = at < 0 ? given : [...given.slice(0, at), ...given.slice(at + 2)];
    const answer = await (await tenant.ready()).directory(JSON.stringify({ call, args: args.map((a) => (a === undefined ? null : typed(a))), admin }));
    return answer === undefined || answer === null ? null : { value: JSON.parse(answer) };
  };
  const own: Record<string, Fn> = {};
  for (const name of READS) {
    own[name] = async (...args) => {
      const found = await ask(name, args);
      if (!found) return ts[name](...args);
      const value = UNDEFINED.has(name) ? (found.value ?? undefined) : SETS.has(name) ? new Set(found.value) : found.value;
      if (compared.on) await compare(name, args, value, ts);
      return value;
    };
  }
  for (const name of WRITES) {
    own[name] = async (...args) => {
      const found = await ask(name, args);
      if (!found) return ts[name](...args);
      await tenant.giveBack('directory');
      await tenant.giveBack('userdirectory');
      return found.value ?? undefined;
    };
  }
  // The app looks into the text of this one, to see which fields it knows.
  own.setGrantPersonalDatabaseRights!.toString = () => String(ts.setGrantPersonalDatabaseRights);
  own.getDirectoryDB = async () => {
    await tenant.ready();
    return tenant.db('directory');
  };
  own.findGrantAccessDocuments = async (name) => {
    const db = await own.getDirectoryDB!();
    const docs = await Promise.all((await ask('findGrantAccessDocuments', [name]))!.value.map((id: string) => db.getDocument(id)));
    if (compared.on) await compare('findGrantAccessDocuments', [name], docs, ts);
    return docs;
  };
  own.getGroupTeamMailboxId = async (group) => {
    const name = group.trim().toLowerCase();
    return (await own.listTeamMailboxes!()).find((m: any) => m.groupName.trim().toLowerCase() === name)?.mailboxId ?? null;
  };
  own.resolveSignerToGrant = async (key, time) => {
    const hash = (await ask('resolveUsernameHashForSigningKey', [key, time]))!.value;
    const grant = hash && (await own.getDirectoryStateAt!(time)).usersByHash.get(hash);
    return grant ? { grant, via: grant.signingKeys.includes(key) ? 'grant' : 'certificate' } : null;
  };
  // The settings are documents for whoever asks, and are changed as such.
  const settings = async (call: string, of: string[]): Promise<RustDoc | null> => {
    const id = (await ask(call, of))!.value;
    return id ? tenant.db('directory').getDocument(id) : null;
  };
  const change = async (kind: string, of: string[], edit: (d: any) => unknown, admin: any[]): Promise<void> => {
    const now = await settings(`get${kind}`, of);
    const [before, data] = [now?.getData() ?? {}, structuredClone(now?.getData() ?? {})];
    const state = now?.state ?? { id: '', deleted: false, createdAt: Date.now(), lastModified: Date.now(), keyId: 'default', isAwaitingWitness: true, isWitnessed: false, heads: [], data };
    await edit(new RustDoc(tenant.db('directory'), { ...state, data }));
    const isNew = ([k, v]: [string, unknown]) => !k.startsWith('_') && v !== undefined && JSON.stringify(v) !== JSON.stringify(before[k]);
    const gone = Object.keys(before).filter((k) => !k.startsWith('_') && data[k] === undefined);
    await own[`change${kind}`](...of, Object.fromEntries(Object.entries(data).filter(isNew)), gone, ...admin);
  };
  const write = (name: string, before: number) => {
    const send = async (...args: any[]) => {
      await ask(name, args);
      await tenant.giveBack('directory');
    };
    own[name] = (...args) => {
      const edit = args[before];
      return typeof edit === 'function' ? change(name.slice('change'.length), args.slice(0, before), edit, args.slice(before + 1)) : send(...args);
    };
  };
  own.getTenantSettings = () => settings('getTenantSettings', []);
  own.getDBSettings = (db) => settings('getDBSettings', [db]);
  write('changeTenantSettings', 0);
  write('changeDBSettings', 1);

  // The history: one node for each step, which shares with the one before what did not change.
  let past: { serial?: number; head: Node } = { head: genesis() };
  own.getDirectoryStateHead = async () => {
    const { serial, steps } = (await ask('past', [past.serial ?? null]))!.value;
    if (steps) past = { serial, head: steps.reduce(after, genesis()) };
    return past.head;
  };
  own.getDirectoryStateAt = async (time: number) => {
    let node: Node | null = await own.getDirectoryStateHead();
    while (node && node.trustedTimeUpperBound > time) node = node.prev;
    return node ?? genesis();
  };
  for (const name of ['getDirectoryStateHead', 'getDirectoryStateAt', 'getTenantSettings', 'getDBSettings']) {
    const f = own[name];
    own[name] = async (...args) => {
      const found = await f(...args);
      if (compared.on) await compare(name, args, found, ts);
      return found;
    };
  }
  return new Proxy(ts, {
    get(target, name) {
      if (typeof name === 'string' && Object.hasOwn(own, name)) return own[name];
      const value = Reflect.get(target, name) as unknown;
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}

type Node = { trustedTimeUpperBound: number; defaultPolicy: any; prev: Node | null; [map: string]: any };
const genesis = (): Node => ({
  trustedTimeUpperBound: Number.NEGATIVE_INFINITY, defaultPolicy: null, dbPolicies: new Map(), rulesByType: new Map(), groupsByName: new Map(),
  usersByHash: new Map(), bySigningKey: new Map(), trustedWitnessKeys: new Map(), adminKeys: new Map(), prev: null,
});
function after(prev: Node, { at, what, name, now }: { at: number; what: string; name: string; now: any }): Node {
  const next: Node = { ...prev, trustedTimeUpperBound: Math.max(at, prev.trustedTimeUpperBound), prev };
  if (what === 'defaultPolicy') return { ...next, defaultPolicy: now };
  const all = new Map(prev[what]);
  if (now === null) all.delete(name);
  else all.set(name, now);
  next[what] = all;
  if (what === 'usersByHash') {
    next.bySigningKey = new Map([...(all as Map<string, any>).values()].filter((g) => g.active).flatMap((g) => g.signingKeys.map((k: string) => [k, g])));
  }
  return next;
}

const plain = (v: any): any => {
  if (Array.isArray(v)) return v.map(plain);
  if (v === null || typeof v !== 'object') return v;
  if (v instanceof Set) return [...v].sort();
  if (v instanceof Map) return plain(Object.fromEntries(v));
  if (v instanceof RustDoc || typeof v.getData === 'function') return { id: v.getId(), data: plain(v.getData()) };
  // Of several nodes at one time only the last one counts, and what has no receipt yet is at about now.
  if ('trustedTimeUpperBound' in v) {
    const nodes = new Map<number, any>();
    for (let n = v; n?.prev; n = n.prev) {
      const { prev, trustedTimeUpperBound: at, ...rest } = n;
      if (!nodes.has(at)) nodes.set(at, rest);
    }
    return [...nodes].map(([at, n]) => ({ at, ...plain(n) }));
  }
  return Object.fromEntries(Object.entries(v).filter(([, x]) => x !== undefined).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, x]) => [k, plain(x)]));
};
export async function compare(name: string, args: any[], mine: any, ts: any): Promise<void> {
  compared.calls.set(name, (compared.calls.get(name) ?? 0) + 1);
  const theirs = await ts[name](...args);
  const [core, usual] = [plain(mine), plain(theirs)];
  if (JSON.stringify(core) !== JSON.stringify(usual)) compared.differences.push({ name, args, core, usual });
}
