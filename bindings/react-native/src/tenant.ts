import * as core from '#core';
import { AdminKey } from './adminKey.ts';
import { Administration } from './administration.ts';
import { Guests } from './guests.ts';
import { Keys } from './keys.ts';
import { Provisioning } from './provisioning.ts';
import { Recovery, type Help } from './recovery.ts';
import { Database, toPath } from './database.ts';
import { Draft } from './draft.ts';
import { follow, type Stop } from './follow.ts';
import type { Fields } from './values.ts';

export type { Device, FetchedDatabase, FetchResult, JoinRequest, LocalDatabase, OwnDevice, SyncProgress, SyncResult } from '#core';

/**
 * How entries are kept. `encrypted` is the default. MindooDB for Node.js can use `plain` and `files`
 * too; there others can read who wrote when, but no content.
 */
export type Storage = 'encrypted' | 'plain' | 'files';
const STORAGE = { encrypted: core.Storage.Encrypted, plain: core.Storage.Plain, files: core.Storage.Files };

/**
 * Who can sync directly with this device: `everywhere` also over the internet, where relays may pass on
 * what they cannot read; `network` only in the same network, which needs no internet; `machine` only
 * on this device itself, for tests.
 */
export type Reach = 'everywhere' | 'network' | 'machine';
const REACH = { everywhere: core.Reach.Everywhere, network: core.Reach.Network, machine: core.Reach.Machine };

export interface Person {
  /** With their organization, `Anna Smith/Acme` or `cn=Anna Smith/o=Acme`: rules can then apply to all of Acme. */
  name: string;
  /** Protects the keys on this device. */
  password: string;
  /** Cannot be changed later. */
  storage?: Storage;
}

/** For a device where nobody types one: keep it in the keychain. */
export const newPassword = (): string => core.newPassword();

/**
 * A tenant on this device: the databases that some people share, with the keys of one of them.
 * Everything is in one directory.
 *
 * ```ts
 * const team = await Tenant.create(`${directory}/team`, { label: 'Our team', name: 'Anna Smith/Acme', password });
 * const notes = team.database('notes');
 * const id = await notes.create({ title: 'Milk' });
 * ```
 */
export class Tenant {
  private constructor(core: core.MindooLike) {
    this.core = core;
    this.id = core.tenantId();
    this.isAdmin = core.isAdmin();
    this.deviceCode = core.deviceCode();
    this.administration = new Administration(core);
    this.adminKey = new AdminKey(core);
    this.recovery = new Recovery(core);
    this.keys = new Keys(core);
    this.guests = new Guests(core);
    this.provisioning = new Provisioning(core);
  }
  private core: core.MindooLike;
  private readonly opened = new Map<string, Database<any>>();
  readonly id: string;
  /** When this was opened, also while the key is locked, see {@link adminKey}. */
  readonly isAdmin: boolean;
  /** For comparing before another device approves this one. */
  readonly deviceCode: string;
  /** Members, groups and rights. */
  readonly administration: Administration;
  readonly adminKey: AdminKey;
  readonly recovery: Recovery;
  /** Keys for some people of the tenant. */
  readonly keys: Keys;
  /** Links for people who are not in the tenant. */
  readonly guests: Guests;
  /** Apps, databases and services that administrators set up for others. */
  readonly provisioning: Provisioning;

  static exists(directory: string): Promise<boolean> {
    return core.hasTenant(toPath(directory));
  }
  /**
   * Deletes a tenant from this device without its password, such as when nobody knows it any more. What was not synced
   * is lost. No object of it may be in use.
   */
  static delete(directory: string): Promise<void> {
    return core.deleteAt(toPath(directory));
  }
  /**
   * Founds a tenant, of which this device is the administrator. People read its label; its {@link id}
   * is made here and is unique.
   */
  static async create(directory: string, { label, name, password, storage = 'encrypted' }: Person & { label: string }): Promise<Tenant> {
    await core.setStorage(toPath(directory), STORAGE[storage]);
    return new Tenant(await core.createTenant(toPath(directory), label, name, password));
  }
  static async open(directory: string, { password }: { password: string }): Promise<Tenant> {
    return new Tenant(await core.openTenant(toPath(directory), password));
  }
  /**
   * Asks to be let into a tenant. Returns a code to compare with the administrator. Then
   * {@link enter} until it returns something.
   */
  static async askToJoin(
    directory: string,
    { link, name, password, device, storage = 'encrypted' }: Person & { link: string; device: string },
  ): Promise<string> {
    await core.setStorage(toPath(directory), STORAGE[storage]);
    return core.askToJoin(toPath(directory), link, name, password, device);
  }
  /**
   * Asks to be let into a tenant without a link. Returns a text without secrets for a device that can let this one
   * in, to show as QR code or to send: one of the same person (`addOwnDevice` there), or an administrator's
   * (`readRequest` there). Then `enter` with the address of the server.
   */
  static async requestToJoin(directory: string, { name, password, device, storage = 'encrypted' }: Person & { device: string }): Promise<string> {
    await core.setStorage(toPath(directory), STORAGE[storage]);
    return core.requestToJoin(toPath(directory), name, password, device);
  }
  /** What {@link requestToJoin} returned, as long as it is waiting. */
  static waitingRequest(directory: string): Promise<string | undefined> {
    return core.waitingRequest(toPath(directory));
  }
  /** The code of a request that is still waiting. */
  static waitingCode(directory: string): Promise<string | undefined> {
    return core.waitingCode(toPath(directory));
  }
  /**
   * So many seconds the server wants to be left alone, if this device, or others with the same address on the internet, asked it
   * too often. Until then {@link enter} returns undefined whether somebody let it in or not.
   */
  static async secondsToWait(directory: string): Promise<number | undefined> {
    return core.secondsToWait(toPath(directory));
  }
  /**
   * Gets what is new on the server for the tenant in this directory, with a {@link fetchKey} and without a password, such as in
   * a task that the system starts. It stays encrypted, and is there after the next {@link open}, also without a network, or
   * {@link sync}. Nothing is sent. Without `files` the next {@link sync} brings their contents. It ends after `seconds`, and the
   * next one goes on from there. Fails with the kind `notMember` if the key is too old or the device was removed: then
   * somebody has to open the app. Not in a browser, which closes the core together with the page.
   */
  static fetchInBackground(directory: string, { key, files = true, seconds }: { key: string; files?: boolean; seconds?: number }): Promise<core.FetchResult> {
    return core.fetchInBackground(toPath(directory), key, files, seconds && Math.max(1, Math.round(seconds)));
  }
  /** Ends the {@link fetchInBackground} that is running soon. */
  static cancelFetching(directory: string): void {
    core.cancelFetching(toPath(directory));
  }
  /**
   * Undefined as long as nobody let this device in. Asking every 15 seconds is enough, servers limit it. After
   * `requestToJoin` it needs the address of the `server` once, or what an administrator with another program
   * answered, `mdb://join-response/…`.
   */
  static async enter(directory: string, { password, server }: { password: string; server?: string }): Promise<Tenant | undefined> {
    const entered = await core.enter(toPath(directory), password, server);
    return entered && new Tenant(entered);
  }
  /**
   * Makes this device one of somebody who has lost all of theirs, with the `help` of two contacts, see `Recovery.help`, or
   * with one sheet and its password. `password` is a new one for this device. Undefined if the server wants to be left
   * alone: then call this again later. Contacts are renewed: what the two gave is worthless afterwards.
   */
  static async recover(
    directory: string,
    { password, device, help, server, storage = 'encrypted' }: { password: string; device: string; help: Help[]; server?: string; storage?: Person['storage'] },
  ): Promise<Tenant | undefined> {
    await core.setStorage(toPath(directory), STORAGE[storage]);
    const back = await core.recover(toPath(directory), password, device, JSON.stringify(help), server);
    return back && new Tenant(back);
  }

  /** What people call the tenant. Only members can read it. */
  label(): Promise<string> {
    return this.core.label();
  }
  /** `T` is what its documents look like, if they are all alike. */
  database<T extends object = Fields>(name: string): Database<T> {
    // The same one each time, so that a component does not take it for another.
    const known = this.opened.get(name) ?? new Database<T>(this.core, name);
    this.opened.set(name, known);
    return known;
  }
  /** When the app goes to the background: the next start is quicker. */
  pause(): Promise<void> {
    return this.core.pause();
  }
  /** Lets go of the files. Nothing of this tenant can be used afterwards. */
  close(): void {
    (this.core as core.Mindoo).uniffiDestroy();
  }

  // ---- the server

  server(): Promise<string | undefined> {
    return this.core.server();
  }
  /**
   * Only on this device, and nobody else learns of it. The data stays as it is: the password protects the keys to it.
   * If the app is ended meanwhile, either the old or the new one is right.
   */
  changePassword({ from, to }: { from: string; to: string }): Promise<void> {
    return this.core.changePassword(from, to);
  }
  /** Puts the tenant on a server. `user` is the identity file of somebody who may create tenants there. */
  publish(url: string, user?: { file: string; password: string }): Promise<void> {
    return this.core.publish(url, user?.file, user?.password);
  }
  /**
   * With the server: the databases that are here, and `databases`. `onProgress` is told now and then
   * how far it is.
   */
  sync(databases: string[] = [], onProgress?: (progress: core.SyncProgress) => void): Promise<core.SyncResult> {
    return this.run(undefined, databases, onProgress);
  }
  private async run(device: string | undefined, databases: string[], onProgress?: (progress: core.SyncProgress) => void) {
    const run = this.core.sync(device, databases);
    try {
      for (let step = await run.next(); step; step = await run.next()) onProgress?.(step);
      return await run.result();
    } finally {
      (run as core.SyncRun).uniffiDestroy();
    }
  }
  /** Ends the {@link sync} that is running soon. The next one goes on from there. */
  cancelSync(): void {
    this.core.cancelSync();
  }
  /** Something is new on the server, or the connection is back: time for {@link sync}. */
  onServerChange(changed: () => void, failed?: (e: unknown) => void): Stop {
    return follow(() => this.core.serverChanges(), changed, { failed });
  }

  // ---- in the background

  /**
   * A key with which the app gets what is new while nobody has entered the password, for the keychain of the system. Whoever
   * has it sees which documents there are and when they change, but can neither read nor change them: the password is still
   * needed for that. It is good for 30 days. So do this after each {@link open}, with the `old` one: the new one lasts longer.
   * Without an old one it may take some seconds.
   */
  fetchKey(old?: string): Promise<string> {
    return this.core.fetchKey(old);
  }
  /** What is fetched is not kept any more. Delete the key, too. */
  stopFetching(): Promise<void> {
    return this.core.stopFetching();
  }

  // ---- drafts

  /** See {@link Draft}. */
  async createDraft(label?: string): Promise<Draft> {
    const id = await this.core.createDraft(label);
    return (await this.drafts()).find((d) => d.id === id)!;
  }
  /** The oldest first. They are still there after the app was closed. */
  async drafts(): Promise<Draft[]> {
    const all = JSON.parse(await this.core.drafts());
    return all.map((d: any) => new Draft(this.core, (name) => this.database(name), d));
  }

  // ---- directly between devices

  /**
   * From now on other devices of the tenant can sync with this one, without the server. They learn
   * about it by the next {@link sync}. `label` is what people call this device. An app for iOS names
   * `_mindoodb._udp` below `NSBonjourServices` in its Info.plist, and says why in
   * `NSLocalNetworkUsageDescription`.
   */
  startDirect({ label, reach = 'everywhere' }: { label: string; reach?: Reach }): Promise<void> {
    return this.core.startDirect(REACH[reach], label);
  }
  stopDirect(): Promise<void> {
    return this.core.stopDirect();
  }
  get isDirect(): boolean {
    return this.core.isDirect();
  }
  /** The others that can be reached, as far as this device knows by its last sync. */
  devices(): Promise<core.Device[]> {
    return this.core.devices();
  }
  /** As {@link sync}, but with one of the {@link devices}. */
  syncWith(device: core.Device, databases: string[] = [], onProgress?: (progress: core.SyncProgress) => void): Promise<core.SyncResult> {
    return this.run(device.id, databases, onProgress);
  }

  // ---- people and devices

  /**
   * A link with which people can ask to join. `label` is a note for administrators. With a `person`, such as `Ben
   * Miller/Acme`, it is only for them and needs no code: whoever has the link is taken for them.
   */
  invite({ label, days = 7, person }: { label?: string; days?: number; person?: string } = {}): Promise<string> {
    return this.core.invite(label, days, person);
  }
  /**
   * What `requestToJoin` returned on another device. Compare the `code`, then decide.
   */
  readRequest(text: string): Promise<core.JoinRequest> {
    return this.core.readRequest(text);
  }
  joinRequests(): Promise<core.JoinRequest[]> {
    return this.core.joinRequests();
  }
  decideRequest(request: core.JoinRequest, accept: boolean): Promise<void> {
    return this.core.decideJoinRequest(request.id, accept);
  }
  /**
   * The databases of the tenant that this device has something of, each with how many changes are not on the server yet.
   * There may be more on the server.
   */
  databases(): Promise<core.LocalDatabase[]> {
    return this.core.databases();
  }
  /**
   * Deletes a database from this device, with its files and what drafts changed in it. It stays on the server and with
   * others, and comes back when `sync` gets its name. Fails if there are changes that are not on the server, unless
   * `unsentToo`: they are lost then.
   */
  deleteDatabase(name: string, { unsentToo = false } = {}): Promise<void> {
    return this.core.deleteDatabase(name, unsentToo);
  }
  /**
   * Deletes all of the tenant from this device, also the keys. The server and others keep what they have, but this
   * device has to join again. Fails if there are changes that are not on the server, or if this device founded the
   * tenant and so has the only keys of its administrator, unless `anyway`. Then nothing can be done with this object.
   */
  deleteFromDevice({ anyway = false } = {}): Promise<void> {
    return this.core.deleteTenant(anyway);
  }
  /**
   * Whether this device may add others of the same person. Administrators can take that right.
   */
  canAddDevices(): Promise<boolean> {
    return this.core.canAddDevices();
  }
  /**
   * Lets another device of the same person in, without an administrator, and gives it the keys. `request` is what
   * `requestToJoin` returned there. Whoever has that device can read all that this person can, so take the request
   * from its screen, or compare the code of `readRequest` first.
   */
  addOwnDevice(request: string): Promise<void> {
    return this.core.addOwnDevice(request);
  }
  /**
   * Those that were added with `addOwnDevice`.
   */
  ownDevices(): Promise<core.OwnDevice[]> {
    return this.core.ownDevices();
  }
  /**
   * From the next `sync` on it gets nothing any more. If it was stolen, an administrator has to remove it: it can add
   * devices itself.
   */
  removeOwnDevice(device: core.OwnDevice): Promise<void> {
    return this.core.removeOwnDevice(device.id);
  }
  /** Whether this device has the keys of its person. If an administrator let it in, another one has to approve it. */
  isApproved(): Promise<boolean> {
    return this.core.isApproved();
  }
  waitingDevices(): Promise<core.OwnDevice[]> {
    return this.core.waitingDevices();
  }
  decideDevice(device: core.OwnDevice, approve: boolean): Promise<void> {
    return this.core.decideDevice(device.id, approve);
  }
}
