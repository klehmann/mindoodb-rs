// What is stored of a database, for code that works with entries.
import type { Mindoo } from '../../web/dist/web/src/core.js';
import { metaIn, pack, unpack, type Meta } from './wire.ts';

export class RustStore {
  constructor(
    private app: Mindoo,
    private dbId: string,
    private files: boolean,
    private changed: () => void,
  ) {}
  getId = () => this.dbId;
  getStoreKind = () => (this.files ? 'attachments' : 'docs');
  getAllIds = () => this.app.entryIds(this.dbId, this.files);
  async getEntries(ids: string[]): Promise<Meta[]> {
    return ids.length ? unpack(await this.app.entries(this.dbId, this.files, ids)) : [];
  }
  async putEntries(entries: Meta[]): Promise<void> {
    if (entries.length) await this.app.takeEntries(this.dbId, this.files, pack(entries));
    this.changed();
  }
  async hasEntries(ids: string[]): Promise<string[]> {
    const here = new Set(await this.getAllIds());
    return ids.filter((id) => here.has(id));
  }
  private async metas(doc?: string): Promise<Meta[]> {
    return (await this.app.entryMetas(this.dbId, this.files, doc)).map(metaIn);
  }
  async findNewEntries(known: string[]): Promise<Meta[]> {
    const seen = new Set(known);
    return (await this.metas()).filter((m) => !seen.has(m.id));
  }
  async findNewEntriesForDoc(known: string[], doc: string): Promise<Meta[]> {
    const seen = new Set(known);
    return (await this.metas(doc)).filter((m) => !seen.has(m.id));
  }
  async getEntryMetadata(id: string): Promise<Meta | null> {
    const [entry] = await this.getEntries([id]);
    if (!entry) return null;
    const { encryptedData: _, ...meta } = entry;
    return meta;
  }
  async findEntries(type: string, from: number | null, until: number | null): Promise<Meta[]> {
    const fits = (m: Meta) => m.entryType === type && (from === null || m.createdAt >= from) && (until === null || m.createdAt < until);
    return (await this.metas()).filter(fits);
  }
}
