import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import * as core from '../src/core/node.ts';
import { Tenant, type Device } from '../src/index.ts';
import { cases, moreForAdministrators, waysIn, type Assert } from './common.ts';

let dir: string;
beforeEach(() => void (dir = mkdtempSync(join(tmpdir(), 'mindoodb'))));
afterEach(() => rmSync(dir, { recursive: true }));

for (const [name, run] of cases) test(name, () => run(dir, assert as Assert));

test('files by their path', async () => {
  const team = await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const people = team.database('people');
  const ada = await people.create({ name: 'Ada' });
  const file = await people.addFile(ada, new TextEncoder().encode('hello'), { fileName: 'a.txt', mimeType: 'text/plain' });
  await people.saveFile(ada, file, `file://${dir}/a%20copy`);
  assert.equal(readFileSync(`${dir}/a copy`, 'utf8'), 'hello');
  await people.addFileFrom(ada, `${dir}/a copy`, { fileName: 'b.txt', mimeType: 'text/plain' });
  assert.deepEqual((await people.files(ada)).map((f) => f.size), [5, 5]);
  team.close();
});

test('following ends when the JavaScript is loaded again', async () => {
  const t = await Tenant.create(join(dir, 'reload'), { label: 'x', name: 'Anna/Team', password: 'pw' });
  await t.database('notes').create({ title: 'a' });
  const before = await (t as any).core.changes('notes');
  const next = before.next();
  core.endAllChanges();
  assert.equal(await next, false);
  // Those of the new one go on.
  const after = await (t as any).core.changes('notes');
  const news = after.next();
  await t.database('notes').create({ title: 'b' });
  assert.equal(await news, true);
  await after.stop();
  t.close();
});

test('wrong password', async () => {
  const at = `${dir}/t`;
  (await Tenant.create(at, { label: 'Our team', name: 'anna/team', password: 'secret', storage: 'files' })).close();
  assert.ok(existsSync(at));
  await assert.rejects(Tenant.open(at, { password: 'wrong' }));
  (await Tenant.open(at, { password: 'secret' })).close();
  await assert.rejects(Tenant.askToJoin(`${dir}/u`, { link: 'nonsense', name: 'x', password: 'y', device: 'z' }), (e: Error) => {
    assert.equal(e.message, 'this is not an invitation link');
    return e.stack!.startsWith('MindooError: this is not an invitation link\n'); // what is printed when nobody catches it
  });
  assert.equal(await Tenant.waitingCode(`${dir}/u`), undefined);
});

const server = process.env.MINDOODB_SERVER_URL;
test('all ways into a tenant', { skip: server ? false : 'no MINDOODB_SERVER_URL, see interop/joining.sh' }, () =>
  waysIn(dir, assert as Assert, server!, {
    file: readFileSync(process.env.MINDOODB_SERVER_USER!, 'utf8'),
    password: process.env.MINDOODB_SERVER_PASSWORD!,
  }),
);
test('more for administrators', { skip: server ? false : 'no MINDOODB_SERVER_URL' }, () =>
  moreForAdministrators(dir, assert as Assert, server!, {
    file: readFileSync(process.env.MINDOODB_SERVER_USER!, 'utf8'),
    password: process.env.MINDOODB_SERVER_PASSWORD!,
  }),
);

// With a server: `cargo run --release -p mdb-server --example team -- DIR` prints a link and lets everyone in.
const link = process.env.MINDOODB_LINK;
test('joining and syncing', { skip: link ? false : 'no MINDOODB_LINK' }, async () => {
  const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
  const join = async (name: string): Promise<Tenant> => {
    const at = `${dir}/${name}`;
    await Tenant.askToJoin(at, { link: link!, name: `${name} ${Date.now()}/Acme`, password: 'secret', device: 'Mac' });
    for (let i = 0; i < 10; i++) {
      await wait(3000);
      const team = await Tenant.enter(at, { password: 'secret' });
      if (team) return team;
    }
    throw new Error(`nobody let ${name} in`);
  };
  const eva = await join('Eva');
  const steps: number[] = [];
  const result = await eva.sync(['notes'], (p) => steps.push(p.fraction));
  assert.deepEqual([result.received > 0, result.cancelled, steps.at(-1)], [true, false, 1]);
  assert.deepEqual(steps, [...steps].sort((a, b) => a - b));
  assert.ok((await eva.database('notes').query()).length > 0);
  const stopped = eva.sync();
  eva.cancelSync();
  assert.equal(typeof (await stopped).cancelled, 'boolean');
  assert.equal((await eva.sync()).cancelled, false);

  // Without the server.
  const ben = await join('Ben');
  await eva.startDirect({ label: "Eva's Mac", reach: 'machine' });
  await ben.startDirect({ label: "Ben's Mac", reach: 'machine' });
  assert.ok(eva.isDirect);
  for (const team of [eva, ben, eva]) await team.sync(['notes']);
  const id = await eva.database('notes').create({ title: 'Directly' });
  let device: Device | undefined;
  for (let i = 0; i < 100 && !device; i++) {
    await wait(100);
    device = (await ben.devices()).find((d) => d.label === "Eva's Mac" && d.isNearby);
  }
  assert.ok(device?.name.startsWith('cn=Eva') && !device.isMine);
  assert.equal((await ben.syncWith(device!, ['notes'])).received, 1);
  assert.equal((await ben.database('notes').document(id))?.title, 'Directly');
  await eva.stopDirect();
  await assert.rejects(ben.syncWith(device!));
  await ben.stopDirect();
  ben.close();
  eva.close();
});
