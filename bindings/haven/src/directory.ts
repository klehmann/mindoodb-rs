// The directory of a tenant, answered by the core. What it does not answer yet goes to the other variant.
import type { RustTenant } from './tenant.ts';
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
];
const WRITES = [
  'registerUser', 'revokeUser', 'addUserKeys', 'setKeyPairLabel', 'updateUserGrant', 'requestDeviceWipe', 'cancelDeviceWipe', 'addUsersToGroup',
  'removeUsersFromGroup', 'deleteGroup', 'setGroupMailAddress', 'setGroupTeamMailboxId', 'setDefaultAccessPolicy', 'setDatabaseAccessPolicy',
  'createAccessRule', 'deleteRule', 'addTrustedWitness', 'removeTrustedWitness', 'addAdminKey', 'publishKeyDistribution', 'deleteKeyDistribution',
  'autoDistributeKeysToUser', 'publishAppDistribution', 'deleteAppDistribution', 'publishSyncSetupPolicy', 'deleteSyncSetupPolicy',
  'setDeviceSelfGrant', 'setGrantPersonalDatabaseRights', 'createGuestTicket', 'revokeGuestTicket', 'setGuestTicketPin', 'createGuestAdmission',
  'revokeGuestAdmission', 'extendGuestAdmission', 'publishDocHistoryPurge', 'deleteDocHistoryPurge',
];
/** Where the other variant says `undefined`. */
const UNDEFINED = new Set(['getRequireMetadataSignatureSince']);
const SETS = new Set(['getTrustedWitnessKeysAt']);
const isKey = (a: any) => !!a && typeof a === 'object' && 'ciphertext' in a && 'salt' in a;

const over = new WeakMap<object, any>();
export function directoryOver(ts: any, tenant: RustTenant): any {
  let made = over.get(ts);
  if (!made) over.set(ts, (made = make(ts, tenant)));
  return made;
}
/** For tests: the answers of both variants side by side. */
export const compared: { on: boolean; calls: Map<string, number>; differences: { name: string; args: any[]; core: any; usual: any }[] } = { on: false, calls: new Map(), differences: [] };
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
  return new Proxy(ts, {
    get(target, name) {
      if (typeof name === 'string' && Object.hasOwn(own, name)) return own[name];
      const value = Reflect.get(target, name) as unknown;
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}

const plain = (v: any): any => {
  if (Array.isArray(v)) return v.map(plain);
  if (v === null || typeof v !== 'object') return v;
  if (v instanceof Set) return [...v].sort();
  return Object.fromEntries(Object.entries(v).filter(([, x]) => x !== undefined).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, x]) => [k, plain(x)]));
};
async function compare(name: string, args: any[], mine: any, ts: any): Promise<void> {
  compared.calls.set(name, (compared.calls.get(name) ?? 0) + 1);
  const theirs = await ts[name](...args);
  const [core, usual] = [plain(mine), plain(theirs)];
  if (JSON.stringify(core) !== JSON.stringify(usual)) compared.differences.push({ name, args, core, usual });
}
