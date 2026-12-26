// Replays documents and checks signatures for the core, which itself can do only one thing at a time. It sees neither files nor keys.
import init, { check_packet, read_packet } from '../wasm/mindoodb_wasm.js';

/** From worker.ts: first the code, if it can be handed over, then packets. */
export type ToHelper = { module?: WebAssembly.Module } | { id: number; packet: Uint8Array; isChecks: boolean };
export interface FromHelper {
  id: number;
  answer?: Uint8Array;
}
self.onmessage = ({ ports }: MessageEvent) => {
  const port = ports[0]!;
  let ready: Promise<unknown> = Promise.resolve();
  port.onmessage = async ({ data }: MessageEvent<ToHelper>) => {
    if (!('id' in data)) return void (ready = data.module ? init({ module_or_path: data.module }) : init());
    let answer: Uint8Array | undefined;
    try {
      await ready;
      answer = data.isChecks ? check_packet(data.packet) : read_packet(data.packet);
    } catch {
      // The core reads them itself then.
    }
    port.postMessage({ id: data.id, answer } satisfies FromHelper, answer ? [answer.buffer] : []);
  };
};
