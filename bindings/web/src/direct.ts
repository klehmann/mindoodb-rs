// Direct connections of the core in this worker, by crates/iroh-web, which is only loaded when somebody wants them.
import type { WebEndpoint } from '../wasm/iroh/mindoodb_iroh_web.js';

/** What it asks before the next part of a sync. */
export type Question = [address: string, frame: Uint8Array<ArrayBuffer>];

export class Direct {
  private constructor(endpoint: WebEndpoint) {
    this.endpoint = endpoint;
  }
  private endpoint: WebEndpoint;
  /** With `relay` instead of those of n0. */
  static async start(key: Uint8Array, relay?: string): Promise<Direct> {
    const iroh = await import('../wasm/iroh/mindoodb_iroh_web.js');
    await iroh.default();
    return new Direct(await iroh.bind(key, relay));
  }
  id = (): string => this.endpoint.id();
  ask = ([address, frame]: Question): Promise<Uint8Array> => this.endpoint.ask(address, frame);
  /** From now on others are answered. */
  serve = (answer: (peer: string, frame: Uint8Array) => Promise<Uint8Array>): void => this.endpoint.serve(answer);
  close = (): Promise<void> => this.endpoint.close();
}
