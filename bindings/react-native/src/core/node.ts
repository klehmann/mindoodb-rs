// For tests and tools on a computer.
import core from '../node/mindoodb_rn';

core.initialize();
export * from '../node/mindoodb_rn';
/** Whether `addFile` reads a `Blob` by itself. */
export const takesBlobs: boolean = false;
