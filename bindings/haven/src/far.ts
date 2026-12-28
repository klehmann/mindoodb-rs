// Files of which this device does not have everything. The app gives a store that also asks a server
// (attachments on demand). What comes from there is read by the core, and does not stay here.
import type { RustDB } from './db.ts';
import { pack, type Meta } from './wire.ts';

interface Chunk {
  id: string;
  startByte: number;
  endByteExclusive: number;
}
/** So many at a time, of 256 KB or less. */
const AT_ONCE = 16;
/** What the core says if chunks are not here. */
export const isMissing = (e: unknown): boolean => e instanceof Error && /not found in store|is incomplete/.test(e.message);

export class FarFile {
  private constructor(
    private db: RustDB,
    private doc: string,
    private file: Record<string, any>,
    private far: any,
  ) {}
  /** Nothing if the app has no such store. */
  static of(db: RustDB, doc: string, file: Record<string, any>): FarFile | undefined {
    const far = db.farFiles();
    return far && new FarFile(db, doc, file, far);
  }
  private own = () => this.db.getAttachmentStore();
  private async plan(start: number, end: number): Promise<Chunk[]> {
    const [out, own, seen]: [Chunk[], any, Set<string>] = [[], this.own(), new Set()];
    let [id, at]: [string | undefined, number] = [this.file.lastChunkId || undefined, this.file.size];
    let isHere = true;
    while (at > start) {
      if (!id || seen.has(id)) throw new Error(`The chunks of attachment ${this.file.attachmentId} do not make up the whole file`);
      seen.add(id);
      let meta: Meta | null = isHere ? await own.getEntryMetadata(id) : null;
      if (!meta && isHere) {
        isHere = false;
        // All the rest in one go, if the server knows that.
        const rest = await this.far.planAttachmentReadByWalkingMetadata?.(id, at, { startByte: start, endByteExclusive: Math.min(end, at) }).catch(() => null);
        if (rest) return [...rest.chunkPlans, ...out];
      }
      meta ??= (await this.far.getEntryMetadata(id)) as Meta | null;
      if (!meta || !(meta.originalSize > 0) || meta.originalSize > at) throw new Error(`Attachment chunk ${id} not found in store, nor on the server`);
      const from = at - meta.originalSize;
      if (from < end) out.unshift({ id, startByte: from, endByteExclusive: at });
      [id, at] = [meta.dependencyIds?.[0], from];
    }
    return out;
  }
  async *stream(start: number, end: number): AsyncGenerator<Uint8Array, void, unknown> {
    const [chunks, app, own] = [await this.plan(start, end), await this.db.app(), this.own()];
    if (end === this.file.size && chunks.length && chunks.at(-1)!.id !== this.file.lastChunkId) throw new Error(`Attachment ${this.file.attachmentId} ends with another chunk`);
    let before: string | undefined;
    while (chunks.length) {
      const part = chunks.splice(0, AT_ONCE);
      const found = new Map<string, Meta>((await own.getEntries(part.map((c) => c.id))).map((e) => [e.id, e]));
      const missing = part.filter((c) => !found.has(c.id)).map((c) => c.id);
      if (missing.length) for (const e of await this.far.getEntries(missing)) found.set(e.id, e);
      const entries = part.map((c) => found.get(c.id));
      if (entries.some((e) => !e)) throw new Error(`Attachment ${this.file.attachmentId} is incomplete, also on the server`);
      // Within a part the core looks at that.
      if (before && !entries[0]!.dependencyIds?.includes(before)) throw new Error(`Attachment ${this.file.attachmentId} has a gap`);
      before = part.at(-1)!.id;
      const all = new Uint8Array(await app.readChunks(this.db.dbId, this.doc, this.file.attachmentId, pack(entries as Meta[])));
      const from = part[0]!.startByte;
      if (all.length !== part.at(-1)!.endByteExclusive - from) throw new Error(`Attachment ${this.file.attachmentId} is not as long as it should be`);
      yield all.subarray(Math.max(start - from, 0), end - from);
    }
  }
  async read(start: number, end: number): Promise<Uint8Array> {
    const out = new Uint8Array(end - start);
    let at = 0;
    for await (const piece of this.stream(start, end)) {
      out.set(piece, at);
      at += piece.length;
    }
    return out;
  }
}
