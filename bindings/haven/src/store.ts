// What is stored of a database, for code that works with entries.
import type { Mindoo } from '../../web/dist/web/src/core.js';
import { metaIn, metaOut, pack, unpack, type Meta } from './wire.ts';

export class RustStore {
  constructor(
    private app: Mindoo,
    private dbId: string,
    private files: boolean,
    private changed: () => void,
  ) {}
  getId = () => this.dbId.replace(/^(draft|past[^:]*):[^/]*\//, '');
  getStoreKind = () => (this.files ? 'attachments' : 'docs');
  getAllIds = () => this.app.entryIds(this.dbId, this.files);
  async getEntries(ids: string[]): Promise<Meta[]> {
    return ids.length ? unpack(await this.app.entries(this.dbId, this.files, ids)) : [];
  }
  async putEntries(entries: Meta[]): Promise<void> {
    if (entries.length) await this.app.takeEntries(this.dbId, this.files, pack(entries));
    this.changed();
  }
  async applyWitnessReceipts(receipts: Meta[]): Promise<void> {
    if (receipts.length) await this.app.takeReceipts(this.dbId, this.files, JSON.stringify(receipts.map(metaOut)));
  }
  // The rest is what one device may ask another, answered by the core.
  private async ask(method: string, ...args: unknown[]): Promise<any> {
    return JSON.parse(await this.app.askStore(this.dbId, this.files, method, JSON.stringify(args.map((a) => a ?? null))));
  }
  private metas = async (method: string, ...args: unknown[]): Promise<Meta[]> => (await this.ask(method, ...args)).map(metaIn);
  getStoreHead = () => this.ask('getStoreHead');
  getIdBloomSummary = () => this.ask('getIdBloomSummary');
  hasEntries = (ids: string[]): Promise<string[]> => this.ask('hasEntries', ids);
  findNewEntries = (known: string[]) => this.metas('findNewEntries', known);
  findNewEntriesForDoc = (known: string[], doc: string) => this.metas('findNewEntriesForDoc', known, doc);
  findEntries = (type: string, from: number | null, until: number | null) => this.metas('findEntries', type, from, until);
  async getEntryMetadata(id: string): Promise<Meta | null> {
    const meta = await this.ask('getEntryMetadata', id);
    return meta && metaIn(meta);
  }
  async scanEntriesSince(cursor: unknown, limit?: number, filters?: unknown): Promise<Meta> {
    const page = await this.ask('scanEntriesSince', cursor, limit, filters);
    return { ...page, entries: page.entries.map(metaIn) };
  }
  resolveDependencies = (id: string, o?: unknown): Promise<string[]> => this.ask('resolveDependencies', id, o);
  planDocumentMaterialization = (doc: string, o?: unknown) => this.ask('planDocumentMaterialization', doc, o);
  planDocumentMaterializationBatch = (docs: string[], o?: unknown) => this.ask('planDocumentMaterializationBatch', docs, o);
}
