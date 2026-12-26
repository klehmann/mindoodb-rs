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
  // Another tab has to wait until this one is closed.
  const frame = document.body.appendChild(document.createElement('iframe'));
  frame.src = '/?second';
  const said = await new Promise((ok) => addEventListener('message', (e) => ok(e.data), { once: true }));
  assert.ok(/another tab/.test(String(said)), String(said));
  frame.remove();
  team.close();
  await assert.rejects(team.label(), /closed/);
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
    const said = await Tenant.exists('x').catch((e) => String(e));
    return parent.postMessage(said, '*');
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
