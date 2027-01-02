# The core, function by function

What `mindoodb-core` does and what to know when working on it, by subject. [`ARCHITECTURE.md`](../../ARCHITECTURE.md) explains the words used here and how the
parts fit together. Where something differs from the [TypeScript implementation](https://github.com/klehmann/MindooDB), it says so.

## Where entries are

`store::Store` has the rules: drafts over a base, who is told about a change, what a sync still needs. Below it is the trait
`store::Backend`, which only keeps entries and lists them. Thirteen methods are required, the others have a default built from
those and are there for a backend that can do better. `SqliteBackend` is what everybody uses, `MemoryBackend` has nothing but
the required methods, and `FileBackend` has a file for each entry. `tests/backends.rs` compares all of them with random operations, and all other tests pass on each.
`store::Stores` says which backend a database gets. An app brings its own with `Tenant::with_stores`.

Files of a client are encrypted with SQLCipher (`sqlite`), in the format of version 4, with a key derived from the user's signing
key. Another program can read them with that key. A plain file, for example of a TypeScript client, is encrypted when it is
opened, and TypeScript cannot open it any more. Encrypted payloads of 64 KB and more stay files of their own, named by their hash.
`mdb-server` keeps plain files, because a Node server may use the same directory; payloads in them are encrypted anyway.
`MINDOODB_ENCRYPT_STORES=on` encrypts these, too.

Both formats of the Node server can be used, by one program at a time, and changed at any time between the two programs:

- **SQLite**, `store.db` and `blobs/`. This is what a server uses unless told otherwise.
- **Single files**, `entries/<id>.json` and `content/<hash>.bin` (`store/files.rs`, `BasicOnDiskContentAddressedStore` in TypeScript).
  The files are what counts. An index beside them, `files-index.db`, keeps the memory small; it is brought up to date when the store
  is opened and made again if it is lost. Every entry is at least one file that has to be written safely, so this is the slower one.

A server follows `defaultStoreType` and `databaseStores` in a tenant's `config.json` (`sqlite`, `file`, `inmemory`), and
`MINDOODB_DEFAULT_STORE_TYPE` for new tenants. With `sqlite`, a store of single files is moved into SQLite when it is opened, as the Node
server does it; the files stay in `legacy-file-store`. If something is wrong with them, they stay as
they are and the server goes on with them; after three attempts it does not try again. There is no way back: with `file`, a store that is in SQLite stays there. One difference: a tenant without a type is in SQLite here, and only in
memory with Node.

An app can choose the same before it has a tenant: `App::set_storage` (`setStorage` in Swift and Kotlin) with `Plain` or `Files` instead
of `Encrypted`, for example when a program in TypeScript uses the same directory. Others can then read who wrote when and in
which document, but no content. The keys, and everything derived from documents, stay encrypted in any case.

The cryptography is `sqlite/cipher.rs`, from the crates that the core uses anyway: no OpenSSL. SQLCipher learns of it by a
compiler flag in `.cargo/config.toml`. A workspace that uses `crates/core` needs the same line.

## Documents

`Db` (`db.rs`) finds, creates, changes and deletes documents. One `edit` is one change: the closure works on a `Draft`
(`edit.rs`) with paths, `d.set(path!["rows", 0, "name"], "x")`, and an error leaves nothing behind. `Db::update` takes the
patches of the TypeScript client in their JSON shape (JSON, text, rich text, steps, or all at once), also against older heads.
`value.rs` holds typed values (atomic strings, counters, dates, bytes). Text positions count UTF-16 units.
`interop/kinds.json` is one update with every kind of value; `check.sh` compares what both sides read from it.

- `Db::merge` takes changes that another program made to its own Automerge copy (`Document::to_automerge`), `changes_since` gives
  it what it lacks.
- `create` for an id that exists returns that document, restored if it was deleted.
- JavaScript's proxies have no counterpart: a `Node` keeps hold of a list element while the list around it changes.
- `Db::list` reads the metadata of the whole database each time. Large databases need the index that comes with views.
- A write that a rule forbids fails with `AccessDenied` before anything is stored; `can_create`, `can_change`, `can_delete` ask only.

## Attachments

`files.rs`. Files belong to an `edit`, like fields: `d.add_attachment(name, type, reader)` reads a chunk at a time and writes
the chunks at once, encrypted, to the database's second store; `append_to_attachment`, `remove_attachment` and
`set_extracted_text` work on the same draft. If the change fails, its chunks go away again. `Db::stream_attachment` holds
four chunks at most, and `Db::open_attachment` reads anywhere in a file. Each document entry names the files of its document, signed, so a server without keys knows what is in use.

- Document and file sync separately: `HttpClient::of(Kind::Attachments)`. Until the file is here, reading says so
  (`MissingDependency`).
- Chunks written before a crash are marked in the store's own settings, never as synced entries like in TypeScript.
  `Db::reclaim_uploads` removes them; call it at program start.
- `mdb files` and `interop/files.cjs` let both sides read and continue each other's files.

## History

`history.rs`. `Db::history` goes through every state of a document, `history_page` lists the changes without reading it,
`get_at` and `get_at_heads` read an earlier state, and `Db::restore` returns to one with a single new change.
`Db::attributed` gives a handle whose changes say that an agent made them (`attribution.rs`).

- Every hundredth change writes a snapshot (`Db::with_snapshots`), and reading starts at the best one. The heads a snapshot
  names are not covered by its signature: if its content does not match them, it is ignored.
- `graph.rs` shows how changes build on each other (heads, lines, branches) and what a change touched. `conflicts.rs` finds
  fields that two devices set apart, who set them, what they were before and which later change decided.
- `feed.rs`: `Db::changes_since` names changed documents, `revisions_since` every single change. A cursor is a number, the
  order of arrival in this store. A key that arrives later does not put its documents into the feed again.
- `interop/history.cjs` and `mdb files` compare history, attribution and snapshots of both sides.

## Copying

`copy.rs`. `Db::copy_doc` and `Db::copy_docs` (ids or prefixes) copy into another database, also of another tenant:

- *Flatten*: the current or an earlier state as a new document. *Graft*: the entries as they are, with their authors; needs
  no key, so a server can split a database. *Replay*: every change again in the name of whoever copies, each new entry with a
  signed record of the one it came from (`EntryMeta::origin`).
- Repeating a graft or a replay under a fixed id adds only what is new. `CopiedDocs::moved` gives the ids to erase from the
  source afterwards, and refuses if a document or file did not get across.
- Other than TypeScript: a replay leaves out changes that do not count in the source instead of signing them again, a copy
  within one database never shares chunks with its source, and a flat copy keeps formatting and types.

`archive.rs` exports documents with history, files and authors as a set of files for support cases, in the format of the
TypeScript variant, and imports them into another database. Entries that did not count in the source are marked and stay out of an
import unless asked for. `interop/archive.cjs` exchanges archives in both directions.

## Drafts

`draft.rs`. `Tenant::create_draft` starts changes that stay on this device until `commit` or `discard`, for all of it, one
database or single documents; `changes` and `diff` show them. A draft writes into stores of its own, and its databases show those
together with the live ones, so changes that arrive by sync are visible at once. Syncing, purging and copying out of a draft are
refused. Once it has ended, handles that are still around cannot write any more.

- `Store` does the combining (`set_base`), so everything that reads works in a draft. A place in the change feed holds a place in
  both stores. Documents that leave a draft by `discard` do not come up in its feed.

## Queries, views and full text

`expr` is the expression language with its formula syntax. `summary` keeps a few fields of every document, `query` answers
queries, aggregations and joins from it, `view` builds categorized views over one or several databases, `filing.rs` files
documents in folders. All of them are brought up to date when someone asks (`next(timeout)` waits for a change); nothing runs
in the background.

Everything that grows with the number of documents is in SQLite files, encrypted with SQLCipher, each with at most 8 MB in
memory: summary, full text, views, history and activity. Listing, comparing, querying and joining go through them in parts, so
the memory depends on what is asked for and not on how much there is (see [`MEASUREMENTS.md`](../../MEASUREMENTS.md)). A file that turns out to be
damaged is thrown away and built again. One process at a time writes to a file, others work with a copy. Tenants without a
directory keep these tables in memory.

These still take memory for each document they are about, roughly 100 bytes:

- a view that shows only the hits of a full-text search, for each hit; a query with a `text` takes 24 bytes for each
- `related` with `localKey`, for each document on the other side that fits its filter; the usual direction takes memory for each
  group only
- the list of documents in `documents.cache`, for each document that was opened once
- drafts and views of the past, which list all changed documents at once

More:

- `fulltext`: one index per database (SQLite's FTS5) in `<db>/fulltext.cache`. It is built when somebody searches for the
  first time, if the setup document or `fulltext_with` turns it on. Queries, aggregations and views take a `text`. A draft
  starts with copies of the live summary and index, so only its own changes are read. Languages without spaces are found by
  consecutive characters.
- `query/at.rs`: `as_of` in a query or an aggregation answers from the state of that time, `compare_at` compares two or more.
  The summaries of the last three times stay open (`Db::kept` keeps one until `forget_past`). `Tenant::open_db_at` opens a
  database as it was before a time. The clock is that of the authors or, with `TimeBasis`, that of the servers' receipts.
- `timeline`: the history index, for the fields that `historySetup` in the setup document or `history_index` names. It answers
  trends, how long documents were in a state, changes from one state to another, and what agents did, without replaying
  documents each time. In `<db>/history.cache`.
- `activity`: who did what to which document, as people see it. `Db::activity` takes the rules of an app: which documents are a
  subject, which belong to one, and which changes of a field are an event of their own. What one person did without a longer
  break is one event. In `<db>/activity.cache`; several feeds can be read as one.
- Purging a document also takes it out of these files.

## Documents that were read before

`cache/docs.rs` keeps them, so that opening one again only applies what is new. 64 documents or 32 MB of each database stay in
memory, the others go to `<db>/documents.cache` (SQLite, values encrypted for this user) when they are pushed out or
`Tenant::save_caches` is called. `Tenant::set_doc_cache` changes the limits or turns it off for small devices,
`Tenant::set_cache_store` puts the records elsewhere, for example into a browser's storage. For documents above 256 KB only the
changes are written. `Db::warm_documents` reads all of them in advance.

The cache never decides what counts: the entries are listed and judged each time, and what is kept is used only if all entries it
stands for still count.

## Databases in memory, large documents

- `Tenant::open_ephemeral_db` opens a database that never reaches the disk, apart from the live one of the same id;
  `close_ephemeral_db` deletes it. `close_db` lets go of a live one's files.
- `load.rs` sees from the length of a column how many operations a document has and estimates the memory for reading it.
  `load::set_budget` sets a limit for the process, beyond which reading fails with `TooLarge` and everything else goes on.
  Without a limit nothing is refused. Long histories are applied in steps, which keeps the peak low. The numbers were measured
  with the TypeScript variant's Automerge in WebAssembly, not again here.
- `Db::unreadable_docs` counts the documents whose key is not here. No listing shows them.
- `fields.rs` reads and writes single encrypted fields.

## Threads and log

Summaries, views and the full-text index read many documents at once with up to eight threads (`parallel::set_threads`). Entries
are fetched in portions of one megabyte, so a long read does not keep others from the store. In browsers there is one thread.

`log.rs` is what the core and the server write to: `MINDOO_LOG_LEVEL` says how much, keys, tokens and passwords are left out, and
an app puts its own log in place with `Logger::for_process`.

## Sealed documents

`sealed.rs`. `NewDoc::readers` names the people or devices who can read a document; everybody else, the server included, sees
only that it exists. `add_readers`, `remove_readers` and `set_readers` change them, and removing someone starts a new key.
A new reader sees the whole history or only what comes after (`without_history`, undone by `reveal_history`).

- Documents can share the readers of another one (`NewDoc::group`). `create_deposit_key` lets people without access drop
  documents into such a group. `Tenant::seal_value` seals single values.
- Two devices that change the readers at the same time leave two keys. Both are kept, and `repair_readers` joins them.
- The readers of an entry are taken only from entries that count, in TypeScript also from others.
- Opened keys stay in memory only, so each start opens every sealed document once with RSA.
- `interop/sealed.cjs` exchanges all of this in both directions.
- Lists and the history wait for keys: a document that could not be read is looked at again when the document of its group changed
  (`summary`, and `waits_for_groups` in `timeline`). So messages that somebody reveals later show up in both.
- Somebody added without the history needs a snapshot of the group's document, as its first change stays closed to them. With access rules
  only administrators may make snapshots, as in TypeScript, and nobody would take it. `App::documents` refuses that at once and names the
  rule that is missing.

`app/named_keys.rs` has the named keys: those that administrators give to people, and those that exist only on one device. The file for
passing keys on is that of Haven, with all versions of a key. An import takes all of it or nothing, and only keys with a name of this
tenant. `interop/keys.cjs` exchanges such files in both directions.

## People, devices and joining

`person.rs` keeps one key per person next to the keys of the devices, `distribution.rs` hands out document keys to people and
groups, `join.rs` creates tenants, answers join requests, reads and writes `mdb://` links and asks a server which tenants know
this device. A device that a person certified counts like one the administrator registered.

- `admins.rs`: the root administrator appoints further ones, each for a window of time (`add_admin_key`, `end_admin_key`,
  `resume_admin_key`). One asks with an `AdminRequest` and gets an `AdminResponse`; both fit into a link. On a server they log
  in with `HttpClient::login_as_admin`. What they write without a connection counts for others once a server has confirmed it.
- Groups can hold groups. Two documents about one group, made on two devices without a connection, count together.
- `Tenant::open_db` fails with `DeviceAccessRevoked` on a device that was taken out. `Tenant::wipe` deletes its data and keys.

## Sync

`transfer.rs` moves entries between any two `Peer`s: a store on this device, a server (`HttpClient`) or something of your own.
`Db::pull_from` and `Db::push_to` use it, with `Options` for page and batch sizes, parallel requests, progress and cancelling.

Clients that talk to the same tenant on the same server share one sign-in (`HttpClient::connect`; `login` signs in at once)
and renew it when it expires. At most six requests to a server run at a time (`gate.rs`); a `429` pauses all of them. Large
batches are split by the limit the server states or after a `413`. `HttpClient::subscribe` reports changes as they happen and
connects again when the connection breaks. In a browser there are no threads: nothing is retried, and a pause is an error.

- `Options::latest_only` fetches only what the present state of each document needs: its newest snapshot and what came after it
  (`dense.rs`). A later run without it fetches the rest.
- `Db::payloads` reads the entries of a document that is too large to be opened, one by one, and `Db::delete_by` deletes it.
- The place reached is kept for each pair of stores, so the next run starts there. When a side starts its order anew, the run
  reads everything again, also in the middle of a sync.
- An entry the other side refuses does not stop the others. `Class` says whether offering it again can help.
- `quarantine.rs`: `Tenant::record_refusals` notes in `userdirectory` what a push left behind, `offer_again` tries it once the
  rules have changed, and `quarantine` lists what is missing in both directions.
- `purge.rs`: an administrator asks everyone to erase documents (`request_purge`). A pull does not bring them back.
- Other than TypeScript, an entry with a wrong signature is left out when pulling instead of failing the pull, and a hold on the
  very first entry ends as well.

## Direct connections

An address `iroh:<ticket>` works wherever `https://...` does: for clients, and for servers that keep the same tenants. `rpc/`
holds the protocol of the TypeScript version over any `Endpoint`; `crates/iroh` is the one for the network and
`rpc::loopback` the one for tests. `rpc::use_endpoint` sets the one this process connects with. Nobody connects to itself.

On the server `"iroh": { "enabled": true }` in `config.json` turns it on; the ticket is in the log. Every call becomes a
request to the same router (`direct.rs`), so rules, limits and answers are those of HTTP; limits count by endpoint id. Live
pages, guest tickets, join requests and most of the administration go only over HTTP.

By default the relays and name servers of n0 help to find each other. They see who talks to whom, but not what.
`MINDOODB_IROH_RELAYS=off` does without them, `=local` stays on this machine, and an address such as `https://relay.example.com` is that of a relay of one's own. The cargo feature `iroh` leaves it out.
Those of n0 are for trying things out: they limit each connection, to about 50 KB per second when we measured it. Run your own for real use.

Two devices of a tenant sync directly after `mdb_iroh::start(&app, reach, label)`: `App::devices` lists the others and
`App::sync_device` syncs with one. Each gives the other what a server would give it: `Tenant::visible_to` leaves out the rest. `cargo test -p mdb-iroh -- --ignored` looks for endpoints in the real network.

## Trust

`trust.rs` derives from the `directory` database who may sign: root admin key, delegated admins with
their windows, trusted witnesses, user grants and revocations. `Document::load` leaves out entries that do not count and
everything built on them. `Directory::state_at` tells rules, devices, witnesses and groups as they were at an earlier time. `crates/core/tests/trust` holds cases written by the TypeScript implementation
(`interop/trust.cjs`); both decide the same for every key at every checked time.

The server checks tier 1 rules and the fixed rules of the built-in databases, and shows people only their own documents where
`docReadScope` says so. Clients check these and tier 2 (rules about field
values), see `guard.rs`: before they write, and again for every entry they read. What a rule forbids is left out together with
everything built on it and listed in `Db::quarantine_log`.

An entry counts at the time a trusted witness signed for. One without that is judged as of now, so a device that lost its access
cannot date anything back. Only entries from before there were witnesses are judged at their author's `createdAt`: those with neither
`entryVersion` nor `metadataSignature`. New tenants accept none of them (`requireMetadataSignatureSince`), and older ones can refuse
those from a given time on with `requireV2EntrySignatures`. That does not cover an entry in the old format that is dated before this time: it counts if its
author had access then. A server refuses it from a device that was removed since, but a device that gets it some other way cannot tell it from a genuine old entry.

## Browser

The same core runs as WebAssembly in a dedicated worker, with SQLite on OPFS and synchronous requests. It
runs in one tab (only one can have the files), and the others use it there. A tenant gets a directory as elsewhere, for example `/notes`, and
its files are encrypted with SQLCipher: stores, summary, full text, views, history and activity. After a start they are read, not built
again. Other places than on a disk: large payloads are in the store itself, and drafts and copies are in memory.

`core::disk` is what the core needs of a file system, and `crates/wasm/src/stores.rs` gives it the browser's private one. `node bindings/web/check.cjs` runs the
tests of `crates/wasm/src/checks.rs` in Chromium and WebKit, each in its own worker, with a server of this repository.
Direct connections need `crates/iroh-web`, a module of its own that is only loaded for them. A browser reaches others only through a
relay. `bindings/web/build.sh` makes the npm package, and `node bindings/web/test/run.cjs` tests it: the tests of React Native and some that only a
browser can have.
All of SQLite's files are in one real file there (`crates/drive`): a browser opens files only with waiting, which SQLite cannot do, and
WebKit has about 250 open ones for a whole site, enough for some 30 databases. Its tests let tabs end and power fail at any moment.
