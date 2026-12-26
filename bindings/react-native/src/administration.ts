import type * as core from '#core';

/** Somebody who was let into the tenant, also after they were removed. */
export interface Member {
  name: string;
  /** The person at this device. */
  isMe: boolean;
  /** Those that name the person. A group can be in others. */
  groups: string[];
  devices: MemberDevice[];
}
export interface MemberDevice {
  id: string;
  label: string;
  /** It gets nothing any more: an administrator removed it, or the person did. */
  isRemoved: boolean;
  /** It shall delete the tenant when it connects next. */
  shallWipe: boolean;
  isThis: boolean;
}
export interface MemberGroup {
  name: string;
  members: string[];
}
/**
 * What a rule is about. `readOthers`: documents of others, where people otherwise only see their own. `deposit`:
 * leaving a document for people in a database that one cannot read. `snapshot`: shortening what has to be read of a
 * long history. `useAi` and `useVoice`: language models, in apps that have some.
 */
export type AccessOperation =
  | 'create'
  | 'change'
  | 'delete'
  | 'undelete'
  | 'snapshot'
  | 'read'
  | 'readOthers'
  | 'deposit'
  | 'useAi'
  | 'useVoice';
/** What people may do where no rule says otherwise. */
export interface Access {
  create: boolean;
  change: boolean;
  delete: boolean;
  undelete: boolean;
  read: boolean;
  /** False: people only see the documents that they created. */
  readOthers: boolean;
}
/** For documents where a field is like this, `{ key: 'status', op: 'equals', value: 'open' }`. */
export interface AccessCondition {
  key: string;
  op:
    | 'equals'
    | 'notEquals'
    | 'contains'
    | 'containsAny'
    | 'containsAll'
    | 'exists'
    | 'notExists'
    | 'gt'
    | 'gte'
    | 'lt'
    | 'lte'
    | 'unchanged'
    | 'memberOfFieldGroup';
  /** Also `${user.username}`, `${user.usernames}` or `${user.groups}`. */
  value?: unknown;
  /** Whether to look at the document as it was or as it becomes. Before, except for new ones. */
  when?: 'before' | 'after';
}
/** Allows or forbids something to some people. Whatever forbids wins. */
export interface AccessRule {
  /** Without one it is a new rule. */
  id?: string;
  operation: AccessOperation;
  /** `*` for all. To read and to leave documents also the start of a name with a `*`. */
  database: string;
  allow: boolean;
  /** Names, or a star, a slash and `Acme` for all of Acme. */
  people?: string[];
  groups?: string[];
  everyone?: boolean;
  admins?: boolean;
  /** Whoever created the document. */
  author?: boolean;
  /**
   * Only for documents that meet all of them. The server cannot read documents, so the devices of the others check
   * it.
   */
  conditions?: AccessCondition[];
  description?: string;
  /** Only for `deposit`: for how many people one document may be. */
  maxRecipients?: number;
  /** Only for `deposit`: how the ids of the documents may start. */
  idPrefixes?: string[];
}

export const manage = async (core: core.MindooLike, request: { do: string } & Record<string, unknown>): Promise<any> =>
  JSON.parse(await core.manage(JSON.stringify(request)));

/**
 * Who is in the tenant, in which groups, and what they may do. Members can read all of it, only administrators can
 * change it, and others get it with the next `sync` on both sides.
 *
 * ```ts
 * const { administration } = team;
 * await administration.addToGroup('Editors', ['Ben Miller/Acme']);
 * await administration.setAccess({ create: true, change: false, delete: false, undelete: false, read: true, readOthers: true });
 * await administration.setRule({ operation: 'change', database: 'notes', allow: true, groups: ['Editors'] });
 * await team.sync();
 * ```
 */
export class Administration {
  /** Use `Tenant.administration`. */
  constructor(core: core.MindooLike) {
    this.core = core;
  }
  private core: core.MindooLike;

  /** Everybody who was let in, also those who were removed. */
  members(): Promise<Member[]> {
    return manage(this.core, { do: 'members' });
  }
  /**
   * Takes one device away from somebody, or all. It gets nothing any more, and nothing new from it counts. It keeps what
   * it has, unless you `wipe` it: then it deletes the tenant when it connects next. Also for a device that is out
   * already.
   */
  async removeMember(name: string, { device, wipe = false }: { device?: MemberDevice; wipe?: boolean } = {}): Promise<void> {
    await manage(this.core, { do: 'removeMember', name, device: device?.id, wipe });
  }
  /** As long as the device has not connected. It stays removed. */
  async cancelWipe(name: string, device?: MemberDevice): Promise<void> {
    await manage(this.core, { do: 'cancelWipe', name, device: device?.id });
  }

  groups(): Promise<MemberGroup[]> {
    return manage(this.core, { do: 'groups' });
  }
  /** Makes the group if there is none. Members are people, other groups, or a star, a slash
   * and `Acme` for all of Acme. */
  async addToGroup(group: string, members: string[]): Promise<void> {
    await manage(this.core, { do: 'addToGroup', group, members });
  }
  async removeFromGroup(group: string, members: string[]): Promise<void> {
    await manage(this.core, { do: 'removeFromGroup', group, members });
  }
  /** Rules that name it stay. */
  async deleteGroup(group: string): Promise<void> {
    await manage(this.core, { do: 'deleteGroup', group });
  }

  /**
   * Undefined: there are no limits, everybody may do everything, and no rule counts. A new tenant begins like that.
   * For a database with what counts for all, where it has nothing of its own.
   */
  async access(database?: string): Promise<Access | undefined> {
    return (await manage(this.core, { do: 'access', database })) ?? undefined;
  }
  /**
   * What people may do where no rule says otherwise. Without a database it is for all of them, and switches limits on:
   * only then those of a database and rules count.
   */
  async setAccess(access: Access, database?: string): Promise<void> {
    await manage(this.core, { do: 'setAccess', database, access });
  }
  /** Switches all limits off, also rules. With a database: it is like the others again. */
  async clearAccess(database?: string): Promise<void> {
    await manage(this.core, { do: 'setAccess', database, access: null });
  }
  rules(): Promise<AccessRule[]> {
    return manage(this.core, { do: 'rules' });
  }
  /** Adds a rule, or replaces the one with this id. Returns the id. */
  setRule(rule: AccessRule): Promise<string> {
    return manage(this.core, { do: 'setRule', rule });
  }
  async deleteRule(id: string): Promise<void> {
    await manage(this.core, { do: 'deleteRule', id });
  }
}
