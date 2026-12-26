import * as core from '#core';
import { Database, toPath } from './database.ts';
import { Draft } from './draft.ts';
import { follow, type Stop } from './follow.ts';
import type { Fields } from './values.ts';

export type { Device, JoinRequest, OwnDevice, SyncProgress, SyncResult } from '#core';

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
  }
  private core: core.MindooLike;
  private databases = new Map<string, Database<any>>();
  readonly id: string;
  readonly isAdmin: boolean;
  /** For comparing before another device approves this one. */
  readonly deviceCode: string;

  static exists(directory: string): Promise<boolean> {
    return core.hasTenant(toPath(directory));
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
  /** The code of a request that is still waiting. */
  static waitingCode(directory: string): Promise<string | undefined> {
    return core.waitingCode(toPath(directory));
  }
  /** Undefined as long as nobody let this device in. */
  static async enter(directory: string, { password }: { password: string }): Promise<Tenant | undefined> {
    const entered = await core.enter(toPath(directory), password);
    return entered && new Tenant(entered);
  }

  /** What people call the tenant. Only members can read it. */
  label(): Promise<string> {
    return this.core.label();
  }
  /** `T` is what its documents look like, if they are all alike. */
  database<T extends object = Fields>(name: string): Database<T> {
    // The same one each time, so that a component does not take it for another.
    const known = this.databases.get(name) ?? new Database<T>(this.core, name);
    this.databases.set(name, known);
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

  /** A link with which people can ask to join. `label` is a note for administrators. */
  invite({ label, days = 7 }: { label?: string; days?: number } = {}): Promise<string> {
    return this.core.invite(label, days);
  }
  joinRequests(): Promise<core.JoinRequest[]> {
    return this.core.joinRequests();
  }
  decideRequest(request: core.JoinRequest, accept: boolean): Promise<void> {
    return this.core.decideJoinRequest(request.id, accept);
  }
  /** Whether this device has the keys of its person. A second device gets them from the first. */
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
