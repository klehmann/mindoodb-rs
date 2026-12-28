export { useRelay } from './core.ts';
import type { Attachment, Database } from '../../react-native/src/database.ts';

export * from '../../react-native/src/index.ts';

/** A file for `URL.createObjectURL`, to show a picture or play a video. */
export async function fileAsBlob(db: Database<any>, id: string, file: Attachment): Promise<Blob> {
  const open = await db.openFile(id, file.id);
  try {
    const parts: Blob[] = [];
    // The browser may keep blobs on the disk.
    for await (const piece of open.pieces()) parts.push(new Blob([piece as Uint8Array<ArrayBuffer>]));
    return new Blob(parts, { type: file.mimeType });
  } finally {
    open.close();
  }
}

/**
 * Asks the browser not to delete anything when it runs out of space. Returns whether it agrees. Firefox
 * asks the person, so call it when they see why. What is on a server comes back in any case.
 */
export const keepData = async (): Promise<boolean> => (await navigator.storage?.persist?.()) ?? false;
