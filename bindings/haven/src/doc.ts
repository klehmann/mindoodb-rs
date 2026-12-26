// A document as the app knows it: what the core said about it when it was read.
import type { RustDB } from './db.ts';

export interface State {
  id: string;
  deleted: boolean;
  createdAt: number;
  lastModified: number;
  keyId: string;
  isAwaitingWitness: boolean;
  isWitnessed: boolean;
  isUnreadable?: boolean;
  heads: string[];
  data: Record<string, any>;
  /** Of a sealed document */
  recipients?: Record<string, any>[];
  epoch?: number;
}
const only = (what: string) => async () => {
  throw new Error(`${what}() can only be called within changeDoc() callback`);
};
const PIECE = 1 << 20;

export class RustDoc {
  constructor(
    protected db: RustDB,
    public state: State,
  ) {}
  getDatabase = () => this.db;
  getId = () => this.state.id;
  getCreatedAt = () => this.state.createdAt;
  getLastModified = () => this.state.lastModified;
  getDecryptionKeyId = () => this.state.keyId;
  isDeleted = () => this.state.deleted;
  isAccessible = () => !this.state.isUnreadable;
  isAwaitingWitness = () => this.state.isAwaitingWitness;
  isWitnessed = () => this.state.isWitnessed;
  isSealed = () => this.state.keyId.startsWith('$sealed:') && this.getGroupKeyDocId() === undefined;
  getGroupKeyDocId = (): string | undefined => {
    const owner = /^\$sealed:(.+)$/.exec(this.state.keyId)?.[1];
    return owner && owner !== this.state.id ? owner : undefined;
  };
  getRecipients = (): Record<string, any>[] => this.state.recipients ?? [];
  getRecipientEpoch = () => this.state.epoch ?? 0;
  isEncryptedFor = (users: string[]) =>
    users.length > 0 &&
    users.every((u) => this.getRecipients().some((r) => r.kind === 'user' && r.sealed && r.id.toLowerCase() === u.trim().toLowerCase()));
  getHeads = () => this.state.heads;
  getData = (): Record<string, any> => this.state.data;
  getAttachments = (): any[] => this.state.data._attachments ?? [];
  private file = (id: string) => {
    const found = this.getAttachments().find((a) => a.attachmentId === id);
    if (!found) throw new Error(`Attachment ${id} not found in document ${this.state.id}`);
    return found;
  };
  getAttachment = async (id: string) => {
    this.file(id);
    return new Uint8Array(await (await this.db.app()).file(this.db.dbId, this.state.id, id));
  };
  getAttachmentRange = async (id: string, start: number, end: number) => {
    this.file(id);
    return new Uint8Array(await (await this.db.app()).fileRange(this.db.dbId, this.state.id, id, start, end));
  };
  async *streamAttachment(id: string, offset = 0): AsyncGenerator<Uint8Array, void, unknown> {
    this.file(id);
    const open = await (await this.db.app()).openFile(this.db.dbId, this.state.id, id);
    try {
      for (let at = offset; at < open.size(); at += PIECE) yield new Uint8Array(await open.read(at, PIECE));
    } finally {
      open.uniffiDestroy();
    }
  }
  addAttachment = only('addAttachment');
  addAttachmentStream = only('addAttachmentStream');
  removeAttachment = only('removeAttachment');
  appendToAttachment = only('appendToAttachment');
  setAttachmentExtractedText = only('setAttachmentExtractedText');
}
