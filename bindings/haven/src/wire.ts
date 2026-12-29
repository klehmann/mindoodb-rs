// Entries as they travel: metadata in JSON with bytes as base64, then the content, each with its length.
const base64 = (b: Uint8Array): string => {
  let s = '';
  for (let i = 0; i < b.length; i += 0x8000) s += String.fromCharCode(...b.subarray(i, i + 0x8000));
  return btoa(s);
};
export const toBase64 = base64;
export const fromBase64 = (s: string): Uint8Array => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));

const BINARY = ['signature', 'metadataSignature', 'receivedDateSignature'];
export type Meta = Record<string, any>;
export function metaOut(meta: Meta): Meta {
  const { encryptedData: _, ...rest } = meta;
  for (const f of BINARY) if (rest[f]) rest[f] = base64(rest[f]);
  return rest;
}
export function metaIn(meta: Meta): Meta {
  const out = { ...meta };
  for (const f of BINARY) if (out[f]) out[f] = fromBase64(out[f]);
  return out;
}
const text = new TextEncoder();
export const pack = (entries: Meta[]) => join(entries.flatMap((e) => [text.encode(JSON.stringify(metaOut(e))), e.encryptedData as Uint8Array]));
export const packFiles = (files: Record<string, Uint8Array>) => join(Object.entries(files).flatMap(([name, data]) => [text.encode(name), data]));
function join(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
  const view = new DataView(out.buffer);
  let at = 0;
  for (const p of parts) {
    view.setUint32(at, p.length);
    out.set(p, at + 4);
    at += 4 + p.length;
  }
  return out;
}
export const unpack = (buffer: ArrayBuffer): Meta[] => split(buffer).map(([meta, encryptedData]) => ({ ...metaIn(JSON.parse(meta)), encryptedData }));
export const unpackFiles = (buffer: ArrayBuffer): [string, Uint8Array][] => split(buffer);
function split(buffer: ArrayBuffer): [string, Uint8Array][] {
  const [all, view, text, out] = [new Uint8Array(buffer), new DataView(buffer), new TextDecoder(), [] as [string, Uint8Array][]];
  let at = 0;
  const next = () => {
    const n = view.getUint32(at);
    at += 4 + n;
    return all.slice(at - n, at);
  };
  while (at < all.length) out.push([text.decode(next()), next()]);
  return out;
}

/** What JSON has no word for, as the core writes it. */
export function typed(value: unknown): unknown {
  if (value instanceof Date) return { $mindoo: 'timestamp', value: value.getTime() };
  if (value instanceof Uint8Array) return { $mindoo: 'bytes', value: base64(value) };
  if (Array.isArray(value)) return value.map((v) => (v === undefined ? null : typed(v)));
  if (value === null || typeof value !== 'object') return typeof value === 'bigint' ? Number(value) : value;
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value)) if (v !== undefined) out[k] = typed(v);
  return out;
}

/** Views and queries of a draft outlive it for a moment, until Haven has moved them to the live data. */
export const hasEnded = (e: unknown): boolean => / has ended \(committed or discarded\)/.test(String(e));
