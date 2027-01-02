// Tests for every platform of these sources: with Node.js, see tenant.test.ts, and in browsers, see
// ../../web/test.
import {
  GuestRefused, Guests, MindooError, Tenant, type KeyVersion, type LiveMessage, and, errorKind, atomic, contains, counter, eq, field, gt, isOneOf, lt, not, or, toBytes, toDate, type Doc, type Query, type UnreadFile, type ViewRow,
} from '../src/index.ts';

export interface Assert {
  ok(value: unknown, message?: string): asserts value;
  equal(a: unknown, b: unknown): void;
  deepEqual(a: unknown, b: unknown): void;
  rejects(p: Promise<unknown>, like?: RegExp): Promise<void>;
  fail(): never;
}
/** `dir` is empty, and not there afterwards. */
type Case = (dir: string, assert: Assert) => Promise<void>;
export const cases = new Map<string, Case>();
const test = (name: string, run: Case) => void cases.set(name, run);
const found = (dir: string) => Tenant.create(`file://${dir}/t`, { label: 'Films', name: 'Anna Smith/Acme', password: 'secret' });
const until = async (assert: Assert, done: () => boolean) => {
  for (let i = 0; !done() && i < 1000; i++) await new Promise((r) => setTimeout(r, 10));
  assert.ok(done());
};

test('another password', async (dir, assert: Assert) => {
  const at = `${dir}/t`;
  const team = await Tenant.create(at, { label: 'Our team', name: 'anna/team', password: 'old' });
  const id = await team.database<{ title: string }>('notes').create({ title: 'Milk' });
  await assert.rejects(team.changePassword({ from: 'wrong', to: 'new' }));
  await team.changePassword({ from: 'old', to: 'new' });
  team.close();
  await assert.rejects(Tenant.open(at, { password: 'old' }));
  const again = await Tenant.open(at, { password: 'new' });
  assert.equal((await again.database<{ title: string }>('notes').document(id))?.title, 'Milk');
  again.close();
});

test('kinds of errors', async (dir, assert: Assert) => {
  const team = await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const kind = (work: Promise<unknown>) => work.then(() => undefined, errorKind);
  assert.equal(await kind(Tenant.open(`${dir}/t`, { password: 'wrong' })), 'wrongPassword');
  assert.equal(await kind(team.sync()), 'noServer');
  assert.equal(await kind(team.publish('http://127.0.0.1:9')), 'network');
  assert.equal(await kind(team.database('notes').query({ filter: { no: 'expression' } } as any)), 'invalid');
  assert.equal(errorKind(new Error()), 'other');
  assert.equal(errorKind(undefined), 'other');
  const e: unknown = await team.sync().catch((e) => e);
  assert.ok(e instanceof MindooError && `${e}` === 'MindooError: no server is set' && !('retryAfter' in e));
  team.close();
});

test('everything on one device', async (dir, assert: Assert) => {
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
  assert.equal((await people.view(design, { asIs: true })).rows.length, 0);
  const stopped = new AbortController();
  stopped.abort();
  assert.equal(await people.fillView(design, { signal: stopped.signal }), undefined);
  const told: boolean[] = [];
  const last = await people.fillView(design, { onProgress: (s) => told.push(s.done) });
  assert.deepEqual([last?.phase, last?.processed, last?.total, last?.done], ['view', 3, 3, true]);
  assert.equal(told.filter(Boolean).length, 1);
  assert.equal((await people.view(design, { asIs: true })).rows.length, 2);
  const closed = await people.view(design);
  assert.deepEqual(closed.rows.map((r) => r.value), ['France', 'Spain']);
  assert.equal(closed.rows[1]?.totals.age, 76);
  const open = await people.view(design, { toggled: [closed.rows[1]!.entry] });
  assert.deepEqual(open.rows.map((r) => r.place), ['1', '2', '2.1', '2.2']);
  assert.deepEqual([open.rows[1]?.isOpen, open.next], [true, null]);

  const shown = async (page: object) => (await people.view(design, page)).rows.map((r) => r.value ?? r.values.name);
  assert.deepEqual(await shown({ openLevels: 1, count: 2 }), ['France', 'Cleo']);
  assert.deepEqual(await shown({ key: 'spain' }), ['Spain']);
  assert.deepEqual(await shown({ category: 'Spain', startsWith: 'b' }), ['Ben']);
  assert.deepEqual(await shown({ from: 'G', to: 'T' }), ['Spain']);
  assert.deepEqual(await shown({ ids: [ada], allOpen: true }), ['Spain', 'Ada']);

  // Step by step.
  const label = (r?: ViewRow) => r && (r.value ?? r.values.name);
  const nav = await people.navigate(design);
  const steps = [await nav.next(), await nav.next(), await nav.next(), await nav.current()];
  assert.deepEqual(steps.map(label), ['France', 'Spain', undefined, 'Spain']);
  assert.deepEqual([await nav.lastChild(), await nav.previousSibling(), await nav.parent()].map(label), ['Ben', 'Ada', 'Spain']);
  await nav.expandAll();
  const all = async (options: object) => {
    const found = [];
    for await (const row of nav.rows(options)) found.push(label(row));
    return found;
  };
  assert.deepEqual(await all({ backwards: true }), ['Ben', 'Ada', 'Spain', 'Cleo', 'France']);
  const inSpain = await nav.category(['Spain']);
  assert.deepEqual((await nav.children(inSpain)).map(label), ['Ada', 'Ben']);
  assert.deepEqual((await nav.categories({ from: 'G' })).map(label), ['Spain']);
  const [ben] = await nav.documents({ startsWith: 'b' }, inSpain);
  assert.deepEqual([ben?.path, ben?.siblings, ben?.isSelected], [['Spain'], 2, false]);
  await nav.select([ben!.entry], { withCategories: true });
  assert.equal((await nav.selection()).others.length, 2);
  assert.deepEqual(await all({ selectedOnly: true }), ['Spain', 'Ben']);
  await nav.setExpansion(await nav.expansion());
  assert.equal(label(await nav.goTo(ben!.place)), 'Ben');
  const abe = await people.create({ name: 'Abe', country: 'Spain', age: 5 });
  assert.deepEqual(await nav.update(), { added: 1, removed: 0 });
  assert.equal((await nav.current())?.place, '2.3');
  assert.equal((await nav.documentIds('people')).length, 4);
  assert.deepEqual((await nav.sorted([ben!.entry, { origin: 'people', id: abe }])).map((e) => e.id), [abe, ben!.id]);
  assert.deepEqual((await nav.rowsOf(ben!.entry)).map((r) => r.place), ['2.3']);
  assert.equal((await nav.root()).totals.age, 120);
  nav.close();
  const list = await people.merge(design, [['Spain'], ['France']]);
  const top = await list.page({ count: 3 });
  assert.deepEqual(top.rows.map(label), ['Abe', 'Ada', 'Ben']);
  assert.deepEqual((await list.page({ after: top.next })).rows.map(label), ['Cleo']);
  assert.equal(await list.count(), 4);
  assert.equal(label(await list.goToCursor(top.rows[1]!.cursor!)), 'Ada');
  list.close();
  await people.delete(abe);

  const both = { ...design, sources: [{ db: 'people' }, { db: 'guests' }] };
  await team.database('guests').create({ name: 'Gil', country: 'Spain', age: 1 });
  assert.deepEqual((await people.view(both, { category: 'Spain' })).rows.map((r) => r.origin), ['people', 'people', 'guests']);

  // Also from another tenant.
  const south = await Tenant.create(`${dir}/south`, { label: 'South', name: 'anna/south', password: 'secret' });
  await south.database('people').create({ name: 'Sam', country: 'Spain', age: 4 });
  const across = { ...design, sources: [{ db: 'people' }, { db: 'people', tenant: south.id, origin: 'south' }] };
  const [sum, ...rows] = (await people.view(across, { key: 'Spain', allOpen: true })).rows;
  assert.deepEqual([sum?.totals.age, rows.map((r) => r.origin)], [80, ['people', 'people', 'south']]);
  south.close();
  await assert.rejects(people.view(across), /not open/);

  // The page follows what changes.
  let stop = () => {};
  const page = new Promise<void>((seen, failed) => {
    stop = people.observeView(design, {}, ({ rows }) => rows.length === 3 && seen(), failed);
  });
  const dora = await people.create({ name: 'Dora', country: 'Peru', age: 1 });
  await page;
  stop();
  await people.delete(dora);

  await people.enableSearch(['name']);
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
  await people.addFile(ada, new Blob(['more']), { fileName: 'b.txt', mimeType: 'text/plain' });
  await people.removeFile(ada, file);
  assert.deepEqual((await people.files(ada)).map((f) => f.fileName), ['b.txt']);
  await team.pause();
  team.close();
});

test('a list on the screen', async (dir, assert: Assert) => {
  const team = await found(dir);
  const films = team.database<{ title: string }>('films');
  let shown: string[] | undefined;
  let times = 0;
  const stop = films.observe({ sortBy: [{ field: 'title' }] }, (rows: Doc<{ title: string }>[]) => {
    shown = rows.map((r) => r.fields.title);
    times++;
  });
  await until(assert, () => shown?.length === 0);
  await Promise.all(Array.from({ length: 100 }, (_, i) => films.create({ title: `Film ${100 + i}` })));
  await until(assert, () => shown?.length === 100);
  // Not once for each.
  assert.ok(times < 100, `${times}`);
  stop();
  stop();
  await films.create({ title: 'Unseen' });
  await new Promise((r) => setTimeout(r, 100));
  assert.equal(shown?.length, 100);

  const problems: unknown[] = [];
  const failing = films.observe({ filter: { kind: 'nonsense' } }, () => assert.fail(), (e) => problems.push(e));
  await until(assert, () => problems.length === 1);
  // It goes on trying.
  await films.create({ title: 'Another' });
  await until(assert, () => problems.length === 2);
  failing();
  // Stopped before it began.
  films.onChange(() => assert.fail())();
  team.close();
});

test('files in pieces', async (dir, assert: Assert) => {
  const team = await found(dir);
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
  assert.deepEqual(new Uint8Array(await new Blob(pieces as Uint8Array<ArrayBuffer>[]).arrayBuffer()), all.slice(100_000));
  file.close();
  assert.deepEqual(await films.readFile(film, id), all);
  team.close();
});

test('kinds of values', async (dir, assert: Assert) => {
  const team = await found(dir);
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

test('drafts', async (dir, assert: Assert) => {
  const team = await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const films = team.database('films');
  const alien = await films.create({ title: 'Alien', year: 1979 });
  const cats = await films.create({ title: 'Cats' });
  const seen = { set: { seen: true } };
  const many = await films.changeAll([{ id: alien, update: seen }, { id: 'none', update: seen }, { id: cats, update: seen }]);
  assert.deepEqual(many, { changed: [alien, cats], skipped: ['none'] });
  await films.delete(cats);
  assert.deepEqual(await films.undeleteAll([alien, cats]), { changed: [cats], skipped: [alien] });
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

test('more with documents', async (dir, assert: Assert) => {
  const team = await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const notes = team.database('notes');
  const mine = await notes.create({ title: 'Mine' }, { readers: [] });
  assert.deepEqual((await notes.readers(mine))!.map((r) => r.isDevice), [false]);
  await assert.rejects(notes.addReaders(mine, 'nobody/team'), /nobody/);
  const id = await notes.create({ title: 'One', state: atomic('new') });
  assert.equal(await notes.readers(id), undefined);

  await new Promise((r) => setTimeout(r, 5));
  const before = new Date();
  await new Promise((r) => setTimeout(r, 5));
  const seen = await notes.text(id, 'title');
  await notes.edit(id, (n) => n.set('state', atomic('done')), seen);
  await notes.edit(id, (n) => n.set('state', atomic('late')), seen);
  const [conflict] = await notes.conflicts(id);
  assert.deepEqual([conflict!.field, [...conflict!.values].sort()], ['state', ['done', 'late']]);
  await notes.update(id, { state: atomic('done') });
  assert.deepEqual(await notes.conflicts(id), []);
  assert.equal((await notes.asOf(before).document(id))!.state, 'new');
  await assert.rejects(notes.asOf(before).create({}));
  assert.equal(await notes.asOf(before, { confirmed: true }).document(id), undefined);

  const others = team.database('others');
  const copy = await notes.copy(id, others);
  assert.ok(copy !== id && (await others.document(copy))!.title === 'One');
  assert.equal(await notes.copy(id, others, { keepId: true, history: true }), id);
  const file = await notes.addFile(id, Uint8Array.of(1, 2, 3), { fileName: 'a.pdf', mimeType: 'application/pdf' });
  const again = team.database('again');
  assert.deepEqual(await again.importDocuments(await notes.exportDocuments([id])), [id]);
  assert.equal((await again.files(id))[0]!.size, 3);

  await notes.enableSearch([], { files: true });
  assert.equal(await notes.readFiles(() => Promise.reject(new Error('broken'))), 1);
  const read: string[] = [];
  const words = async (f: UnreadFile) => (read.push(f.fileName), `cucumber ${(await notes.readFile(f.docId, f.id)).length}`);
  assert.deepEqual([await notes.readFiles(words), await notes.readFiles(words), read], [0, 0, ['a.pdf']]);
  assert.deepEqual([read.length, (await notes.search('cucumber')).map((h) => h.id)], [1, [id]]);
  assert.equal(file.length > 0, true);
  team.close();
  await Tenant.delete(`${dir}/t`);
  assert.equal(await Tenant.exists(`${dir}/t`), false);
});

test('agents and history', async (dir, assert: Assert) => {
  const team = await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const deals = team.database('deals');
  assert.equal(await deals.historySetup(), undefined);
  await assert.rejects(deals.agentRuns());
  await deals.setHistorySetup({ fields: ['state', 'amount'], coalesceAgentRuns: true, retentionDays: 30 });
  const setup = (await deals.historySetup())!;
  assert.deepEqual([setup.fields, setup.confirmed, setup.coalesceAgentRuns, setup.retentionDays], [['state', 'amount'], false, true, 30]);

  const pause = () => new Promise((r) => setTimeout(r, 5));
  const from = new Date();
  const id = await deals.create({ state: atomic('open'), amount: 5 }, { idPrefix: 'deal' });
  await deals.create({ state: atomic('open') });
  assert.ok(id.startsWith('deal_'));
  await assert.rejects(deals.create({}, { idPrefix: 'Deal!' }));
  assert.deepEqual((await deals.query({ idPrefix: 'deal' })).map((d) => d.id), [id]);
  await pause();
  const agent = { via: 'mcp', tool: 'deals/close', model: 'large', runId: 'r1' };
  const draft = await team.createDraft();
  await draft.database('deals').asAgent(agent).edit(id, (d) => d.set('state', atomic('won')));
  await draft.commit();
  await pause();
  await deals.asAgent({ via: 'mcp', confirmed: true }).update(id, { amount: 7 });
  await assert.rejects(deals.asAgent({ via: '' }).create({}));
  const { changes } = await deals.history(id);
  assert.deepEqual(changes.map((c) => c.agent), [undefined, agent, { via: 'mcp', confirmed: true }]);

  const to = new Date(Date.now() + 1);
  const found = await deals.queryHistory({ docId: id, fields: ['state'] });
  assert.deepEqual([found.total, found.coverage, found.rows.map((r) => r.value)], [2, 'partial', ['open', 'won']]);
  const [open, won] = found.rows;
  assert.deepEqual([open!.validTo!.getTime(), won!.validTo, won!.agent], [won!.validFrom.getTime(), undefined, agent]);
  assert.equal(won!.by, 'cn=anna/o=team');
  const then = await deals.queryHistory({ time: { asOf: won!.validFrom }, docId: id, fields: ['state'] });
  assert.deepEqual(then.rows.map((r) => r.value), ['open']);
  const byAgents = await deals.queryHistory({ byAgent: true, newestFirst: true });
  assert.deepEqual(byAgents.rows.map((r) => r.value), [7, 'won']);

  const last = await deals.agentRuns({ limit: 1 });
  assert.deepEqual([last.runs[0]!.confirmed, last.runs[0]!.runId, last.runs.length], [true, undefined, 1]);
  const before = await deals.agentRuns({ after: last.next, from });
  assert.deepEqual(before.runs.map((r) => [r.runId, r.model, r.by, r.docs[0]!.docId]), [['r1', 'large', 'cn=anna/o=team', id]]);
  assert.equal(before.next, undefined);
  assert.ok(before.runs[0]!.from >= from && before.runs[0]!.docs[0]!.fields.includes('state'));

  const range = { from, to, idPrefix: 'deal' };
  const { values } = await deals.durations('state', range);
  assert.deepEqual(values.map((v) => [v.value, v.count, v.docs, v.totalMs > 0]).sort(), [['open', 1, 1, true], ['won', 1, 1, true]]);
  const { transitions } = await deals.transitions('state', range);
  assert.ok(transitions.some((t) => t.from === 'open' && t.to === 'won' && t.count === 1 && t.avgAfterMs! > 0));
  const trend = await deals.trend({
    ...range, filter: eq(field('state'), 'won'), bucket: 'day', groupBy: 'state', totals: { sum: { op: 'sum', field: 'amount' } },
  });
  const point = trend.points.at(-1)!;
  assert.deepEqual([point.key, point.count, point.totals.sum, point.end.getTime()], ['won', 1, 7, to.getTime()]);
  const { stats } = await deals.changeStats('agent', range);
  assert.deepEqual([stats[0]!.key, stats[0]!.changes], ['agent', 2]);
  assert.equal((await deals.changeStats('author', { ...range, limit: 1 })).stats[0]!.key, 'cn=anna/o=team');

  const first = await deals.scanEntries({ limit: 1 });
  const [entry] = first.entries;
  assert.deepEqual([first.more, entry!.by, entry!.receivedAt, entry!.author.includes('PUBLIC KEY')], [true, 'cn=anna/o=team', undefined, true]);
  const rest = await deals.scanEntries({ since: first.next });
  const mine = rest.entries.concat(first.entries).filter((e) => e.docId === id);
  assert.ok(!rest.more && mine.length === 3 && mine.every((e) => e.date >= from));
  assert.deepEqual((await deals.scanEntries({ since: rest.next })).entries, []);
  await deals.setHistorySetup(null);
  assert.equal(await deals.historySetup(), undefined);
  team.close();
});

test('vectors', async (dir, assert: Assert) => {
  const films = (await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' })).database('films');
  await films.create({ title: 'Cat', year: 1990, meaning: Float32Array.of(1, 0, 0.1) });
  await films.create({ title: 'Dog', year: 2000, meaning: Float32Array.of(1, 0.8, 0) });
  await films.create({ title: 'Car', year: 2010, meaning: [0, 1, 0] });
  await films.enableSearch([], { vectors: ['meaning'] });
  const near = { field: 'meaning', vector: Float32Array.of(1, 0, 0), limit: 2 };
  const found = await films.query({ near });
  assert.deepEqual(found.map((d) => d.fields.title), ['Cat', 'Dog']);
  assert.ok(Math.abs(found[0]!.nearness! - 0.995) < 0.01);
  assert.deepEqual((await films.query({ near, filter: gt(field('year'), 1995) })).map((d) => d.fields.title), ['Dog', 'Car']);
});

test('places', async (dir, assert: Assert) => {
  const sites = (await Tenant.create(`${dir}/t`, { label: 'Our team', name: 'anna/team', password: 'secret' })).database('sites');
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
  await sites.enableQueries(['at.y', 'at.x'], { indexes: [['lat', 'lng']] });
  assert.deepEqual(await titles({ geo: { around: { ...around, radius: 1000 } } }), ['Tower']);
  const map = { within: { south: -20, west: 170, north: 0, east: -170 }, fields: { lat: 'at.y', lng: 'at.x' } };
  assert.deepEqual(await titles({ geo: map }), ['Lagoon']);
});

test('documents that belong together', async (dir, assert: Assert) => {
  const team = await found(dir);
  const invoices = team.database('invoices');
  const acme = await team.database('customers').create({ name: 'Acme' });
  const invoice = await invoices.create({ total: 120, customer: acme });
  await invoices.create({ invoice, amount: 80 });
  const lines = "v.eq(v.field('invoice'), v.parentDocId())";
  const [row] = await invoices.query({
    filter: gt(field('total'), 100),
    include: {
      customer: { db: 'customers', cardinality: 'one', localKey: 'customer' },
      lines: { cardinality: 'many', filter: lines },
    },
    related: { sum: { filter: lines, totals: { open: { op: 'sum', field: 'amount' } } } },
  });
  const { customer, lines: all } = row!.includes!;
  assert.deepEqual([customer.fields.name, all.length, all[0].fields.amount], ['Acme', 1, 80]);
  assert.equal(row!.related!.sum.totals.open, 80);
});

/**
 * All ways into a tenant, at a server that runs already: see interop/joining.sh. `user` is the identity file of somebody who may create
 * tenants there.
 */
cases.set('databases on this device', async (dir, assert) => {
  const at = `${dir}/tenant`;
  const team = await Tenant.create(at, { label: 'Our team', name: 'anna/team', password: 'secret' });
  const here = async () => (await team.databases()).map((d) => [d.name, d.unsent]);
  assert.deepEqual(await here(), []);
  const id = await team.database('notes').create({ title: 'Milk' });
  await team.database('films').create({ title: 'Sea' });
  assert.deepEqual(await here(), [['films', 1], ['notes', 1]]);
  await assert.rejects(team.deleteDatabase('notes'), /not on the server/);
  await assert.rejects(team.deleteDatabase('directory', { unsentToo: true }));
  await team.deleteDatabase('notes', { unsentToo: true });
  assert.deepEqual(await here(), [['films', 1]]);
  assert.equal(await team.database('notes').document(id), undefined);
  await team.database('notes').create({ title: 'New' });
  assert.deepEqual(await here(), [['films', 1], ['notes', 1]]);
  await assert.rejects(team.deleteFromDevice(), /administrator/);
  await team.deleteFromDevice({ anyway: true });
  await assert.rejects(team.database('films').create({ title: 'Late' }));
  team.close();
  assert.equal(await Tenant.exists(at), false);
  const next = await Tenant.create(at, { label: 'Next', name: 'anna/team', password: 'secret' });
  assert.deepEqual(await next.databases(), []);
  next.close();
});

export async function waysIn(dir: string, assert: Assert, url: string, user: { file: string; password: string }): Promise<void> {
  const enter = async (at: string, server?: string): Promise<Tenant> => {
    for (let i = 0; i < 30; i++) {
      const team = await Tenant.enter(at, { password: 'secret', server });
      if (team) return team;
      await new Promise((ok) => setTimeout(ok, 3000));
    }
    throw new Error(`nobody let ${at} in`);
  };
  const ask = (at: string, name: string, device: string) => Tenant.requestToJoin(at, { name, password: 'secret', device });
  const titles = async (team: Tenant) => {
    const { refused } = await team.sync(['notes']);
    assert.equal(refused, 0);
    return (await team.database('notes').query({ sortBy: [{ field: 'title' }] })).map((r) => r.fields.title);
  };
  const add = async (team: Tenant, title: string) => {
    await team.database('notes').create({ title });
    assert.equal((await team.sync(['notes'])).refused, 0);
  };
  const anna = await Tenant.create(`${dir}/anna`, { label: 'Our team', name: 'Anna Smith/Acme', password: 'secret' });
  await anna.publish(url, user);
  await add(anna, 'A');

  // A device of her own, without an administrator.
  const request = await ask(`${dir}/tablet`, 'Anna Smith/Acme', 'Tablet');
  assert.equal(await Tenant.waitingRequest(`${dir}/tablet`), request);
  const seen = await anna.readRequest(request);
  assert.deepEqual([seen.device, seen.isOwnName, seen.code], ['Tablet', true, await Tenant.waitingCode(`${dir}/tablet`)]);
  assert.ok(await anna.canAddDevices());
  await anna.addOwnDevice(request);
  const tablet = await enter(`${dir}/tablet`, url);
  assert.ok((await tablet.isApproved()) && !tablet.isAdmin);
  assert.deepEqual(await titles(tablet), ['A']);
  await add(tablet, 'B');
  const [own, ...more] = await anna.ownDevices();
  assert.deepEqual([own!.label, own!.code, more.length], ['Tablet', tablet.deviceCode, 0]);

  // Somebody else: the administrator lets them in, and they add a device themselves.
  const from = await ask(`${dir}/ben`, 'Ben Miller/Acme', 'Phone');
  await assert.rejects(anna.addOwnDevice(from), /Ben Miller/);
  await anna.decideRequest(await anna.readRequest(from), true);
  const ben = await enter(`${dir}/ben`, url);
  assert.deepEqual(await titles(ben), ['A', 'B']);
  await ben.addOwnDevice(await ask(`${dir}/ben-2`, 'Ben Miller/Acme', 'Tablet'));
  const second = await enter(`${dir}/ben-2`, url);
  assert.deepEqual(await titles(second), ['A', 'B']);
  // Browsers run nothing without a page.
  const canFetch = typeof document === 'undefined';
  const key = canFetch ? await ben.fetchKey() : '';
  await add(second, 'C');
  if (canFetch) {
    // Without the password.
    const some = await Tenant.fetchInBackground(`${dir}/ben`, { key, seconds: 20 });
    assert.deepEqual([some.complete, some.databases.map((d) => [d.name, d.changes > 0])], [true, [['notes', true]]]);
    assert.deepEqual((await Tenant.fetchInBackground(`${dir}/ben`, { key: await ben.fetchKey(key) })).databases, []);
    await assert.rejects(Tenant.fetchInBackground(`${dir}/ben`, { key: '{}' }));
    await ben.stopFetching();
  }

  // With a link for one person.
  const link = await anna.invite({ person: 'Cleo Jones/Acme' });
  await Tenant.askToJoin(`${dir}/cleo`, { link, name: 'Cleo Jones/Acme', password: 'secret', device: 'Phone' });
  const [waiting, ...others] = await anna.joinRequests();
  assert.deepEqual([waiting!.name, waiting!.isProven, waiting!.problems, others.length], ['cn=Cleo Jones/o=Acme', true, [], 0]);
  await anna.decideRequest(waiting!, true);
  const cleo = await enter(`${dir}/cleo`);
  await add(cleo, 'D');
  for (const team of [cleo, ben, anna, tablet]) assert.deepEqual(await titles(team), ['A', 'B', 'C', 'D']);

  // What nobody keeps. Whoever does not listen yet hears nothing, so it is said until somebody does.
  const live = anna.database('notes').live();
  const heard: LiveMessage[] = [];
  const echoes: LiveMessage[] = [];
  const stop = ben.database('notes').live().onMessage((m) => heard.push(m));
  const stopOwn = live.onMessage((m) => echoes.push(m));
  for (let i = 0; i < 100 && heard.length === 0; i++) {
    await live.send('typing', { room: 'lobby' });
    await new Promise((ok) => setTimeout(ok, 300));
  }
  const { date, ...said } = heard[0]!;
  assert.deepEqual(said, { from: 'cn=Anna Smith/o=Acme', kind: 'typing', data: { room: 'lobby' } });
  assert.ok(Math.abs(date.getTime() - Date.now()) < 60_000 && echoes.length === 0);
  await live.send('done');
  for (let i = 0; i < 100 && heard.at(-1)!.kind !== 'done'; i++) await new Promise((ok) => setTimeout(ok, 50));
  assert.deepEqual([heard.at(-1)!.kind, heard.at(-1)!.data], ['done', null]);
  stop();
  stopOwn();
  await assert.rejects(live.send(''), /type/);

  // The administrator's key in parts.
  assert.equal((await anna.adminKey.state()).access, 'whole');
  const mine = (await anna.administration.members()).find((m) => m.isMe)!.devices;
  const phone = mine.find((d) => d.isThis)!;
  assert.deepEqual([mine.filter((d) => !d.isThis).map((d) => d.addedBy), phone.addedBy ?? null], [[phone.id], null]);
  await assert.rejects(anna.adminKey.share([]));
  const sheet = await anna.adminKey.share(mine);
  assert.ok(sheet.devices.length === 2 && sheet.devices.includes('Tablet'));
  await anna.adminKey.lock();
  assert.ok((await anna.adminKey.state()).access === 'locked' && anna.isAdmin);
  await tablet.sync();
  await tablet.adminKey.ask('Let Dora in');
  await anna.sync();
  const [asked, ...none] = await anna.adminKey.requests();
  assert.deepEqual([asked!.device, asked!.reason, none.length], ['Tablet', 'Let Dora in', 0]);
  await anna.adminKey.answer(asked!, true);
  await tablet.sync();
  const open = await tablet.adminKey.state();
  assert.deepEqual([open.access, open.devices], ['open', sheet.devices]);
  assert.ok(open.openUntil!.getTime() > Date.now());
  await tablet.adminKey.lock();
  assert.equal((await tablet.adminKey.askAndWait('Nobody looks', { timeout: 200 })).access, 'asked');
  const answer = tablet.adminKey.askAndWait('Once more');
  for (let is = false; !is; ) {
    await anna.sync();
    const request = (await anna.adminKey.requests()).find((r) => r.reason === 'Once more');
    if (request) await anna.adminKey.answer(request, false);
    is = !!request;
  }
  assert.equal((await answer).access, 'refused');
  await anna.adminKey.open(sheet.code);
  assert.equal((await anna.adminKey.state()).access, 'open');
  // All devices are lost, and two people help.
  assert.equal(await anna.recovery.contacts(), undefined);
  await anna.recovery.setContacts(['Ben Miller/Acme', 'Cleo Jones/Acme']);
  const { hasContacts, hasSheet, isProtected } = await anna.recovery.protection();
  assert.deepEqual([hasContacts, hasSheet, isProtected], [true, false, true]);
  for (const team of [ben, cleo]) await team.sync();
  assert.deepEqual(await ben.recovery.peopleToHelp(), ['cn=Anna Smith/o=Acme']);
  const help = [await ben.recovery.help('Anna Smith/Acme'), await cleo.recovery.help('Anna Smith/Acme')];
  const back =
    (await Tenant.recover(`${dir}/back`, { password: 'secret', device: 'New phone', help })) ?? (await enter(`${dir}/back`));
  assert.deepEqual(await titles(back), ['A', 'B', 'C', 'D']);
  const contacts = await back.recovery.contacts();
  assert.ok(contacts!.names.length === 2 && contacts!.isActive && Date.now() - contacts!.date.getTime() < 600_000);
  await back.recovery.removeContacts();
  assert.equal(await back.recovery.contacts(), undefined);
  // All devices are lost again, and there is a sheet of paper.
  const printed = [{ text: await back.recovery.createSheet({ password: 'my first school' }), password: 'my first school' }];
  assert.ok((await back.recovery.protection()).hasSheet);
  const byPaper = { password: 'secret', device: 'By paper', help: printed };
  const paper = (await Tenant.recover(`${dir}/paper`, byPaper)) ?? (await enter(`${dir}/paper`));
  assert.deepEqual(await titles(paper), ['A', 'B', 'C', 'D']);
  await paper.recovery.removeSheets();
  assert.ok(!(await paper.recovery.protection()).hasSheet);
  paper.close();
  back.close();

  // Groups and rights.
  const { administration } = anna;
  await administration.addToGroup('Editors', ['Ben Miller/Acme']);
  assert.deepEqual(await administration.groups(), [{ name: 'editors', members: ['cn=Ben Miller/o=Acme'] }]);
  assert.equal(await administration.access(), undefined);
  await administration.setAccess({ create: true, change: false, delete: false, undelete: false, read: true, readOthers: true });
  const conditions = [{ key: 'title', op: 'equals' as const, value: 'A' }];
  const rule = await administration.setRule({ operation: 'change', database: 'notes', allow: true, groups: ['Editors'], conditions });
  const [stored] = await administration.rules();
  assert.deepEqual([stored!.id, stored!.groups, stored!.conditions], [rule, ['Editors'], conditions]);
  assert.equal(await administration.setRule(stored!), rule);
  await assert.rejects(cleo.administration.deleteRule(rule), /administrator/);
  for (const team of [anna, ben, cleo]) await team.sync(['notes']);
  const [first] = await anna.database('notes').query({ sortBy: [{ field: 'title' }] });
  const may = (team: Tenant, title: string) => team.database('notes').can('change', { id: first!.id, fields: { title } });
  assert.deepEqual([await may(ben, 'A'), await may(cleo, 'A'), await cleo.database('notes').can('create')], [true, false, true]);
  await assert.rejects(cleo.database('notes').update(first!.id, { title: 'Z' }));
  await administration.clearAccess();
  // Somebody leaves.
  await administration.removeMember('Cleo Jones/Acme', { wipe: true });
  const left = (await administration.members()).find((m) => m.name === 'cn=Cleo Jones/o=Acme');
  assert.deepEqual([left!.isMe, left!.devices.map((d) => [d.label, d.isRemoved, d.shallWipe])], [false, [['Phone', true, true]]]);
  await anna.sync();
  await assert.rejects(cleo.sync());
  assert.ok(!(await Tenant.exists(`${dir}/cleo`)));

  // A device is taken back.
  await ben.removeOwnDevice((await ben.ownDevices())[0]!);
  await ben.sync();
  assert.deepEqual(await ben.ownDevices(), []);
  await assert.rejects(second.sync(['notes']));
  for (const team of [anna, tablet, ben, second, cleo]) team.close();
}

/** What administrators can do beyond that, and links for guests. As the last one. */
export async function moreForAdministrators(dir: string, assert: Assert, url: string, user: { file: string; password: string }): Promise<void> {
  const anna = await Tenant.create(`${dir}/anna`, { label: 'Our team', name: 'Anna Smith/Acme', password: 'secret' });
  await anna.publish(url, user);
  const join = async (at: string, name: string): Promise<Tenant> => {
    const request = await Tenant.requestToJoin(`${dir}/${at}`, { name, password: 'secret', device: 'Laptop' });
    await anna.decideRequest(await anna.readRequest(request), true);
    await anna.sync();
    for (let i = 0; i < 30; i++) {
      const team = await Tenant.enter(`${dir}/${at}`, { password: 'secret', server: url });
      if (team) return team;
      await new Promise((ok) => setTimeout(ok, 3000));
    }
    throw new Error(`nobody let ${name} in`);
  };
  const ben = await join('ben', 'Ben Miller/Acme');
  const cleo = await join('cleo', 'Cleo Jones/Acme');
  const sync = async (...databases: string[]) => {
    for (const team of [anna, ben, cleo, anna]) await team.sync(databases);
  };
  const { administration, keys, provisioning, guests } = anna;

  // Another administrator.
  const request = await ben.administration.requestToBeAdmin({ device: 'Laptop', password: 'secret' });
  const asked = await administration.readAdminRequest(request);
  assert.deepEqual([asked.name, asked.label, asked.code.length > 3], ['cn=Ben Miller/o=Acme', 'Laptop', true]);
  await administration.addAdmin(request);
  await sync();
  assert.deepEqual([(await ben.adminKey.state()).isFounder, (await anna.adminKey.state()).isFounder], [false, true]);
  await ben.administration.addToGroup('Sales', ['Cleo Jones/Acme']);
  const admin = (await administration.admins())[0]!;
  assert.deepEqual([admin.name, admin.status, admin.until, admin.from.getTime() > 1e12], ['cn=Ben Miller/o=Acme', 'active', undefined, true]);
  await administration.endAdmin(admin);
  assert.equal((await administration.admins())[0]!.status, 'ended');
  await administration.resumeAdmin(admin);

  // A key for some.
  await keys.create('board', { title: 'The board', people: ['Ben Miller/Acme'] });
  const secret = await anna.database('notes').create({ title: 'Secret' }, { key: 'board' });
  await anna.database('notes').create({ title: 'Open' });
  await sync('notes');
  const count = async (team: Tenant) => (await team.database('notes').query()).length;
  assert.deepEqual([await count(ben), await count(cleo)], [2, 1]);
  const key = (await keys.all())[0]!;
  assert.deepEqual([key.id, key.title, key.comment, key.people.length, key.isHere], ['board', 'The board', undefined, 2, true]);
  await keys.share('board', ['Cleo Jones/Acme']);
  await keys.unshare('board', ['Ben Miller/Acme']);
  await sync('notes');
  assert.equal(await count(cleo), 2);
  await administration.setAccess({ create: true, change: true, delete: true, undelete: true, read: true, readOthers: true });
  await keys.setForDatabase('minutes', 'board');
  assert.equal(await keys.ofDatabase('minutes'), 'board');
  await keys.setForDatabase('minutes', undefined);
  await keys.delete('board');
  assert.deepEqual([(await keys.all()).map((k) => k.isShared), await keys.ofDatabase('minutes')], [[false], undefined]);

  // One that somebody made without an administrator, in a file.
  const chat = cleo.database('chat');
  await cleo.keys.createLocal('diary');
  await chat.create({ text: 'Dear diary' }, { key: 'diary' });
  await cleo.keys.renew('diary');
  const file = await cleo.keys.exportKeys(['diary'], 'pass');
  assert.equal(await ben.keys.importKeys(file, 'wrong').catch(errorKind), 'wrongPassword');
  assert.deepEqual(await ben.keys.importKeys(file, 'pass'), ['diary']);
  const talk = async (team: Tenant) => (await team.database('chat').query()).length;
  const syncChat = async () => {
    await sync('chat');
    await sync('chat');
  };
  await syncChat();
  assert.deepEqual([await talk(anna), await talk(ben)], [0, 1]);
  // Only with its first version.
  const [renewed, made] = (await ben.keys.all()).find((k) => k.id === 'diary')!.versions as [KeyVersion, KeyVersion];
  assert.ok(renewed.created! >= made.created! && made.added! >= made.created!);
  const single = await ben.keys.exportVersion('diary', made.id, 'pass');
  await ben.keys.removeVersion('diary', made.id);
  assert.equal(await talk(ben), 0);
  await ben.keys.importKeys(single, 'pass');
  assert.equal(await talk(ben), 1);
  await ben.keys.removeLocal('diary');
  assert.equal(await talk(ben), 0);

  // The members of a chat.
  const group = await chat.create({ name: 'Lunch' }, { readers: [] });
  const first = await chat.create({ text: 'One' }, { readersOf: group });
  await assert.rejects(chat.addReadersWithoutHistory(group, 'Ben Miller/Acme'), /snapshot/);
  await administration.setRule({ operation: 'snapshot', database: 'chat', allow: true, everyone: true });
  await syncChat();
  await chat.addReadersWithoutHistory(group, 'Ben Miller/Acme');
  await syncChat();
  assert.equal(await talk(ben), 1);
  assert.equal((await chat.readers(first))!.filter((r) => !r.seesHistory).length, 1);
  await ben.database('chat').create({ text: 'Two' }, { readersOf: group, idPrefix: 'msg' });
  await chat.revealHistory(group, 'Ben Miller/Acme');
  await syncChat();
  assert.deepEqual([await talk(ben), await talk(anna)], [3, 0]);
  assert.deepEqual([await ben.database('chat').readersOf(first), await chat.readersOf(group)], [group, undefined]);
  await chat.removeReaders(group, 'Ben Miller/Acme');
  await chat.renewReadersKey(group);
  assert.equal(await chat.repairReaders(group), false);
  await chat.create({ text: 'Three' }, { readersOf: group });
  await syncChat();
  // The messages stay, the document of the chat goes.
  assert.equal(await talk(ben), 2);

  // Erased everywhere.
  await administration.purge('notes', [secret], { reason: 'By mistake' });
  const purge = (await administration.purges())[0]!;
  assert.deepEqual([purge.documents, purge.reason, purge.date.getTime() > 1e12], [[secret], 'By mistake', true]);
  await sync('notes');
  assert.deepEqual([await count(anna), await count(cleo)], [1, 1]);

  // Links for guests.
  assert.equal(await guests.access(), undefined);
  await guests.setAccess({ maxDays: 90, maxBytes: 25_000_000 });
  assert.equal((await guests.access())?.maxDays, 90);
  const report = await anna.database('notes').create({ title: 'Report' });
  await anna.database('notes').addFile(report, Uint8Array.from([72, 105]), { fileName: 'a.txt', mimeType: 'text/plain' });
  const options = { name: 'Anna', pin: '4711', days: 14, limit: 5 };
  const { link } = await guests.createReadLink('notes', report, options);
  const info = await Guests.read(`https://example.org/guest#${link}`);
  assert.deepEqual([info.name, info.isUpload], ['Anna', false]);
  const refused = await Guests.open(link, { pin: '0000' }).then(
    () => undefined,
    (e) => e,
  );
  assert.ok(refused instanceof GuestRefused && errorKind(refused) === 'linkRefused' && !refused.isLocked && refused.attemptsLeft! > 0);
  const content = await Guests.open(link, { pin: '4711' });
  assert.deepEqual([content.fields.title, content.files[0]!.fileName, [...content.files[0]!.data]], ['Report', 'a.txt', [72, 105]]);
  const upload = await guests.createUploadLink('gfolders_in', { ...options, readers: ['Ben Miller/Acme'] });
  const files = [{ fileName: 'b.bin', data: new Uint8Array(100_000).fill(200) }];
  const sent = await Guests.send(upload.link, { pin: '4711', type: 'application', fields: { title: 'From outside' }, files });
  await sync('gfolders_in');
  const inbox = ben.database('gfolders_in');
  const got = await inbox.document(sent);
  assert.deepEqual([got?.title, got?.type], ['From outside', 'application']);
  assert.equal((await inbox.files(sent))[0]!.size, 100_000);
  const mine = (await guests.links()).find((l) => l.isUpload)!;
  assert.deepEqual([mine.id, mine.isRevoked, mine.until.getTime() > Date.now()], [upload.id, false, true]);
  assert.equal((await guests.usage(mine))?.documents, 1);
  await guests.setPin(mine, '0815');
  await assert.rejects(Guests.send(upload.link, { pin: '4711', type: 'application', fields: {} }));
  await guests.revoke(mine);
  assert.ok((await guests.links()).some((l) => l.isUpload && l.isRevoked));

  // What programs do.
  const audience = { groups: ['Sales'] };
  await provisioning.publishApp({ id: 'crm', title: 'Customers', data: { url: 'https://example.org' }, audience });
  await provisioning.publishSyncSetup({ id: 'sales', databases: ['customers'], isRequired: true, audience });
  await provisioning.setService('llm', { denyUse: true });
  await administration.setGroupMail('Sales', 'sales@example.org');
  const mailbox = await administration.createTeamMailbox('Sales');
  await sync();
  assert.deepEqual([(await provisioning.apps())[0]!.data, await provisioning.myApps()], [{ url: 'https://example.org' }, []]);
  assert.deepEqual((await cleo.provisioning.myApps()).map((a) => a.title), ['Customers']);
  assert.deepEqual(await cleo.provisioning.myDatabases(), [{ database: 'customers', isRequired: true }]);
  assert.equal((await cleo.provisioning.service('llm'))?.denyUse, true);
  assert.deepEqual(await cleo.administration.groupMails(), [{ group: 'sales', address: 'sales@example.org' }]);
  assert.deepEqual(await cleo.administration.teamMailboxes(), [{ group: 'sales', id: mailbox }]);
  const setup = (await provisioning.syncSetups())[0]!;
  await provisioning.publishSyncSetup({ ...setup, isRequired: false });
  await provisioning.withdrawSyncSetup('sales');
  await provisioning.withdrawApp('crm');
  await provisioning.setService('llm', undefined);
  await administration.setGroupMail('Sales', undefined);
  await administration.removeTeamMailbox('Sales');
  assert.deepEqual([await provisioning.apps(), await provisioning.syncSetups(), await administration.teamMailboxes()], [[], [], []]);
  assert.equal(await provisioning.service('llm'), undefined);

  // Servers and databases.
  const server = (await administration.trustedServers())[0]!;
  await administration.distrustServer(server);
  assert.deepEqual(await administration.trustedServers(), []);
  await administration.trustServer(url);
  await administration.setAllowedDatabases(['notes']);
  assert.deepEqual(await administration.allowedDatabases(), ['notes']);
  await assert.rejects(anna.database('other').create({}));
  await administration.setAllowedDatabases(undefined);
  assert.equal(await administration.allowedDatabases(), undefined);
  for (const team of [anna, ben, cleo]) team.close();
}
