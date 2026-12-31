// Runs in a page, see run.cjs. The first tests are those of the other platforms.
import { cases, moreForAdministrators, waysIn, type Assert } from '../../react-native/test/common.ts';
import { Tenant, fileAsBlob, useRelay } from '../src/index.ts';

/** The order of fields does not matter. */
const plain = (_: string, x: unknown) => {
  if (x === undefined) return '(nothing)';
  if (ArrayBuffer.isView(x)) return `bytes ${(x as Uint8Array).join()}`;
  return x && typeof x === 'object' && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x;
};
const shown = (v: unknown) => JSON.stringify(v, plain);
const assert: Assert = {
  ok(value, message) {
    if (!value) throw new Error(message ?? 'not true');
  },
  equal: (a, b) => assert.ok(Object.is(a, b), `${shown(a)} is not ${shown(b)}`),
  deepEqual: (a, b) => assert.ok(shown(a) === shown(b), `${shown(a).slice(0, 500)}\nis not\n${shown(b).slice(0, 500)}`),
  async rejects(p, like = /./) {
    const e = await p.then(() => assert.fail(), (e) => e);
    assert.ok(like.test(String(e)), `${e}`);
  },
  fail() {
    throw new Error('should not have happened');
  },
};
/** What a test that does not end did last. */
const step = (what: string) => console.error('at:', what, Math.round(performance.now()));
const wait = (ms: number) => new Promise((ok) => setTimeout(ok, ms));
const test = (name: string, run: (dir: string) => Promise<void>) => void cases.set(name, run);

test('after a restart', async (dir) => {
  const id = localStorage.getItem('film');
  if (!id) {
    const team = await Tenant.create(`${dir}`, { label: 'Our team', name: 'anna/team', password: 'secret' });
    localStorage.setItem('film', await team.database('films').create({ title: 'Sea' }));
    location.reload();
    return new Promise(() => {});
  }
  assert.ok(await Tenant.exists(dir));
  await assert.rejects(Tenant.open(dir, { password: 'wrong' }));
  const team = await Tenant.open(dir, { password: 'secret' });
  assert.equal((await team.database('films').document(id))?.title, 'Sea');
  team.close();
  await assert.rejects(team.label(), /closed/);
});

async function anotherTab(): Promise<{ tenants: typeof Tenant; close(): void }> {
  const isThere = new Promise((ok) => addEventListener('message', ok, { once: true }));
  const tab = open('/?second')!;
  await isThere;
  return { tenants: (tab as unknown as { Tenant: typeof Tenant }).Tenant, close: () => tab.close() };
}
async function until(isSo: () => unknown, what: string): Promise<void> {
  for (let i = 0; !(await isSo()); i++) {
    if (i > 200) assert.ok(false, `never: ${what}`);
    await wait(50);
  }
}
type Film = { title: string; year: number };
const byYear = { columns: [{ name: 'year', isCategory: true, sorting: 'ascending' }, { name: 'title', sorting: 'ascending' }] };

test('several tabs', async (dir) => {
  const one = await anotherTab();
  // The core runs there.
  const theirs = await one.tenants.create(dir, { label: 'Our team', name: 'anna/team', password: 'secret' });
  await assert.rejects(Tenant.open(dir, { password: 'wrong' }));
  const [mine, two] = [await Tenant.open(dir, { password: 'secret' }), await anotherTab()];
  const third = await two.tenants.open(dir, { password: 'secret' });
  const [a, b, c] = [theirs, mine, third].map((t) => t.database<Film>('films')) as [ReturnType<typeof mine.database<Film>>, any, any];
  const mineIs = b as typeof a;
  let [seen, seenThird, changes] = [[] as string[], [] as string[], 0];
  const titles = (rows: { fields: Partial<Film> }[]) => rows.map((d) => d.fields.title!);
  const stop = mineIs.observe({ sort: 'title' }, (rows) => (seen = titles(rows)));
  (c as typeof a).observe({ sort: 'title' }, (rows) => (seenThird = titles(rows)));
  mineIs.onChange(() => changes++);
  const ids = await Promise.all([a.create({ title: 'Air', year: 1 }), mineIs.create({ title: 'Sea', year: 1 }), c.create({ title: 'Sun', year: 2 })]);
  await until(() => seen.join() === 'Air,Sea,Sun' && seenThird.join() === 'Air,Sea,Sun', 'all see all');
  const content = crypto.getRandomValues(new Uint8Array(60_000));
  await mineIs.addFile(ids[1], new File(Array(40).fill(content), 'sea.jpg', { type: 'image/jpeg' }), { fileName: 'sea.jpg', mimeType: 'image/jpeg' });
  const [file] = await a.files(ids[1]);
  assert.equal(file!.size, 2_400_000);
  const open = await mineIs.openFile(ids[1], file!.id);
  assert.deepEqual(await open.read(60_000, 5), content.slice(0, 5));
  const walk = await mineIs.navigate(byYear);
  await walk.expandAll();
  await walk.select([(await walk.read(2))[1]!]);
  const [selected, at] = [await walk.selection(), await walk.current()];
  assert.ok(at);
  const list = await mineIs.merge(byYear, [[1], [2]]);
  await list.first();
  assert.equal((await list.next())!.values.title, 'Sea');

  step('the tab with the core goes away');
  const told = changes;
  const many = Array.from({ length: 200 }, (_, n) => (n % 2 ? mineIs : (c as typeof a)).create({ title: `n${n}`, year: 3 }).catch((e: Error) => e));
  await many[20];
  one.close();
  const made = await Promise.all(many), failed = made.filter((m) => typeof m !== 'string');
  // One at most was under way.
  assert.ok(failed.length <= 1 && failed.every((e) => /not known whether/.test(String(e))), String(failed));
  step('the next one');
  const now = titles(await mineIs.query({ sort: 'title' }));
  assert.ok(now.length - (203 - failed.length) in [0, 1], `${now.length} documents, ${failed.length} failed`);
  assert.equal(new Set(now).size, now.length);
  await until(() => seen.length === now.length && seenThird.length === now.length && changes > told, 'news of the next core');
  assert.deepEqual(await open.read(2_340_000, 5), content.slice(0, 5));
  assert.deepEqual([await walk.selection(), await walk.current()], [selected, at]);
  assert.equal((await list.next())!.values.title, 'Sun');
  assert.equal((await mineIs.document(ids[0]))!.title, 'Air');

  step('password');
  // The password is another one, for everybody who opens it from now on.
  await mine.changePassword({ from: 'secret', to: 'better' });
  const four = await anotherTab();
  await assert.rejects(four.tenants.open(dir, { password: 'secret' }));
  const last = (await four.tenants.open(dir, { password: 'better' })).database<Film>('films');
  assert.equal((await last.query()).length, now.length);
  // Whoever has it open knows only the one before if somebody else changed it.
  stop();
  mine.close();
  await assert.rejects(mine.label(), /closed/);
  assert.equal((await last.query()).length, now.length);
  step('delete');
  // It is gone for everybody.
  await Tenant.delete(dir);
  await assert.rejects(last.query(), /closed/);
  assert.ok(!(await four.tenants.exists(dir)));
  await four.tenants.create(dir, { label: 'Next', name: 'anna/team', password: 'secret' });
});

test('files of the browser', async (dir) => {
  const team = await Tenant.create(dir, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const films = team.database('films');
  const film = await films.create({ title: 'Sea' });
  const content = crypto.getRandomValues(new Uint8Array(60_000));
  const picture = new File(Array(40).fill(content), 'sea.jpg', { type: 'image/jpeg' });
  await films.addFile(film, picture, { fileName: picture.name, mimeType: picture.type });
  const [file] = await films.files(film);
  assert.deepEqual([file!.fileName, file!.size], ['sea.jpg', picture.size]);
  const read = await fileAsBlob(films, film, file!);
  assert.equal(read.type, 'image/jpeg');
  assert.deepEqual(new Uint8Array(await read.arrayBuffer()), new Uint8Array(await picture.arrayBuffer()));
  await assert.rejects(films.saveFile(film, file!.id, 'x'), /no paths/);
  team.close();
});

// Many documents are read by helpers, see worker.ts.
for (const isBroken of [false, true]) {
  test(`a first query with ${isBroken ? 'broken' : 'working'} helpers`, async (dir) => {
    const names: string[] = [];
    const Usual = globalThis.Worker;
    globalThis.Worker = class extends Usual {
      constructor(url: string | URL, options?: WorkerOptions) {
        names.push(options?.name ?? '');
        super(isBroken && options?.name === 'mindoodb-helper' ? '/nowhere.js' : url, options);
      }
    };
    const team = await Tenant.create(dir, { label: 'Our team', name: 'anna/team', password: 'secret' });
    const notes = team.database<{ n: number; half: number; title: string }>('notes');
    await Promise.all(Array.from({ length: 900 }, (_, n) => notes.create({ n, half: n / 7, title: `Müller ${n} 😀` })));
    assert.equal(names.length, 1);
    // Other calls get their turn meanwhile.
    const [found, id] = await Promise.all([notes.query({ sort: 'n' }), notes.create({ n: 1000, half: 0, title: 'later' })]);
    assert.ok(found.length >= 900);
    assert.deepEqual(found.slice(0, 900).map((d) => [d.fields.n, d.fields.half, d.fields.title]), Array.from({ length: 900 }, (_, n) => [n, n / 7, `Müller ${n} 😀`]));
    assert.ok(names.length > 1 && names.slice(1).every((n) => n === 'mindoodb-helper'), names.join());
    assert.equal((await notes.document(id))?.title, 'later');
    assert.equal((await notes.query()).length, 901);
    team.close();
  });
}

// The server lets everyone in who asks with this link.
test('joining and syncing', async (dir) => {
  const link = new URLSearchParams(location.search).get('link')!;
  await assert.rejects(Tenant.askToJoin(dir, { link: 'nonsense', name: 'x/y', password: 'y', device: 'z' }));
  assert.equal(await Tenant.waitingCode(dir), undefined);
  const join = async (name: string) => {
    const at = `${dir}/${name}`;
    const code = await Tenant.askToJoin(at, { link, name: `${name} ${Date.now()}/Acme`, password: 'secret', device: 'Browser' });
    assert.equal(await Tenant.waitingCode(at), code);
    for (let i = 0; i < 40; i++) {
      await wait(1000);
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
  const notes = eva.database('notes');
  assert.ok((await notes.query()).length > 0);

  // What one writes comes to the other, who hears of it.
  const ben = await join('Ben');
  await ben.sync(['notes']);
  let news = 0;
  const stop = ben.onServerChange(() => news++, (e) => console.error(e));
  for (let i = 0; i < 100 && !news; i++) await wait(100);
  assert.ok(news, 'not connected');
  const before = news;
  await Promise.all(Array.from({ length: 300 }, (_, i) => notes.create({ title: `Note ${i}` })));
  assert.ok((await eva.sync()).sent >= 300);
  for (let i = 0; i < 100 && news === before; i++) await wait(100);
  assert.ok(news > before, 'no news');
  stop();

  // Queries are answered while a sync is running.
  let isSyncing = true;
  const sync = ben.sync().finally(() => (isSyncing = false));
  let between = 0;
  while (isSyncing) {
    await ben.label();
    if (isSyncing) between++;
  }
  assert.ok((await sync).received >= 300);
  assert.ok(between > 0, `${between} answers in between`);
  // Other tests write into the same database meanwhile.
  const hers = (await ben.database('notes').query({ limit: 1000 })).map((n) => String(n.fields.title)).filter((t) => /^Note \d+$/.test(t));
  assert.equal(new Set(hers).size, 300);
  assert.equal(hers.length, 300);

  const stopped = eva.sync();
  eva.cancelSync();
  assert.equal((await stopped).cancelled, true);
  assert.equal((await eva.sync()).cancelled, false);
  assert.equal(eva.isDirect, false);
  await assert.rejects(eva.syncWith(await withLabel(eva, "Anna's Mac")), /not connected directly/);
  await assert.rejects(eva.startDirect({ label: 'x', reach: 'network' }), /only over the internet/);
  ben.close();
  eva.close();
});

/** In the tenant of the server, with an account of its own. */
async function member(at: string, name: string): Promise<Tenant> {
  const link = new URLSearchParams(location.search).get('link')!;
  await Tenant.askToJoin(at, { link, name: `${name} ${Date.now()}/Acme`, password: 'secret', device: name });
  for (let i = 0; i < 40; i++) {
    await wait(1000);
    const there = await Tenant.enter(at, { password: 'secret' });
    if (there) return there;
  }
  throw new Error(`nobody let ${name} in`);
}
const withLabel = async (of: Tenant, label: string) => (await of.devices()).find((d) => d.label === label)!;

/** Hers has to hear of a device from the server first. */
const knownBy = (me: Tenant, anna: NonNullable<Awaited<ReturnType<typeof withLabel>>>) =>
  until(() => me.syncWith(anna, ['notes']).then(() => true, (e) => (/closed/.test(String(e)) ? false : Promise.reject(e))), 'Anna knows this device');

test('directly with other devices', async (dir) => {
  useRelay(new URLSearchParams(location.search).get('relay') ?? undefined);
  const [ben, eva] = [await member(`${dir}/ben`, 'ben'), await member(`${dir}/eva`, 'eva')];
  // In a browser of its own each test has other people, but the server knows them all.
  const [bens, evas] = ['ben', 'eva'].map((name) => `${name} ${Math.random()}`) as [string, string];
  await Promise.all([ben.startDirect({ label: bens }), eva.startDirect({ label: evas })]);
  assert.ok(ben.isDirect && eva.isDirect);
  for (const one of [ben, eva, ben]) await one.sync();
  const [toEva, toBen, toAnna] = [await withLabel(ben, evas), await withLabel(eva, bens), await withLabel(ben, "Anna's Mac")];
  assert.ok(toEva && toBen && toAnna && !toEva.isMine && !toEva.isNearby);

  // Both ways between two browsers, from now on without the server.
  const [a, b] = [ben.database('direct'), eva.database('direct')];
  const ids: string[] = [];
  for (let i = 0; i < 260; i++) ids.push(await a.create({ title: `Ben ${i}` }));
  const content = crypto.getRandomValues(new Uint8Array(60_000));
  await a.addFile(ids[0]!, new File(Array(20).fill(content), 'sea.jpg'), { fileName: 'sea.jpg', mimeType: 'image/jpeg' });
  await b.create({ title: 'Eva' });
  let changes = 0;
  b.onChange(() => changes++);
  const steps: number[] = [];
  const began = performance.now();
  const sent = await ben.syncWith(toEva, ['direct'], (p) => steps.push(p.fraction));
  step(`${sent.sent} sent directly in ${Math.round(performance.now() - began)} ms`);
  assert.ok(sent.sent > 260 && sent.received === 1 && sent.refused === 0 && steps.length > 0, JSON.stringify(sent));
  assert.equal((await b.query({ limit: 1000 })).length, 261);
  assert.equal((await a.query({ limit: 1000 })).length, 261);
  await until(() => changes > 0, 'the other one hears of it');
  const [file] = await b.files(ids[0]!);
  assert.equal((await b.readFile(ids[0]!, file!.id)).length, 1_200_000);

  // Both at the same time, and other calls in between.
  await Promise.all([a.create({ title: 'A' }), b.create({ title: 'B' })]);
  const both = Promise.all([ben.syncWith(toEva), eva.syncWith(toBen)]);
  assert.equal((await a.document(ids[1]!))!.title, 'Ben 1');
  await both;
  assert.equal((await b.query({ limit: 1000 })).length, 263);
  assert.equal((await a.query({ limit: 1000 })).length, 263);

  // With a native program.
  await knownBy(ben, toAnna);
  const fromAnna = await ben.syncWith(toAnna, ['notes', 'direct']);
  assert.ok(fromAnna.received >= 0 && fromAnna.refused === 0);
  assert.ok((await ben.database('notes').query({})).length >= 3);

  const stopped = ben.syncWith(toAnna);
  ben.cancelSync();
  assert.equal((await stopped).cancelled, true);
  await eva.stopDirect();
  await assert.rejects(eva.syncWith(toBen), /not connected directly/);
  await assert.rejects(ben.syncWith(toEva), /closed/);
  await ben.stopDirect();
  ben.close();
  eva.close();
});

test('directly after another tab', async (dir) => {
  useRelay(new URLSearchParams(location.search).get('relay') ?? undefined);
  const [first, label] = [await anotherTab(), `ben ${Math.random()}`];
  // The core runs there.
  await first.tenants.exists(dir);
  const ben = await member(`${dir}/ben`, 'ben');
  await ben.startDirect({ label });
  await ben.sync();
  const anna = await withLabel(ben, "Anna's Mac");
  await knownBy(ben, anna);
  await ben.database('notes').create({ title: 'From another tab' });
  first.close();
  const { sent } = await ben.syncWith(anna, ['notes']);
  assert.ok(ben.isDirect && sent > 0);
  ben.close();
});

const server = new URLSearchParams(location.search).get('server');
if (server) {
  test('all ways into a tenant', async (dir) => waysIn(dir, assert, server, await (await fetch('/user')).json()));
  test('more for administrators', async (dir) => moreForAdministrators(dir, assert, server, await (await fetch('/user')).json()));
}

async function main() {
  const at = new URLSearchParams(location.search);
  if (at.has('second')) {
    Object.assign(globalThis, { Tenant });
    return opener.postMessage('ready', '*');
  }
  const name = at.get('test');
  if (!name) return report({ names: [...cases.keys()] });
  // WebKit keeps the files of one test for the next.
  if (!sessionStorage.getItem('test')) {
    const all = await navigator.storage.getDirectory();
    for await (const file of (all as unknown as { keys(): AsyncIterable<string> }).keys()) await all.removeEntry(file, { recursive: true });
    localStorage.clear();
    sessionStorage.setItem('test', name);
  }
  await cases.get(name)!('/tests', assert).then(() => report({}), (e) => report({ error: String(e?.stack ?? e).includes(String(e)) ? e.stack : `${e}\n${e?.stack}` }));
}
declare const report: (result: { names?: string[]; error?: string }) => void;
void main();
