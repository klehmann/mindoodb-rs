// The module for apps on the real core, by the SDK for Node.js: node --test sdks/blood/ask.test.mjs
// The answers have to be those that the Blood package reads, which tests/direct_tests.blood checks with mdb-c.
import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { test } from 'node:test'
import { setTimeout as sleep } from 'node:timers/promises'
import { pathToFileURL } from 'node:url'
import * as sdk from '../../bindings/node/dist/index.js'

const clone = resolve(import.meta.dirname, '../../bindings/blood')
const { module } = await import(pathToFileURL(join(clone, 'npm/ask.js')).href)
const dir = mkdtempSync(join(tmpdir(), 'ask-'))
const m = module({ sdk, place: (name) => join(dir, name), keychain: async () => 'made up' })
const raw = async (what, more = {}) => JSON.parse(await m.ask({ m: what, tenant: 'one', ...more }))
const ask = async (what, more) => {
  const { ok, error } = await raw(what, more)
  assert.equal(error, undefined, `${what}: ${error}`)
  return ok
}
const order = async (what, more) => assert.deepEqual(await ask(what, { done: true, ...more }), {})
const manage = (what, more = {}) => ask('manage', { request: { do: what, ...more } })
const arrange = (what, more = {}) => order('manage', { request: { do: what, ...more } })
const tagged = (kind, value) => ({ $mindoo: kind, value })

test('the module answers what the Blood package reads', async () => {
  const status = await ask('create', { label: 'Test', name: 'Anna/Test', password: null })
  assert.ok(status.id && status.isAdmin && status.stage === 'open')

  // Administration, keys and what is for people.
  const [me] = await manage('members')
  assert.ok(me.isMe && me.devices[0].isThis)
  await arrange('addToGroup', { group: 'Editors', members: ['Anna/Test'] })
  assert.deepEqual(await manage('groups'), [{ name: 'editors', members: ['cn=Anna/o=Test'] }])
  const rule = await manage('setRule', { rule: { id: '', operation: 'change', database: 'notes', allow: true, people: [], groups: ['Editors'], everyone: false, admins: false, author: false, conditions: null, description: null, maxRecipients: null, idPrefixes: null } })
  assert.equal((await manage('rules'))[0].id, rule)
  assert.equal((await manage('adminKey')).access, 'whole')
  assert.equal(await manage('access', { database: null }), null)
  await arrange('createKey', { id: 'board', members: [], title: null, comment: null })
  assert.equal((await manage('keys'))[0].isHere, true)
  assert.equal((await raw('request_to_be_admin', { device: 'x', password: null })).error, 'this person is an administrator already')

  // Documents.
  const id = await ask('create_doc', { db: 'products', fields: { price: 10, title: 'Sea' } })
  await order('update_doc', { db: 'products', id, fields: { price: 11 } })
  const more = await ask('documents', { db: 'products', request: { do: 'create', fields: { price: 1 }, readers: [], key: null } })
  assert.equal((await ask('documents', { db: 'products', request: { do: 'readers', id: more } }))[0].label, 'cn=Anna/o=Test')
  assert.equal(await ask('documents', { db: 'products', request: { do: 'readers', id } }), null)
  assert.deepEqual(await ask('documents', { db: 'products', request: { do: 'conflicts', id } }), [])
  assert.equal(await manage('can', { operation: 'change', database: 'products', id, fields: null }), true)
  const sum = await ask('aggregate', { db: 'products', query: { groupBy: ['price'], totals: { sum: { op: 'sum', field: 'price' } } } })
  assert.deepEqual([sum.total, sum.groups.length, sum.groups[0].count, sum.groups[0].totals.sum], [2, 2, 1, sum.groups[0].key[0]])
  const changed = await ask('changed_documents', { db: 'products', since: null, limit: 200 })
  assert.deepEqual([changed.docs.length, changed.more, typeof changed.next], [2, false, 'string'])
  assert.deepEqual((await ask('changed_documents', { db: 'products', since: changed.next, limit: 200 })).docs, [])

  // Values and similar documents.
  const steps = [
    { do: 'set', field: ['meaning'], value: tagged('bytes', Buffer.from(new Float32Array([1, 0.5]).buffer).toString('base64')) },
    { do: 'set', field: ['state'], value: tagged('atomic', 'open') },
    { do: 'set', field: ['day'], value: tagged('timestamp', 0) },
    { do: 'set', field: ['count'], value: tagged('counter', 3) },
    { do: 'add', field: ['count'], amount: 1 },
  ]
  await order('edit_doc', { db: 'products', id, steps, since: '' })
  const doc = await ask('doc', { db: 'products', id })
  assert.deepEqual([doc.state, doc.day, doc.count, doc.price], ['open', '1970-01-01T00:00:00.000Z', 4, 11])
  await order('enable_queries', { db: 'products', fields: [] })
  await order('enable_search', { db: 'products', fields: [], vectors: ['meaning'] })
  const near = await ask('query', { db: 'products', query: { near: { field: 'meaning', vector: [1, 0.5], limit: 10 } } })
  assert.deepEqual([near.rows.length, near.rows[0].docId], [1, id])
  assert.ok(near.rows[0].nearness > 0.99)
  const joined = { filter: { kind: 'operation', op: 'eq', args: [{ kind: 'field', path: 'price' }, { kind: 'literal', value: 11 }] }, include: { same: { cardinality: 'many', filter: "v.eq(v.field('price'), v.parent('price'))" } } }
  assert.equal((await ask('query', { db: 'products', query: joined })).rows[0].includes.same.length, 1)

  // Drafts, earlier, and another tenant.
  const { created, createdAt, ...draft } = await ask('create_draft', { label: 'New prices' })
  assert.deepEqual([draft.tenant, draft.label, typeof createdAt], [{ dir: 'one' }, 'New prices', 'number'])
  assert.equal((await ask('drafts'))[0].id, draft.id)
  await order('update_doc', { db: `draft:${draft.id}/products`, id, fields: { price: 12 } })
  const [changes] = await ask('draft_changes', { draft: draft.id, name: null })
  assert.deepEqual([changes.dbId, changes.changed, changes.docs[0].docId], ['products', 1, id])
  assert.deepEqual((await ask('draft_difference', { draft: draft.id, name: 'products', id })).fields, [{ field: 'price', before: 11, after: 12, kind: 'changed' }])
  assert.equal(await ask('commit_draft', { draft: draft.id, name: null, ids: null }), true)
  const second = await ask('create_draft', { label: null })
  await order('discard_draft', { draft: second.id, name: null, ids: null })
  const { changes: past } = await ask('history', { db: 'products', id, from: 0, limit: 50 })
  assert.equal(await ask('doc', { db: `past:${past[0].at ?? past[0].date}/products`, id }), null)
  const agent = `agent:${JSON.stringify({ kind: 'agent', via: 'mcp', model: 'large' })}/products`
  await order('update_doc', { db: agent, id, fields: { title: 'Lake' } })
  const last = (await ask('history', { db: 'products', id, from: 0, limit: 50 })).changes.at(-1)
  assert.deepEqual([past.some((c) => c.attribution), last.attribution], [false, { via: 'mcp', model: 'large' }])
  await order('documents', { db: 'products', request: { do: 'setHistorySetup', setup: { fields: ['title'], timeBasis: 'author' } } })
  const { rows } = await ask('documents', { db: 'products', request: { do: 'queryHistory', query: { time: { all: true }, docId: id, fields: ['title'] } } })
  assert.deepEqual([rows.map((r) => r.value), rows[1].agent.model], [['Sea', 'Lake'], 'large'])
  await ask('create', { tenant: 'two', label: 'Two', name: 'Ben/Other', password: 'p' })
  const copy = await ask('documents', { db: 'products', other: 'two', request: { do: 'copy', id, to: 'products', sameId: false, history: false, readers: [] } })
  assert.equal((await ask('doc', { tenant: 'two', db: 'products', id: copy })).price, 12)

  // Directly, guests, and the password.
  assert.equal(await ask('is_direct'), false)
  await order('start_direct', { label: 'Phone', reach: 'machine' })
  assert.equal(await ask('is_direct'), true)
  assert.deepEqual(await ask('devices'), [])
  await order('stop_direct')
  await order('cancel_sync')
  assert.match((await raw('guest', { tenant: undefined, request: { do: 'read', link: 'nonsense' } })).error, /./)
  await order('change_password', { from: 'made up', to: 'new' })
  await order('close')
  assert.match((await raw('open', { password: 'made up' })).error, /./)
  assert.equal((await ask('open', { password: 'new' })).stage, 'open')
  await order('close')
  await order('close', { tenant: 'two' })
  rmSync(dir, { recursive: true })
})

// With the address of a server, and the identity of somebody who may create tenants there, as for tests/direct_tests.blood.
const { MINDOODB_SERVER_URL: url, MINDOODB_SERVER_USER: file, MINDOODB_SERVER_PASSWORD: identity_password } = process.env
test('messages that nobody keeps are heard, and another device opens the key', { skip: !url }, async () => {
  const on = (tenant) => async (what, more = {}) => {
    const { ok, error } = JSON.parse(await m.ask({ m: what, tenant, ...more }))
    assert.equal(error, undefined, `${what}: ${error}`)
    return ok
  }
  const [anna, tablet] = [on('anna'), on('tablet')]
  await anna('create', { label: 'Live', name: 'Anna/Test', password: null })
  const heard = []
  const problems = []
  const watching = m.addListener('problems', (why) => problems.push(why))
  // Begins before there is a server, and hears as soon as there is one.
  const early = m.addListener('live', (body) => heard.push(['anna', JSON.parse(body)]), 'anna', 'chat', null)
  await anna('publish', { url, identity: readFileSync(file, 'utf8'), identity_password })
  const { request } = await tablet('request_to_join', { name: 'Anna/Test', device: 'Tablet', password: null })
  await anna('add_own_device', { request, done: true })
  assert.equal((await tablet('enter', { password: null, server: url })).stage, 'open')
  const late = m.addListener('live', (body) => heard.push(['tablet', JSON.parse(body)]), 'tablet', 'chat', null)
  const send = (who, data) => who('documents', { db: 'chat', done: true, request: { do: 'sendLive', kind: 'typing', data, key: null } })
  for (const [who, name, other] of [[anna, 'anna', 'tablet'], [tablet, 'tablet', 'anna']]) {
    heard.length = 0
    for (let i = 0; i < 20 && !heard.length; i++) {
      await send(who, { from: name })
      await sleep(300)
    }
    const [to, message] = heard[0]
    assert.deepEqual([to, message.from, message.kind, message.data], [other, 'cn=Anna/o=Test', 'typing', { from: name }])
    assert.ok(Math.abs(message.at - Date.now()) < 60_000)
  }
  assert.ok(problems.every((p) => p.includes('no server is set')), problems.join())
  for (const l of [early, late, watching]) l.remove()

  await anna('manage', { request: { do: 'shareAdminKey', devices: null } })
  await tablet('sync', { dbs: [] })
  const waiting = tablet('ask_for_admin_key_and_wait', { reason: 'Let Ben in', seconds: 60 })
  for (let asked = []; !asked.length; ) {
    await anna('sync', { dbs: [] })
    asked = await anna('manage', { request: { do: 'adminKeyRequests' } })
    for (const { id } of asked) await anna('manage', { done: true, request: { do: 'answerAdminKey', id, allow: true } })
  }
  const state = await waiting
  assert.ok(state.access === 'open' && state.until > Date.now())

  // Without the password.
  const key = await tablet('fetch_key', { old: '' })
  await anna('create_doc', { db: 'directory-of-films', fields: { title: 'Sea' }, id: null })
  await anna('sync', { dbs: ['directory-of-films'] })
  const { complete } = await tablet('fetch_in_background', { key, files: true, seconds: 20 })
  assert.equal(complete, true)
  await tablet('cancel_fetching', { done: true })
  await tablet('stop_fetching', { done: true })
  await anna('close')
  await tablet('close')
})
