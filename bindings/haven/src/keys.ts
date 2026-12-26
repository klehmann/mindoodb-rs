// The keys of whoever is unlocked. The app gets them as `CryptoKey`s that nobody can read out, but the
// core needs what is in them. So whoever imports one here leaves a copy, as long as the key lives.
import { createCryptoAdapter as original } from 'mindoodb/browser';

const kept = new WeakMap<CryptoKey, Uint8Array>();
export const bytesOf = (key: CryptoKey | undefined): Uint8Array | undefined => key && kept.get(key);

function watched(subtle: SubtleCrypto): SubtleCrypto {
  return new Proxy(subtle, {
    get(target, name) {
      const value = Reflect.get(target, name) as unknown;
      if (typeof value !== 'function') return value;
      if (name !== 'importKey') return value.bind(target);
      return async (format: string, data: BufferSource, ...rest: unknown[]) => {
        const key: CryptoKey = await (value as Function).call(target, format, data, ...rest);
        if (format === 'pkcs8') {
          const view = ArrayBuffer.isView(data) ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength) : new Uint8Array(data);
          kept.set(key, view.slice());
        }
        return key;
      };
    },
  });
}
export function createCryptoAdapter(): ReturnType<typeof original> {
  const adapter = original();
  const subtle = watched(adapter.getSubtle());
  return new Proxy(adapter, {
    get(target, name) {
      if (name === 'getSubtle') return () => subtle;
      const value = Reflect.get(target, name) as unknown;
      return typeof value === 'function' ? value.bind(target) : value;
    },
  });
}
