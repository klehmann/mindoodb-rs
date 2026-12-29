import type * as core from '#core';
import { manage } from './administration.ts';

/** Who something is for. A star, a slash and `Acme` is no person here: use a group. */
export interface Audience {
  people?: string[];
  groups?: string[];
  exceptPeople?: string[];
  exceptGroups?: string[];
}
/** An app that people get. */
export interface PublishedApp {
  id: string;
  version?: string;
  title?: string;
  comment?: string;
  /** How the program registers it, as JSON. In MindooDB Haven, what it exports for an app. */
  data?: unknown;
  audience: Audience;
}
/** Databases that people have on their devices. */
export interface SyncSetup {
  id: string;
  title?: string;
  comment?: string;
  databases: string[];
  /** People cannot change it. Otherwise it is what they start with. */
  isRequired?: boolean;
  audience: Audience;
}
export interface SyncedDatabase {
  database: string;
  isRequired: boolean;
}
/**
 * What programs work with outside of the tenant. `llm`, language models: `allowedEndpoints`, `defaultEndpoint`, `denyUse`,
 * `voice`. `media`, calls: `gatewayUrl`, `mediaUrls`. `events`, websites for events and bookings: `gatewayUrl`, `eventsUrl`,
 * `bookingUrl`.
 */
export type Service = 'llm' | 'media' | 'events';

/**
 * What administrators decide for the programs of the people: which apps they get, which databases they have on their devices,
 * and which services programs may use. MindooDB Haven follows it, and so can yours. No server enforces it.
 *
 * ```ts
 * const { provisioning } = team;
 * await provisioning.publishSyncSetup({ id: 'sales', databases: ['customers'], audience: { groups: ['Sales'] } });
 *
 * // On the devices of the others.
 * await team.sync((await provisioning.myDatabases()).map((d) => d.database));
 * ```
 */
export class Provisioning {
  /** Use `Tenant.provisioning`. */
  constructor(core: core.MindooLike) {
    this.core = core;
  }
  private core: core.MindooLike;

  /** All that administrators hand out. */
  apps(): Promise<PublishedApp[]> {
    return this.list('apps');
  }
  /** Those for the person at this device. */
  myApps(): Promise<PublishedApp[]> {
    return this.list('myApps');
  }
  private async list(what: string): Promise<any[]> {
    const all: any[] = await manage(this.core, { do: what });
    return all.map((x) => ({ ...x, comment: x.comment ?? undefined }));
  }
  /** Takes the place of one with this id. */
  async publishApp(app: PublishedApp): Promise<void> {
    await manage(this.core, { do: 'publishApp', app });
  }
  async withdrawApp(id: string): Promise<void> {
    await manage(this.core, { do: 'withdrawApp', id });
  }
  syncSetups(): Promise<SyncSetup[]> {
    return this.list('syncSetups');
  }
  /** What the person at this device shall have, for `Tenant.sync`. */
  myDatabases(): Promise<SyncedDatabase[]> {
    return manage(this.core, { do: 'myDatabases' });
  }
  /** Takes the place of one with this id. */
  async publishSyncSetup(setup: SyncSetup): Promise<void> {
    await manage(this.core, { do: 'publishSyncSetup', setup });
  }
  async withdrawSyncSetup(id: string): Promise<void> {
    await manage(this.core, { do: 'withdrawSyncSetup', id });
  }
  /** The settings of a service, see {@link Service}. Undefined if administrators have not set any. */
  async service(service: Service): Promise<Record<string, unknown> | undefined> {
    return (await manage(this.core, { do: 'service', service })) ?? undefined;
  }
  /** Undefined takes them away. */
  async setService(service: Service, settings: Record<string, unknown> | undefined): Promise<void> {
    await manage(this.core, { do: 'setService', service, settings });
  }
}
