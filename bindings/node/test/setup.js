// The tests of ../../react-native, but with this package as it was built.
import { registerHooks } from 'node:module';

const built = new URL('../dist/index.js', import.meta.url).href;
registerHooks({
  resolve: (name, context, next) => (name === '../src/index.ts' || name === 'mindoodb-node' ? { url: built, shortCircuit: true } : next(name, context)),
});
