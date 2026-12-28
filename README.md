# mindoodb-rs (internal)

Goal: feature parity with the TypeScript implementation, with every one of its tests
reimplemented here and passing. `PARITY.md` shows how far that is, `ARCHITECTURE.md` how it is built.

Question: does a Rust core make MindooDB easier to embed in native apps, and does
it give a predictable memory footprint on small devices (router with 1 GB RAM)?
The spike answered yes to both. Not published, not production-ready. Reference is `../mindoodb` (TypeScript, 0.5.2),
which this spike does not change.

## What is here

| Path | Content |
|---|---|
| `crates/core` | entry layout v1 and signatures, AES-GCM/RSA-OAEP/PBKDF2, Automerge documents, a store interface with SQLite (same tables as TS, encrypted with SQLCipher) and memory behind it, trust decisions from the directory, sync between stores and with sync-v5 servers, `Session` facade |
| `crates/server` | `mdb-server`: sync-v5 server for the tenants in a Node server's data directory: login, access rules, receipts, purge, remote wipe, change feed, rate limits, administration (`/system`), sync with other servers, time stamp proxy |
| `crates/iroh-web` | the same for browsers, over relays |
| `crates/iroh` | direct connections between clients and servers, between servers, and between devices, which find each other in a network by DNS-SD |
| `crates/sdk` | the crate `mindoodb` for programs in Rust, with an example for the terminal |
| `crates/cli` | `mdb identity info\|change-password\|export-public` and `mdb add-to-network`; `mdb pull\|push\|verify\|create\|edit\|files` for tests and measurements |
| `crates/ffi` | Swift and Kotlin interface (UniFFI) of `core::app`: what a native app needs |
| `crates/dart` | the same interface for Dart (flutter_rust_bridge) |
| `crates/rn` | the same interface for React Native (UniFFI 0.31, which uniffi-bindgen-react-native reads) |
| `bindings/swift` | Swift package `MindooDB` for iOS and macOS |
| `bindings/android/mindoodb` | Android library `de.mindoo:mindoodb` with coroutines |
| `bindings/jvm` | the same library for Java servers and desktops: macOS, Windows, Linux |
| `bindings/dart` | Flutter and Dart package `mindoodb` for iOS, Android and macOS |
| `bindings/react-native` | npm package `mindoodb-react-native` for iOS and Android |
| `bindings/ios`, `bindings/android/app`, `bindings/jvm/example`, `bindings/dart/example`, `bindings/react-native/example` | the same small notes app with each of them |
| `docs` | drafts for the website |
| `crates/drive` | all files of SQLite in one, for browsers |
| `crates/wasm`, `bindings/web` | npm package `mindoodb-web` for browsers, with tests that run in Chromium and WebKit |
| `interop` | seed, compatibility check, memory measurement |

## Not covered

Server: TLS (a proxy in front does that).
The RAM figures in `MEASUREMENTS.md` are from the earlier server with one tenant and a static list of devices.

Fixture files contain the raw keys of throwaway test identities. Never use them
with a real tenant.

## Run

```bash
./test.sh                                       # all tests: layouts against TS vectors, store, directory, login, server
test/linux.sh                                   # the same on Linux, in Docker; `--clean` deletes what was compiled
./each.py ts_sync                               # the tests with this in their name, each by itself; a hanging one is stopped and sampled
GARBAGE_SECONDS=60 GARBAGE_SEED=7 cargo test -p mindoodb-core --test garbage   # damaged input for everything that reads what others wrote
./coverage.py [trust]                            # which lines no test reaches, of all files or of those with this in their name
cargo audit                                      # known holes in other packages; before each version
DIRECT=1 ./interop/peers.sh                     # a Node server, a client and the Rust server over Iroh, without leaving the machine
./interop/check.sh                              # clients of both kinds on one data directory: Node, Rust, Node server; a tenant founded on the Rust server
MINDOODB_SERVER_PASSWORD=... target/release/mdb-server DATA 1894   # not while a Node server uses DATA
# A fixture for the probes below:
node interop/init-server.cjs DATA admin.json
MINDOODB_SERVER_PASSWORD=server-pass node ../mindoodb/dist/node/server/server.js -d DATA -p 1891
node interop/seed.cjs http://127.0.0.1:1891 admin.json fix.json 100 3
MDB_TENANT=DIR cargo test -p mindoodb-core --test ts_tenant -- --ignored && node interop/directory.cjs DIR
# Sealed documents both ways (see interop/sealed.cjs for the three steps):
MDB_SEALED=DIR cargo test -p mindoodb-core --test ts_sealed -- --ignored sealed_for_typescript
MDB_IDENTITY=FILE cargo test -p mindoodb-core --test ts_identity -- --ignored && node interop/identity.cjs FILE
# An administrator key in parts, opened between a device with this core and one with TypeScript:
MINDOODB_DIR=... cargo test -p mindoodb-core --test admin_parts -- --include-ignored
PLAYWRIGHT_DIR=... node bindings/web/check.cjs   # tests in Chromium and WebKit
cargo run --release -p mdb-server --example team -- DIR   # a server for both apps, prints an invitation
./bindings/web/build.sh && PLAYWRIGHT_DIR=... node bindings/web/probe.cjs fix.json chromium "Title"  # or webkit
```

The packages for apps:

```bash
./bindings/swift/build.sh && (cd bindings/swift && swift test) && ./bindings/ios/build.sh      # needs Xcode
./bindings/android/build.sh test && ./bindings/android/build.sh   # needs ANDROID_HOME and JAVA_HOME; library into build/maven
./bindings/jvm/build.sh test && ./bindings/jvm/build.sh   # needs JAVA_HOME; all platforms also Docker and cargo-xwin
./bindings/dart/build.sh && (cd bindings/dart && dart test)       # needs flutter_rust_bridge_codegen 2.13.0 and ANDROID_HOME
cd bindings/dart/example && flutter test integration_test -d DEVICE
./bindings/react-native/build.sh test && (cd bindings/react-native && npm test)   # in Node; without "test" also for iOS and Android
cargo test -p mindoodb && python3 sdks/rust_snippets.py           # for Rust; with a server: interop/joining.sh ts cargo test -p mindoodb -- --ignored
cd bindings/react-native/example && npm install && (cd ios && pod install) && npm run ios
```

The repositories that developers get, `mindoodb-sdk-swift`, `-android`, `-jvm`, `-flutter`, `-react-native`, `-web` and `-rust`, all private:

```sh
# after the build.sh of each, without arguments
python3 sdks/make.py                   # into build/sdks; the texts are in sdks/readme and docs/guide.md
PLAYWRIGHT_DIR=... sdks/try.sh swift android jvm flutter react-native web rust    # uses each like a developer would
sdks/push.sh swift android jvm flutter react-native web rust                       # with VERSION of make.py as the tag
```

`MINDOODB_DIR=DIR interop/invitations.sh` runs the TypeScript scenario for invitations against the Rust server.
`MINDOODB_DIR=DIR interop/peers.sh` lets a TypeScript server and the Rust server sync with each other.
`MINDOODB_DIR=DIR interop/joining.sh ts|rust COMMAND` starts a server of either kind and runs a command with its address: the tests of the core
and of every SDK then go through all ways into a tenant (links, requests, own devices with and without an administrator). `interop/mixed.mjs`
does it with devices of both kinds in one tenant. `interop/joining-all.sh` runs all of that.
`interop/vectors.cjs` rewrites the test vectors.
The Linux binary (aarch64, musl, static) is built in `rust:1.97-alpine`; the Node
server for the comparison is the image from `../mindoodb/src/node/server/Dockerfile`.

## A server on the internet

The same two scripts as for MindooDB for Node.js and the Mindoo gateways, on a fresh Debian or Ubuntu server, as root in a checkout:

```sh
./serversetup.sh           # WireGuard (10.12.0.0/24), SSH only over the tunnel, firewall, updates, Docker
./install.sh               # the server and Caddy with a certificate; --dry-run shows what it would do
./install.sh update        # pull, build, restart; back to the old image if the new one does not get healthy
./install.sh backup        # everything into <data>/backups
```

`DATA_DIR=<directory>` goes on with the data of a Node server, which must be stopped. Its password file `.server_unlock` is expected beside
`server/`. `mdb init` creates the identity of a new server. The image is built from `Dockerfile` (static, on Alpine).
`test/serversetup/renumber.sh` and `MINDOODB_DIR=DIR test/deploy/run.sh` test the scripts in containers.

## Porting tests

A Rust test names its original in a comment, `// ts: <File> › <title>`. `node interop/parity.cjs` counts
them into `PARITY.md` and fails when TypeScript has no such test (any more). Tests about something that
does not exist in Rust are in `interop/not-in-rust.cjs` with the reason; they count as open.

Tests of the TypeScript file store count when they describe behaviour (restart, cursors, purge) and stay open when they
describe its segment files, which Rust does not have. The browser store tests run in a browser, see below. `Store::open_dir` uses the server's directory layout (`store.db`, `blobs/`);
`interop/store-file.cjs` checks it in both directions.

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
the memory depends on what is asked for and not on how much there is (see `MEASUREMENTS.md`). A file that turns out to be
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
`App::sync_device` syncs with one. `cargo test -p mdb-iroh -- --ignored` looks for endpoints in the real network.

## Trust

`trust.rs` derives from the `directory` database who may sign: root admin key, delegated admins with
their windows, trusted witnesses, user grants and revocations. `Document::load` leaves out entries that do not count and
everything built on them. `Directory::state_at` tells rules, devices, witnesses and groups as they were at an earlier time. `crates/core/tests/trust` holds cases written by the TypeScript implementation
(`interop/trust.cjs`); both decide the same for every key at every checked time.

Not supported yet and therefore refused: guest tickets.
The server checks tier 1 rules and the fixed rules of the built-in databases, and shows people only their own documents where
`docReadScope` says so. Clients check these and tier 2 (rules about field
values), see `guard.rs`: before they write, and again for every entry they read. What a rule forbids is left out together with
everything built on it and listed in `Db::quarantine_log`.

Two gaps in the format's rules, found while comparing (access control on, entry handed over without an honest server):

1. TypeScript accepts a `receivedAt` without a witness signature, so a revoked device can pick the time it is judged
   at. Rust refuses incomplete receipts.
2. An entry without `entryVersion` counts as older than witnesses and is judged at its author's `createdAt`. A revoked
   device can leave the unsigned field out and backdate. **Rust behaves like TypeScript here**; closing it needs a decision
   about genuine old entries.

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

## Measurements

See `MEASUREMENTS.md`, also for a comparison with the TypeScript variant (`benches.rs` in core and server: `cargo test --release --test
benches -- --ignored --nocapture`). `interop/parallel.sh` measures several clients at once, `interop/store-file.cjs` opens a store file
written by Rust with the TypeScript SQLite store.
