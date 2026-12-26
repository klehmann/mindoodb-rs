import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import {
  Tenant, and, atomic, contains, counter, eq, field, gt, isOneOf, lt, not, or, toBytes, toDate, type Doc, type Query, type Device } from '../src/index.ts';

let dir: string;
beforeEach(() => void (dir = mkdtempSync(join(tmpdir(), 'mindoodb'))));
afterEach(() => rmSync(dir, { recursive: true }));
const found = (label = 'Films') => Tenant.create(`file://${dir}/t`, { label, name: 'Anna Smith/Acme', password: 'secret' });

test('everything on one device', async () => {
  const at = `${dir}/t`;
  assert.equal(await Tenant.exists(at), false);
  const team = await Tenant.create(at, { label: 'Our team', name: 'anna/team', password: 'secret' });
  assert.deepEqual([await Tenant.exists(at), team.id.length, team.isAdmin, await team.server()], [true, 24, true, undefined]);
  assert.equal(await team.label(), 'Our team');
  await assert.rejects(Tenant.create(`${at}-x`, { label: 'x', name: 'cn=anna', password: 'secret' }));
  const people = team.database<{ name: string; country: string; age: number }>('people');
  const ada = await people.create({ name: 'Ada', country: 'Spain', age: 36 });
  await people.create({ name: 'Ben', country: 'Spain', age: 40 });
  await people.create({ name: 'Cleo', country: 'France', age: 39 });
  assert.equal((await people.document(ada))?.name, 'Ada');
  assert.equal(await people.document('nobody'), undefined);
  const names = async (query: Query) => (await people.query(query)).map((r) => r.fields.name);
  assert.deepEqual(await names({ sortBy: [{ field: 'name' }] }), ['Ada', 'Ben', 'Cleo']);
  await assert.rejects(people.query({ filter: { kind: 'nonsense' } }), /nonsense/);

  const grown = and(gt(field('age'), 36), or(eq(field('country'), 'Spain'), contains(field('name'), 'cl')));
  assert.deepEqual(await names({ filter: grown, sortBy: [{ field: 'age', direction: 'descending' }], limit: 5 }), ['Ben', 'Cleo']);
  assert.deepEqual(await names({ filter: not(grown) }), ['Ada']);
  assert.deepEqual(await names({ filter: isOneOf(field('name'), ['Ada', 'Eve']) }), ['Ada']);

  const design = {
    columns: [
      { name: 'country', isCategory: true, sorting: 'ascending' },
      { name: 'name', sorting: 'ascending' },
      { name: 'age', totalMode: 'sum' },
    ],
  };
  const closed = await people.view(design);
  assert.deepEqual(closed.rows.map((r) => r.value), ['France', 'Spain']);
  assert.equal(closed.rows[1]?.totals.age, 76);
  const open = await people.view(design, { toggled: [closed.rows[1]!.entry] });
  assert.deepEqual(open.rows.map((r) => r.place), ['1', '2', '2.1', '2.2']);
  assert.deepEqual([open.rows[1]?.isOpen, open.next], [true, null]);

  // The page follows what changes.
  let stop = () => {};
  const page = new Promise<void>((seen, failed) => {
    stop = people.observeView(design, {}, ({ rows }) => rows.length === 3 && seen(), failed);
  });
  const dora = await people.create({ name: 'Dora', country: 'Peru', age: 1 });
  await page;
  stop();
  await people.delete(dora);

  await people.enableSearch('name');
  assert.deepEqual((await people.search('ad')).map((h) => h.id), [ada]);
  assert.deepEqual(await names({ text: 'ben', sortBy: [{ special: 'textScore' }] }), ['Ben']);
  await people.update(ada, { name: 'Zoe' });
  const { changes } = await people.history(ada);
  const first = changes.at(-2)!;
  assert.deepEqual([first.by, (await people.documentAfter(ada, first))?.name], ['cn=anna/o=team', 'Ada']);
  assert.ok(Date.now() - first.date.getTime() < 60_000);
  await people.restore(ada, first);
  assert.equal((await people.document(ada))?.name, 'Ada');

  const file = await people.addFile(ada, new TextEncoder().encode('hello'), { fileName: 'a.txt', mimeType: 'text/plain' });
  assert.deepEqual(await people.files(ada), [{ id: file, fileName: 'a.txt', mimeType: 'text/plain', size: 5 }]);
  assert.equal(new TextDecoder().decode(await people.readFileRange(ada, file, 1, 3)), 'el');
  await people.saveFile(ada, file, `file://${dir}/a%20copy`);
  assert.equal(readFileSync(`${dir}/a copy`, 'utf8'), 'hello');
  await people.addFileFrom(ada, `${dir}/a copy`, { fileName: 'b.txt', mimeType: 'text/plain' });
  await people.removeFile(ada, file);
  assert.deepEqual((await people.files(ada)).map((f) => f.fileName), ['b.txt']);
  await team.pause();
  team.close();
});

const until = async (done: () => boolean) => {
  for (let i = 0; !done() && i < 1000; i++) await new Promise((r) => setTimeout(r, 10));
  assert.ok(done());
};

test('a list on the screen', async () => {
  const team = await found();
  const films = team.database<{ title: string }>('films');
  let shown: string[] | undefined;
  let times = 0;
  const stop = films.observe({ sortBy: [{ field: 'title' }] }, (rows: Doc<{ title: string }>[]) => {
    shown = rows.map((r) => r.fields.title);
    times++;
  });
  await until(() => shown?.length === 0);
  await Promise.all(Array.from({ length: 100 }, (_, i) => films.create({ title: `Film ${100 + i}` })));
  await until(() => shown?.length === 100);
  // Not once for each.
  assert.ok(times < 100, `${times}`);
  stop();
  stop();
  await films.create({ title: 'Unseen' });
  await new Promise((r) => setTimeout(r, 100));
  assert.equal(shown?.length, 100);

  const problems: unknown[] = [];
  const failing = films.observe({ filter: { kind: 'nonsense' } }, () => assert.fail(), (e) => problems.push(e));
  await until(() => problems.length === 1);
  // It goes on trying.
  await films.create({ title: 'Another' });
  await until(() => problems.length === 2);
  failing();
  // Stopped before it began.
  films.onChange(() => assert.fail())();
  team.close();
});

test('wrong password', async () => {
  const at = `${dir}/t`;
  (await Tenant.create(at, { label: 'Our team', name: 'anna/team', password: 'secret', storage: 'files' })).close();
  assert.ok(existsSync(at));
  await assert.rejects(Tenant.open(at, { password: 'wrong' }));
  (await Tenant.open(at, { password: 'secret' })).close();
  await assert.rejects(Tenant.askToJoin(`${dir}/u`, { link: 'nonsense', name: 'x', password: 'y', device: 'z' }));
  assert.equal(await Tenant.waitingCode(`${dir}/u`), undefined);
});

test('files in pieces', async () => {
  const team = await found();
  const films = team.database('films');
  const film = await films.create({ title: 'Sea' });
  const all = Uint8Array.from({ length: 900_000 }, (_, i) => ((i * 7) / 5) % 256);
  async function* camera(from: number, to: number) {
    for (let at = from; at < to; at += 50_000) yield all.subarray(at, at + 50_000);
  }
  const video = { mimeType: 'video/mp4' };
  const id = await films.addFileStream(film, camera(0, 700_000), { fileName: 'sea.mp4', ...video });
  await films.appendToFile(film, id, camera(700_000, 900_000));
  async function* broken() {
    yield* camera(0, 700_000);
    throw new Error('no camera');
  }
  await assert.rejects(films.addFileStream(film, broken(), { fileName: 'half.mp4', ...video }), /no camera/);
  assert.deepEqual((await films.files(film)).map((f) => f.fileName), ['sea.mp4']);

  const file = await films.openFile(film, id);
  assert.equal(file.size, 900_000);
  assert.deepEqual(await file.read(262_100, 100), all.slice(262_100, 262_200));
  assert.deepEqual([(await file.read(899_990, 100)).length, (await file.read(900_000, 1)).length], [10, 0]);
  const pieces: Uint8Array[] = [];
  for await (const piece of file.pieces(100_000)) pieces.push(piece);
  assert.ok(Buffer.concat(pieces).equals(all.slice(100_000)));
  file.close();
  assert.ok(Buffer.from(await films.readFile(film, id)).equals(all));
  team.close();
});

test('kinds of values', async () => {
  const team = await found();
  const films = team.database('films');
  const day = new Date(1_800_000_000_123);
  const cover = Uint8Array.of(1, 255, 3, 4);
  const id = await films.create({ title: 'Sea', state: atomic('open'), likes: counter(2), released: day, cover });
  const film = (await films.document(id))!;
  assert.deepEqual([film.state, film.likes, toDate(film.released), toDate(film.none)], ['open', 2, day, undefined]);
  assert.deepEqual(toBytes(film.cover), cover);
  const soon = new Date(Date.now() + 365 * 86_400_000);
  assert.equal((await films.query({ filter: and(eq(field('released'), day), lt(field('released'), soon)) })).length, 1);

  const seen = await films.text(id, 'title');
  await films.edit(id, (film) =>
    film
      .set(['cast', 'lead'], 'Eva')
      .set('released', new Date(0))
      .add('likes', 3)
      .append('tags', 'blue', 'green')
      .insert('tags', 0, 'red')
      .removeItems('tags', 1)
      .write('title', 'The Sea')
      .writeSpans('review', [{ type: 'text', value: 'A ' }, { type: 'text', value: 'great', marks: { bold: true } }, { type: 'text', value: ' film' }])
      .remove('cover'),
  );
  await films.edit(id, (film) => film.write('title', 'Sea and Sky'), seen);
  await films.edit(id, (film) => film.replaceText('review', 0, 1, 'One').format('review', 0, 3, { em: true }));
  const after = Object.entries((await films.document(id))!).filter(([name]) => !name.startsWith('_'));
  assert.deepEqual(Object.fromEntries(after), {
    title: 'The Sea and Sky', state: 'open', likes: 5, tags: ['red', 'green'], cast: { lead: 'Eva' },
    released: '1970-01-01T00:00:00.000Z', review: 'One great film',
  });
  const review = (await films.text(id, 'review'))!;
  assert.deepEqual(
    review.spans.map((s) => [s.value, Object.keys(('marks' in s && s.marks) || {}).join()]),
    [['One', 'em'], [' ', ''], ['great', 'bold'], [' film', '']],
  );
  assert.equal(await films.text('nobody', 'title'), undefined);
  team.close();
});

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
  assert.equal((await ben.syncWith(device, ['notes'])).received, 1);
  assert.equal((await ben.database('notes').document(id))?.title, 'Directly');
  await eva.stopDirect();
  await assert.rejects(ben.syncWith(device));
  await ben.stopDirect();
  ben.close();
  eva.close();
});

test('drafts', async (t) => {
  const at = mkdtempSync(join(tmpdir(), 'mindoodb-'));
  t.after(() => rmSync(at, { recursive: true }));
  const team = await Tenant.create(join(at, 't'), { label: 'Our team', name: 'anna/team', password: 'secret' });
  const films = team.database('films');
  const alien = await films.create({ title: 'Alien', year: 1979 });
  const cats = await films.create({ title: 'Cats' });
  const draft = await team.createDraft('Clean up');
  assert.equal(draft.label, 'Clean up');
  const changed = draft.database('films');
  await changed.update(alien, { title: 'Aliens' });
  await changed.delete(cats);
  await changed.create({ title: 'Dune' });
  const titles = async (db: typeof films) => (await db.query({ sortBy: [{ field: 'title' }] })).map((d) => d.fields.title);
  assert.deepEqual([await titles(changed), await titles(films)], [['Aliens', 'Dune'], ['Alien', 'Cats']]);
  const before = await films.changedDocuments({ limit: 1 });
  assert.deepEqual([before.docs.length, before.more], [1, true]);
  const rest = await films.changedDocuments({ since: before.next });
  assert.deepEqual([rest.docs.map((d) => [d.id, d.fields?.title]), rest.more], [[[cats, 'Cats']], false]);
  const [all] = await draft.changes();
  assert.deepEqual([all!.name, all!.created, all!.changed, all!.deleted], ['films', 1, 1, 1]);
  assert.deepEqual(all!.docs[0], { id: alien, kind: 'changed' });
  assert.deepEqual(await draft.difference('films', alien), { kind: 'changed', fields: [{ field: 'title', before: 'Alien', after: 'Aliens' }] });
  assert.equal(await draft.commit('films', [alien]), false);
  await draft.discard('films', [cats]);
  assert.deepEqual((await team.drafts()).map((d) => d.id), [draft.id]);
  assert.equal(await draft.commit(), true);
  assert.deepEqual(await titles(films), ['Aliens', 'Cats', 'Dune']);
  assert.deepEqual(await team.drafts(), []);
  assert.equal((await films.changedDocuments({ since: rest.next })).docs.length, 2);
  await assert.rejects(changed.query(), /has ended/);
});

test('vectors', async (t) => {
  const at = mkdtempSync(join(tmpdir(), 'mindoodb-'));
  t.after(() => rmSync(at, { recursive: true }));
  const films = (await Tenant.create(join(at, 't'), { label: 'Our team', name: 'anna/team', password: 'secret' })).database('films');
  await films.create({ title: 'Cat', year: 1990, meaning: Float32Array.of(1, 0, 0.1) });
  await films.create({ title: 'Dog', year: 2000, meaning: Float32Array.of(1, 0.8, 0) });
  await films.create({ title: 'Car', year: 2010, meaning: [0, 1, 0] });
  await films.enableSearchIn({ vectors: ['meaning'] });
  const near = { field: 'meaning', vector: Float32Array.of(1, 0, 0), limit: 2 };
  const found = await films.query({ near });
  assert.deepEqual(found.map((d) => d.fields.title), ['Cat', 'Dog']);
  assert.ok(Math.abs(found[0]!.nearness! - 0.995) < 0.01);
  assert.deepEqual((await films.query({ near, filter: gt(field('year'), 1995) })).map((d) => d.fields.title), ['Dog', 'Car']);
});

test('places', async (t) => {
  const at = mkdtempSync(join(tmpdir(), 'mindoodb-'));
  t.after(() => rmSync(at, { recursive: true }));
  const sites = (await Tenant.create(join(at, 't'), { label: 'Our team', name: 'anna/team', password: 'secret' })).database('sites');
  await sites.create({ title: 'Tower', lat: 52.5208, lng: 13.4094 });
  await sites.create({ title: 'Gate', lat: 52.5163, lng: 13.3777, year: 1791 });
  await sites.create({ title: 'Lagoon', at: { y: -17.8, x: 179.9 } });
  const around = { lat: 52.52, lng: 13.405 };
  const near = await sites.query({ geo: { around: { ...around, radius: 1000 } } });
  assert.deepEqual(near.map((d) => d.fields.title), ['Tower']);
  assert.ok(Math.abs(near[0]!.distance! - 311) < 5);
  const titles = async (query: Parameters<typeof sites.query>[0]) => (await sites.query(query)).map((d) => d.fields.title);
  assert.deepEqual(await titles({ geo: { around }, sortBy: [{ special: 'distance' }] }), ['Tower', 'Gate']);
  assert.deepEqual(await titles({ geo: { around }, filter: gt(field('year'), 1700) }), ['Gate']);
  await sites.enableQueriesIn({ fields: ['at.y', 'at.x'], indexes: [['lat', 'lng']] });
  assert.deepEqual(await titles({ geo: { around: { ...around, radius: 1000 } } }), ['Tower']);
  const map = { within: { south: -20, west: 170, north: 0, east: -170 }, fields: { lat: 'at.y', lng: 'at.x' } };
  assert.deepEqual(await titles({ geo: map }), ['Lagoon']);
});
