import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import * as React from 'react';
import { Tenant, and, atomic, contains, eq, field, gt, type Database, type Doc } from '../src/index.ts';
import { useQuery } from '../src/react.ts';

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
async function until(what: string, done: () => boolean | Promise<boolean>) {
  for (let i = 0; i < 200; i++) {
    if (await done()) return;
    await wait(100);
  }
  throw new Error(`not in time: ${what}`);
}
const userConfirmed = async (device: string, code: string) => !!device && !!code;
let bar = 0, hasButton = false;
const setBar = (part: number) => void (bar = part);
const showEditButton = () => void (hasButton = true);

/** React without a screen: draws a component with `useState` and `useEffect` until `stop`. */
function draw<T>(component: () => T, shown: (result: T) => void): () => void {
  const states: unknown[] = [], effects: { on?: unknown[]; end?: (() => void) | void }[] = [];
  let ended = false;
  const once = () => {
    if (ended) return;
    let s = 0, e = 0;
    const later: (() => void)[] = [];
    const inside = (React as any).__CLIENT_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE;
    inside.H = {
      useState: (first: unknown) => {
        const i = s++;
        if (!(i in states)) states[i] = first;
        return [states[i], (next: unknown) => { states[i] = typeof next === 'function' ? next(states[i]) : next; once(); }];
      },
      useEffect: (run: () => (() => void) | void, on: unknown[]) => {
        const effect = (effects[e++] ??= {});
        if (effect.on?.every((x, i) => Object.is(x, on[i]))) return;
        later.push(() => { effect.end?.(); effect.on = on; effect.end = run(); });
      },
    };
    try { shown(component()); } finally { inside.H = null; }
    for (const run of later) run();
  };
  once();
  return () => { ended = true; for (const effect of effects) effect.end?.(); };
}

test('the snippets', { timeout: 400_000 }, async () => {
  const server = process.env.MINDOODB_SERVER_URL!;
  const identityFile = readFileSync(process.env.MINDOODB_SERVER_USER!, 'utf8'), identityPassword = process.env.MINDOODB_SERVER_PASSWORD!;
  const root = mkdtempSync(join(tmpdir(), 'mindoodb')), password = 'secret';
  const titles = async (db: Database) => (await db.query()).map((row) => row.fields.title);
  {
    const directory = `${root}/team`;
    //@ create
    assert.ok(team.isAdmin);
    team.close();
  }
  let opened = false;
  {
    const directory = `${root}/team`;
    //@ open
    //@@ \n} ==> \n  opened = team.isAdmin;\n  team.close();\n}
  }
  assert.ok(opened);
  const team = await Tenant.open(`${root}/team`, { password });
  {
    //@ publish
  }
  await team.database('shopping').create({ title: 'Milk' });
  await team.sync(['shopping']);
  let theLink = '';
  {
    //@ invite
    theLink = link;
  }
  {
    const directory = `${root}/ben`, link = theLink;
    //@ ask
    assert.deepEqual((await team.joinRequests()).map((r) => r.code), [code]);
  }
  {
    //@ approve
    assert.deepEqual(await team.joinRequests(), []);
  }
  let ben!: Tenant;
  {
    const directory = `${root}/ben`;
    //@ enter
    ben = team!;
  }
  assert.deepEqual(await titles(ben.database('shopping')), ['Milk']);
  let carla!: Tenant;
  {
    const directory = `${root}/carla`;
    //@ request
    //@@ Ben Miller ==> Carla Jones
    carla = bens!;
    assert.ok(await carla.isApproved());
  }
  let theSheet = '';
  {
    const directory = `${root}/tablet`, phone = team;
    //@ device
    assert.ok(await tablet!.isApproved());
    assert.deepEqual((await phone.ownDevices()).map((d) => d.label), ["Anna's tablet"]);
    const printPage = (code: string) => void (theSheet = code);
    await (async (tablet: Tenant) => {
      //@ shareAdminKey
      await tablet.sync();
      //@ openAdminKey
      //@@ // On the phone, after a sync. ==> await phone.sync();\n//
      //@@ // On the tablet, after a sync: ==> await tablet.sync();
      assert.equal((await tablet.adminKey.state()).access, 'open');
      await tablet.sync();
      await phone.sync();
    })(tablet!);
    tablet!.close();
  }
  await team.adminKey.open(theSheet);
  {
    const phone = team;
    //@ removeDevice
    assert.deepEqual(await phone.ownDevices(), []);
  }
  {
    const anna = team;
    for (const t of [carla, ben, anna]) await t.sync(); // brings the public keys of the two
    //@ contacts
    //@@ 'Cleo Jones/Acme', 'Dora Lee/Acme' ==> 'Carla Jones/Acme'
    for (const t of [carla, ben]) await t.sync();
    const { text: textOfBen, password: passwordOfBen } = await ben.recovery.help('Anna Smith/Acme');
    const { text: textOfCleo, password: passwordOfCleo } = await carla.recovery.help('Anna Smith/Acme');
    const directory = `${root}/back`;
    //@ comeBack
    assert.ok(await back!.isApproved());
    back!.close();
    await team.sync();
  }
  {
    await wait(62_000); // the server lets an address ask ten times in a minute
    const sheetPassword = 'my first school', printPageAll: string[] = [];
    let printedCode = theSheet, sheetText = '';
    const printPage = (code: string) => void printPageAll.push(code);
    {
      const anna = team, directory = `${root}/fromSheet`;
      //@ recoverySheet
      sheetText = printPageAll.pop()!;
      assert.ok(await back!.isApproved());
      back!.close();
    }
    await team.sync();
    // Two came back that nobody uses. `share` would ask about them. The other ones here are the rescue devices.
    for (const d of await team.ownDevices()) if (d.label.startsWith("Anna's new")) await team.removeOwnDevice(d);
    const device = async (at: string, label: string) => Tenant.requestToJoin(`${root}/${at}`, { name: 'Anna Smith/Acme', password, device: label });
    await team.addOwnDevice(await device('tablet2', "Anna's tablet"));
    const tablet = (await Tenant.enter(`${root}/tablet2`, { password, server }))!;
    await tablet.sync();
    {
      //@ openWithSheet
      assert.equal((await tablet.adminKey.state()).access, 'locked');
    }
    const phone = team;
    await phone.adminKey.lock();
    {
      const request = await device('laptop', "Anna's laptop");
      //@ laterDevice
      assert.ok(devices.includes("Anna's laptop") && !devices.includes("Anna's phone") && printPageAll.length === 0);
    }
    const laptop = (await Tenant.enter(`${root}/laptop`, { password, server }))!;
    await laptop.sync();
    assert.equal((await laptop.adminKey.state()).access, 'locked');
    await phone.adminKey.lock();
    {
      //@ lostDevice
      assert.ok(sheet.devices.includes("Anna's laptop") && !sheet.devices.includes("Anna's tablet"));
      printedCode = sheet.code;
    }
    await assert.rejects(tablet.sync());
    {
      await wait(62_000);
      const directory = `${root}/lost`;
      let state = '';
      //@ adminBack
      //@@ open(printedCode); ==> open(printedCode);\n  state = (await phone.adminKey.state()).access;\n  phone.close();
      assert.equal(state, 'open');
    }
    tablet.close(); laptop.close();
    await team.sync();
    await team.adminKey.open(printedCode);
  }

  {
    //@ write
    assert.deepEqual([note?.title, (await notes.document(id))?.done], ['Milk', true]);
  }
  {
    const films = team.database('films'), id = await films.create({ title: 'The Sea' });
    //@ edit
    const film = (await films.document(id)) as any;
    assert.deepEqual([film.likes, film.tags, film.cast.lead], [1, ['blue'], 'Eva']);
  }
  {
    const notes = team.database('live'), lists: number[] = [];
    await notes.create({ title: 'Milk', done: false });
    const stop = draw(() => {
      //@ live
      return rows;
    }, (rows) => lists.push(rows.length));
    await until('the first list', () => lists.at(-1) === 1);
    await notes.create({ title: 'Bread', done: false });
    await until('the second list', () => lists.at(-1) === 2);
    stop();
  }
  {
    await ben.database('shopping').create({ title: 'Tea' });
    await ben.sync(['shopping']);
    //@ sync
    assert.deepEqual([bar, result.received > 0, (await titles(team.database('shopping'))).length], [1, true, 2]);
    await wait(1000);
    await ben.database('shopping').create({ title: 'Jam' });
    await ben.sync(['shopping']);
    await until('the news of the server', async () => (await titles(team.database('shopping'))).length === 3);
    stop();
  }
  {
    const trips = team.database('trips'), trip = await trips.create({ title: 'Lisbon' });
    const picked = { uri: `file://${root}/picked.jpg` }, cache = root;
    writeFileSync(`${root}/picked.jpg`, 'a picture');
    //@ files
    assert.equal(readFileSync(`${cache}/tram.jpg`, 'utf8'), 'a picture');
  }
  {
    const id = await team.database('deals').create({ state: atomic('open'), amount: 2000 });
    const run = 'r1';
    //@ agents
    assert.deepEqual(changes.map((c) => c.agent), [undefined, agent]);
    //@ fieldHistory
    assert.deepEqual([rows.length, values.length, transitions.length, points.at(-1)!.totals.sum, stats[0]!.changes], [0, 2, 2, 2000, 1]);
    assert.deepEqual((await deals.agentRuns()).runs.map((r) => r.runId), ['r1']);
  }
  {
    const id = await team.database('products').create({ title: 'Pen', price: 10 });
    //@ drafts
    assert.equal((await team.database('products').document(id))?.price, 12);
  }
  {
    const db = team.database('cinema');
    for (const [title, likes] of [['The Sea', 1], ['Deep sea', 12], ['By the sea', 30], ['Land', 40]]) await db.create({ title, likes });
    //@ query
    assert.deepEqual(films.map((film) => film.fields.title), ['By the sea', 'Deep sea']);
  }
  {
    for (const amount of [1, 3]) await team.database('orders').create({ region: 'North', amount });
    //@ aggregate
    assert.deepEqual(groups[0]!.totals, { revenue: 4, average: 2 });
  }
  {
    const db = team.database('papers');
    await db.create({ title: 'Invoice 1', open: true });
    await db.create({ title: 'Letter', text: 'with an invoice', open: false });
    await db.create({ title: 'Card', open: true });
    //@ search
    assert.deepEqual([hits.length, open.map((row) => row.fields.title)], [2, ['Invoice 1']]);
  }
  {
    const people = team.database('people');
    for (const [name, country, age] of [['Eva', 'France', 30], ['Luc', 'France', 40], ['Ana', 'Spain', 20]]) await people.create({ name, country, age });
    //@ view
    assert.deepEqual(closed.rows.map((row) => [row.value, row.totals.age]), [['France', 70], ['Spain', 20]]);
    assert.deepEqual([open.rows.length, open.rows[2]!.values.name], [3, 'Ana']);
    //@ rows
    assert.equal(page.rows.length, 5);
  }
  {
    const customer = await team.database('customers').create({ name: 'Acme' });
    const invoice = await team.database('invoices').create({ type: 'invoice', customer });
    await team.database('invoices').create({ type: 'line', invoice });
    //@ related
    assert.deepEqual([found.length, found[0].includes?.customer.fields.name, found[0].includes?.lines.length], [1, 'Acme', 1]);
  }
  {
    const db = team.database('meaning'), numbers = new Float32Array([1, 0, 0.5]), question = new Float32Array([1, 0.1, 0.4]);
    //@ near
    assert.deepEqual(found.map((row) => row.fields.title), ['Sea']);
  }
  {
    const db = team.database('map');
    await db.create({ title: 'Tower', lat: 52.5208, lng: 13.4094 });
    await db.create({ title: 'Open', open: true, lat: 52.521, lng: 13.41 });
    //@ map
    assert.deepEqual([near.map((row) => row.fields.title), onMap.length], [['Open'], 2]);
  }
  {
    const db = team.database('past'), id = await db.create({ title: 'Milk', open: true });
    await wait(30);
    const mark = Date.now();
    await wait(30);
    await db.update(id, { title: 'Ruined' });
    {
      //@ history
      assert.deepEqual([changes.length, next], [2, null]);
      const change = changes[0]!;
      await db.delete(id);
      {
        //@ version
        assert.equal(before?.title, 'Milk');
      }
      //@ restore
      assert.equal((await db.document(id))?.title, 'Milk');
    }
    await db.update(id, { title: 'Ruined again' });
    //@ timeTravel
    //@@ Date.now() - 86_400_000 ==> mark
    assert.deepEqual(then.map((row) => row.fields.title), ['Milk']);
    //@ bringBack
    assert.equal((await db.document(id))?.title, 'Milk');
  }
  {
    const notes = team.database('notes');
    await carla.sync(); // brings her public key
    await team.sync();
    {
      //@ readers
      assert.equal(people?.length, 3);
      await team.sync(['notes']);
      for (const reader of [ben, carla]) {
        await reader.sync(['notes']);
        assert.equal((await reader.database('notes').document(id))?.title, 'Salaries');
      }
    }
    const note = (await notes.query()).find((row) => row.fields.title === 'Milk')!;
    //@ rights
    assert.ok(hasButton);
    for (const [reader, may] of [[ben, true], [carla, false]] as const) {
      await reader.sync(['notes']);
      assert.equal(await reader.database('notes').can('change', { id: note.id }), may);
    }
    //@ leave
    await assert.rejects(ben.sync());
    await carla.sync();
  }
  for (const t of [team, ben, carla]) t.close();
  rmSync(root, { recursive: true });
  console.log('SNIPPETS ALL RAN');
});
