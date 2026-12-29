import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { monitorEventLoopDelay } from 'node:perf_hooks';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { Worker } from 'node:worker_threads';
import { Tenant } from 'mindoodb-node';
import { cases, moreForAdministrators, waysIn, type Assert } from '../../react-native/test/common.ts';

const { MINDOODB_SERVER_URL: server, MINDOODB_SERVER_USER, MINDOODB_SERVER_PASSWORD } = process.env;
const user = () => ({ file: readFileSync(MINDOODB_SERVER_USER!, 'utf8'), password: MINDOODB_SERVER_PASSWORD! });
let dir: string;
before(() => void (dir = mkdtempSync(join(tmpdir(), 'mindoodb-'))));
after(() => rmSync(dir, { recursive: true, force: true }));

for (const [name, run] of cases)
  test(name, async () => {
    const own = mkdtempSync(join(dir, 'case-'));
    await run(own, assert as Assert);
  });
const skip = server ? false : 'no MINDOODB_SERVER_URL';
test('all ways into a tenant', { skip }, () => waysIn(join(dir, 'ways'), assert as Assert, server!, user()));
test('more for administrators', { skip }, () => moreForAdministrators(join(dir, 'more'), assert as Assert, server!, user()));

const person = { label: 'Our team', name: 'Anna Smith/Acme', password: 'secret' };

test('many tenants at once, and the program goes on meanwhile', async () => {
  const delay = monitorEventLoopDelay({ resolution: 5 });
  delay.enable();
  const teams = await Promise.all(Array.from({ length: 20 }, (_, i) => Tenant.create(join(dir, `many-${i}`), person)));
  const count = async (team: Tenant, i: number) => {
    const list = team.database<{ n: number }>('list');
    for (let n = 0; n < 50; n++) await list.create({ n: n * i });
    return (await list.query({ sortBy: [{ field: 'n', direction: 'descending' }], limit: 1 }))[0]!.fields.n;
  };
  assert.deepEqual(await Promise.all(teams.map(count)), teams.map((_, i) => 49 * i));
  delay.disable();
  assert.ok(delay.max < 200e6, `it stood still for ${delay.max / 1e6} ms`);
  for (const team of teams) team.close();
});

const run = (...args: string[]) =>
  execFileSync(process.execPath, args, { encoding: 'utf8', timeout: 60_000, cwd: fileURLToPath(new URL('..', import.meta.url)) });

test('a program ends by itself', () => {
  const program = (more: string) => `
    import { Tenant } from './dist/index.js';
    const team = await Tenant.create(process.argv[1], ${JSON.stringify(person)});
    const id = await team.database('a').create({ title: 'Milk' });
    ${more}
    console.log((await team.database('a').document(id)).title);`;
  assert.equal(run('--input-type=module', '-e', program(''), '--', join(dir, 'ends')), 'Milk\n');
  const watching = "const stop = team.database('a').onChange(() => {}); setTimeout(() => { stop(); team.close(); }, 100);";
  assert.equal(run('--input-type=module', '-e', program(watching), '--', join(dir, 'ends-watching')), 'Milk\n');
});

test('with require', () => {
  assert.equal(run('--input-type=commonjs', '-e', "console.log(typeof require('./dist/index.js').Tenant.create)"), 'function\n');
});

test('in a worker', async () => {
  const code = `
    const { parentPort, workerData } = require('node:worker_threads');
    import(workerData.url).then(async ({ Tenant }) => {
      const team = await Tenant.open(workerData.at, { password: 'secret' });
      parentPort.postMessage((await team.database('a').query())[0].fields.title);
      team.close();
    });`;
  const at = join(dir, 'worker');
  const team = await Tenant.create(at, person);
  await team.database('a').create({ title: 'Milk' });
  team.close();
  const worker = new Worker(code, { eval: true, workerData: { at, url: new URL('../dist/index.js', import.meta.url).href } });
  assert.equal(await new Promise((ok, no) => worker.once('message', ok).once('error', no)), 'Milk');
  await worker.terminate();
});
