// Runs in a page, see run.cjs. The first tests are those of the other platforms.
import { cases, waysIn, type Assert } from '../../react-native/test/common.ts';
import { Tenant, fileAsBlob } from '../src/index.ts';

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
  const known = (await notes.query()).length;
  assert.ok(known > 0);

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
  assert.equal((await ben.database('notes').query({ limit: 1000 })).length, known + 300);

  const stopped = eva.sync();
  eva.cancelSync();
  assert.equal((await stopped).cancelled, true);
  assert.equal((await eva.sync()).cancelled, false);
  assert.equal(eva.isDirect, false);
  await assert.rejects(eva.startDirect({ label: 'x' }), /directly/);
  ben.close();
  eva.close();
});

const server = new URLSearchParams(location.search).get('server');
if (server) {
  test('all ways into a tenant', async (dir) => waysIn(dir, assert, server, await (await fetch('/user')).json()));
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
