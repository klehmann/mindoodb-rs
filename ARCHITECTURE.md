# Architecture of the MindooDB core

This document explains what MindooDB is, why its core is written in Rust, and how that core is built. You need no knowledge of earlier versions.
[`README.md`](README.md) is the overview of the project, [`crates/core/README.md`](crates/core/README.md) describes the core function by function,
[`bindings/ARCHITECTURE.md`](bindings/ARCHITECTURE.md) the layers for Swift, Kotlin, Dart, JavaScript and the other languages, and
[`DEVELOPMENT.md`](DEVELOPMENT.md) how to build and test everything.

- [What MindooDB is](#what-mindoodb-is)
- [Why Rust](#why-rust)
- [The crates](#the-crates)
- [From a change to the disk, and back](#from-a-change-to-the-disk-and-back)
- [Who may do what](#who-may-do-what)
- [What can be replaced](#what-can-be-replaced)
- [On disk](#on-disk)
- [Server](#server)
- [Apps and bindings](#apps-and-bindings)
- [Rust in this project](#rust-in-this-project)
- [Tests](#tests)
- [Compatibility with the TypeScript implementation](#compatibility-with-the-typescript-implementation)

## What MindooDB is

MindooDB is an end-to-end encrypted document database that people share. All data is on the device, so reading, writing and searching work offline.
Devices sync through a server, or directly with each other. The server stores and passes on data that it cannot read. When two people change the
same document, both changes are merged, because documents are [Automerge](https://automerge.org) CRDTs.

These words appear throughout the code:

| Word | Meaning |
|---|---|
| **Tenant** | An organization or team: its people, keys and databases. It is founded on a device, not on a server. |
| **Database** | A set of documents in a tenant, with a second store for attached files. |
| **Document** | JSON-like data with a full history. |
| **Entry** | The unit of storage and sync: one signed, encrypted change of a document, a snapshot of it, or a piece of a file. |
| **Store** | The entries of a database in one place, on a device or on a server. |
| **Directory** | The database `directory` of each tenant. In it, administrators sign who belongs to the tenant, with which devices and rights. |
| **Witness** | A server whose signed receipt says when it received an entry. Without one, the time of an entry is only its author's claim. |
| **Sealed document** | A document that only the named people or devices can read, not the whole tenant. |

## Why Rust

MindooDB began as a TypeScript library that runs in browsers and Node.js. That was a good fit as long as every client was a web application.

Then a developer we know asked for a Flutter SDK. Our first draft ran the TypeScript library in a hidden WebView and passed messages between it
and Dart. It worked, but it looked like the hack it was: a browser engine inside an app, only to run a database. Every other native
platform would have needed something similar. It was clear that the core had to become a native library, and Rust was the obvious choice:

- **Native SDKs for many platforms from one core.** Rust compiles to a library that Swift, Kotlin, Java, Dart, React Native and Node.js call directly, and to
  WebAssembly for browsers. No platform needs a WebView or a second process, and a fix in the core reaches all of them.
- **Little memory, and predictable.** There is no JavaScript heap and no garbage collector. What grows with the data is in SQLite files and is read in parts, so the
  database also suits phones and small servers.
- **Faster database operations.** Decrypting, checking signatures, merging and indexing run as native code, on several cores where that helps.
- **Safety for code that handles keys and foreign data.** Rust's type system rules out whole classes of memory errors and data races.

We started with a proof of concept: a small server and client that used the same data as the TypeScript version, in order to measure. While a client fetched
40,000 entries, the Rust server needed 9 MB of memory at most and the Node.js server 174 MB. That server had fewer functions than today's, but the
direction was clear. So we ported the whole code base and its tests. The TypeScript project has 3,012 tests, or 3,834 if each
case of a parameterised test counts. 2,945 of the 3,012 are reimplemented here. The other 67 are about things that do not exist in Rust, such as
JavaScript bundlers or IndexedDB; [`PARITY.md`](PARITY.md) lists each of them with the reason.

Some figures of the finished library, with 10,000 documents on a MacBook:

| | Rust | TypeScript |
|---|---|---|
| Create the documents | 1.2 s | 5.4 s |
| Build the full-text index | 1.0 s | 3.6 s |
| Read 2,000 documents | 0.23 s | 0.90 s |
| One folder, newest first, 50 rows | 2.4 ms | 21 ms |
| Largest memory of the process | about 100 MB | 543 MB, with its test runner |

Not everything became faster. [`MEASUREMENTS.md`](MEASUREMENTS.md) has all results, including those where TypeScript is ahead, and says how they were taken.

The Rust core is meant to replace the TypeScript implementation over time. Until then both work with the same data and the same servers, see
[Compatibility](#compatibility-with-the-typescript-implementation).

## The crates

The repository is one Cargo workspace. All logic is in `core`. The other crates are programs or thin adapters around it.

| Crate | What it is |
|---|---|
| `core` | The database: documents, keys, rights, storage, queries, sync |
| `sdk` | The public crate `mindoodb` for programs in Rust |
| `server`, `cli` | The programs `mdb-server` and `mdb` |
| `ffi`, `dart`, `rn`, `wasm` | Interfaces for Swift and Kotlin, Flutter, React Native and Node.js, browsers |
| `iroh`, `iroh-web` | Direct connections between devices, over [Iroh](https://www.iroh.computer) |
| `drive` | All SQLite files of a browser tab in a single real file |

```mermaid
flowchart TB
  subgraph programs [Programs and bindings]
    sdk["sdk: Rust programs"]
    ffi["ffi: Swift and Kotlin"]
    dart["dart: Flutter"]
    rn["rn: React Native, Node.js"]
    wasm["wasm: browser"]
    server["server: mdb-server"]
    cli["cli: mdb"]
  end
  subgraph core [core]
    app["app: what an app needs"]
    derived["summary, query, view, fulltext, timeline, activity"]
    db["tenant, db, doc: documents"]
    trust["trust, access, rights, guard: who may do what"]
    sync["transfer, sync, rpc: exchange"]
    store["store: entries"]
    sqlite["sqlite: files, SQLCipher"]
  end
  iroh["iroh: direct connections"]
  web["iroh-web: the same for browsers"]
  sdk & ffi & dart & rn & wasm --> app
  cli --> db
  server --> trust & sync & store
  server -.optional.-> iroh
  app --> db & derived & sync
  sdk & ffi & dart & rn --> iroh
  wasm -. on demand .-> web
  derived --> db
  derived --> sqlite
  db --> trust --> store
  sync --> store --> sqlite
  iroh --> sync
```

Inside `core`, a file is about one subject, and its first lines say which. Good places to start reading are `tenant.rs`, `db.rs`, `entry.rs`
and `store/backend.rs`.

## From a change to the disk, and back

A database is a list of **entries**. Each has a signed description (`EntryMeta`: id, document, type, author, time, and the entries it builds on)
and encrypted content. The signed parts never change; a server only adds its receipt. Everything else, such as the current state of
a document, a query result or a search index, is computed from the entries and can be computed again.

**Writing** (`Db::edit`)

1. Load the document and let the caller change a draft of it (`edit.rs`). If the caller's closure fails, nothing is stored.
2. Ask the access rules whether this change is allowed (`guard.rs`).
3. Take the new Automerge change, encrypt it with the document's key and sign it (`entry.rs`).
4. Put the entry into the store and tell whoever watches (`watch.rs`).

**Reading** (`Db::get`)

1. List the descriptions of the document's entries.
2. Leave out entries whose author was not allowed to write them: `trust.rs` decides by the author and the time, `guard.rs` by the content.
3. Choose the best snapshot and the changes to replay on it (`plan.rs`), then decrypt and apply them.

`cache/docs.rs` keeps the result, so that the next read only applies new entries. The cache never decides what counts: the first two steps are done
every time.

**Following.** A store numbers its entries in the order in which they arrive. Everything derived from documents remembers the last number it has seen
and asks for what came later (`feed.rs`, `Store::changed_docs`). The *summary*, a table with a few fields of every document, follows the store this
way, and so do views and the full-text index. Queries read the summary. None of this runs in the background: the call that
needs it brings it up to date. If an app asks for the same fields a second time and nobody declared an index for them, the summary makes
one itself (`Table::is_reading`) and keeps up to twelve of these.

**Syncing** (`transfer.rs`) is one function between two `Peer`s: ask one side what is new since the last time, ask the other what it is missing, and
move that. It sees only encrypted entries. A local store, a server over HTTP (`sync.rs`), a server over Iroh and another device (`rpc/store.rs`) are
all `Peer`s.

**Fetching without the password** (`fetch_key.rs`, `app/background.rs`). An operating system starts an app for a moment while nobody is there to enter the
password. For this the app keeps a *fetch key*: two fresh keys and a certificate for them, signed by the device, good for 30 days (90 at most). It signs in at
a server like the device (`login.rs`), but the token only allows calls that read, and the server wraps entries for the fetch key instead of the device. It
checks the device as always, so a removed device gets nothing. Whoever steals the key learns which entries there are, but can neither open nor write any.

Such a run never opens the tenant. It reads a plan, which the last sync left behind, writes what arrives into an *inbox* beside the tenant, and ends whenever it
has to. Both are encrypted with a key of their own, which is part of the fetch key. The next `open` or `sync` of the app checks and takes in the entries
like those of any other peer, and moves the place of the last sync forward only if nobody else moved it meanwhile.

## Who may do what

`trust.rs` reads the `directory` database into a `Directory`: administrators, people, devices, servers whose receipts count, and since when each of
them counts. `access.rs` has the tenant's own rules, `builtin.rs` those that no tenant can change. `rights.rs` answers questions about both for an open
tenant.

The rules are applied twice, by the same functions of `access.rs` and `trust.rs`:

- A **server** (`crates/server/src/host.rs`) sees no content. It decides by the description of an entry, when the entry arrives and when it is handed out.
- A **client** (`guard.rs`) sees the content and decides again when it reads a document, because the server is not trusted.

A **device that syncs directly with another one** does the part of the server. `visible.rs` picks the entries that the other side may see, for a server and
for a device: people may see only documents of their own, or have lost a document key. `from_device.rs` checks what comes in. Two differences to a server
remain: a device goes by the rules as of its last sync, and it can only hand out what it has itself.

Keys belong to people as well as to devices:

- `person.rs` has the key of a person next to those of the devices, `sealed.rs` the documents for certain readers only.
- `recovery.rs` and `rescue.rs` are the ways back after losing all devices.
- `admin_parts.rs` splits an administrator's key into parts and combines them. `app/admin_key.rs` keeps the parts, the requests and the answers
  as sealed documents in the database `userdirectory`. Any two parts open the key for five minutes, on one device and only in memory.
- Guests have no account: `guests.rs` is the side of the tenant, `guest.rs` that of the guest.

## What can be replaced

These traits are the seams of the core. Each has at least two implementations, or is there for an app to implement.

| Trait | For | Implementations |
|---|---|---|
| `store::Backend` | where the entries of a database are | `SqliteBackend`, `FileBackend` (a file for each entry), `MemoryBackend`, one behind a link |
| `store::Stores` | which backend a database gets | `SqliteStores` (plain or encrypted), `FileStores`, `MemoryStores`, `MixedStores` (some databases in another way), `RemoteStores`, `MovedStores` to change from one to another |
| `store::Link` | what connects an app with stores in another process or thread | none; `store::Host` answers on the other side |
| `transfer::Peer` | the other side of a sync | a store, `HttpClient`, `rpc::store` |
| `rpc::Endpoint`, `rpc::Stream` | what carries a direct connection | `crates/iroh`, `rpc::loopback` |
| `cache::CacheStore` | where documents that were read are kept | SQLite, a directory, memory |
| `fulltext::TextExtractor` | the text in attached files | none; an app brings its own |
| `log::Logger` | where messages go | standard error |

`Backend` shows the idea. Thirteen methods are required. The others have a default made of those, and a backend overrides them only where it can answer
faster, for example with an index. A backend knows nothing of rules: drafts, listeners and what a sync still needs are in `Store`, once for
all backends. `tests/backends.rs` compares the backends with random operations; a new one only has to be added to its list.

```rust
let tenant = Tenant::open(id, admin_key, &user, password, keys, None)?.with_stores(Box::new(MyStores::new()));
```

## On disk

```text
<tenant>/<database>/docs/store.db      entries, SQLite
<tenant>/<database>/docs/blobs/        contents of 64 KB and more, named by their hash
<tenant>/<database>/docs/entries/      instead of these two: a file for each entry, and content/ for each payload
<tenant>/<database>/attachments/       the same for files
<tenant>/<database>/summary.cache      rows for queries, SQLite
<tenant>/<database>/documents.cache    documents that were read, SQLite
<tenant>/<database>/past/<time>.cache  summaries of a time in the past
<tenant>/<database>/fulltext.cache     words, SQLite with FTS5, and vectors
<tenant>/<database>/history.cache      values of fields over time, SQLite
<tenant>/<database>/activity.cache     events, SQLite
<tenant>/views.cache                   rows of views, SQLite
<tenant>/fetched/                      plan and inbox of fetches without the password
```

By default a client encrypts these files with SQLCipher, with keys derived from the user's signing key; in `documents.cache` the values are encrypted one by one. A server
leaves `store.db` as a plain SQLite file, because it may share the directory with a Node.js server. The payloads in it are encrypted anyway.

**Caches.** Everything that ends in `.cache` can be deleted and is built again. The files are made the same way (`sqlite/`):

- `CacheFile` locks the file, so that only one process writes to it, and makes it again if it cannot be read.
- `Loose` is a database without a file of its own: in memory, or in a temporary encrypted file if the tenant has a directory. Copies for a second
  process and for drafts are of this kind.
- `Kept` puts both together with a small state, which says up to where in the store the tables are. Full text, history and activity use it. One
  transaction moves rows and state together, so the file always has the state of some moment, and interrupted work goes on from there.

Bringing a cache up to date is the same everywhere: ask the store for the next part of what changed (`Store::changed_part`), read those documents
with several threads, write them down with the new place, go on. Removed entries show as missing numbers (`Store::gaps`); only then are all
documents compared, again in parts.

**Vectors** (`fulltext/vectors.rs`) are fields with the numbers that a model made of a text or a picture. The app has the model, the database only
compares. Each vector is kept twice: with 8 bits per number, and with one bit per number in pages of 256 vectors. A search (`near` in a query) compares the
bits of all pages first, and then the best candidates again with 8 bits. There is no graph to keep up to date, so changes are cheap. Among 59,900
sentences with 512 numbers each, a search takes 14 ms and finds 985 of the 1,000 nearest. Other conditions of the query are answered first, so only
matching documents are compared.

**Places** (`query/geo.rs`) need no index of their own. Latitude and longitude are two numbers in the summary, and `geo` in a query computes the distance
for each row that the other conditions let through. For a circle or a box on the map, an index on the two fields first leaves out what is outside of
the box around it.

## Server

- `hub.rs` has the data directory and opens tenants when they are needed. A tenant that nobody used for a while is closed, which gives back its
  memory.
- `host.rs` is one tenant as the server sees it: what to accept, what to hand out, receipts.
- `http.rs` translates HTTP requests. `direct.rs` sends requests that come over Iroh through the same routes, so the same rules and limits apply.
- `replicator.rs` keeps tenants in step with other servers and is a client of theirs.

The network runs on a single `tokio` thread. Work on stores blocks, so it is handed to a small pool (four threads in `mdb-server`), which keeps
the memory predictable.

The **history index** (`timeline`, in `core`) answers questions about how values changed over time, and knows only what the rules accept.
`timeline/access.rs` notes for each document which verdict its entries got. When the directory changes, `Directory::verdict_inputs` says from which time on
something about this database is different, and only documents with entries from then on are judged again. Groups count with their members at
the time of the entry (`Directory::groups_for`); what somebody may do now, such as a push or a guest's access, goes by the members of today.

## Apps and bindings

`core::app::App` is the interface for apps: a directory, a password, documents and queries as JSON, and `sync`. Two layers are around it:

1. **Generated glue**: `crates/ffi` (UniFFI, for Swift and Kotlin), `crates/dart` (flutter_rust_bridge), `crates/rn` (UniFFI for React Native, also used
   for Node.js) and `crates/wasm` (wasm-bindgen).
2. **A thin layer written by hand in each language**, which is what developers use. It has the same `Tenant` and `Database` everywhere, with what is
   usual there: `async` and `AsyncSequence` in Swift, coroutines and `Flow` in Kotlin, `Stream` in Dart, promises and React hooks in JavaScript.

Two decisions keep these layers small:

- **Rare requests are JSON.** Administration, history, readers, copies and similar functions go through a few calls such as `App::manage` and
  `App::documents`. The hand-written layer gives them types. So a new request needs no new generated function in each binding.
- **Variants of a database are names.** A database in a draft is `draft:ID/NAME`, one that an AI agent writes to is `agent:JSON/NAME`. Every call that
  takes a name works with them.

`crates/sdk` is the same layer for Rust, directly over `App`, with `serde` for the fields:

```rust
let team = Tenant::create("data/team", "Our shopping", "Anna Smith/Acme", "secret")?;
let list = team.database("shopping");
list.create(&Item { title: "Milk".into(), done: false })?;
```

Developers get packages from repositories of their own (`mindoodb-sdk-swift`, `-android`, `-jvm`, `-flutter`, `-react-native`, `-web`, `-node`, `-rust`), which
`sdks/make.py` puts together from this one. [`bindings/ARCHITECTURE.md`](bindings/ARCHITECTURE.md) has the details of each platform.

## Rust in this project

This section is for Rust developers who want to know what to expect: which common practices we follow, where we decided otherwise, and what is still open.

### What we follow

- **A workspace with clear directions.** Logic is in one library, adapters are around it, and no crate below depends on one above. `core` has no
  async runtime and no HTTP server, so nobody has to take these along. Iroh and Tokio are optional features of `sdk` and `server`.
- **Ownership says who depends on whom.** A `Db` borrows its `Tenant`, so the compiler refuses a database that outlives it. What several threads
  share is an explicit `Arc<Mutex<…>>` (`SharedStore`). Open tenants are ordinary values; global state is only for process-wide settings, limits and caches.
- **Closures for transactions.** `Db::edit` takes a closure that returns a `Result`. There is no half-finished change that a caller could forget to
  store or to undo.
- **Small traits with default methods** at the places where something can be replaced, see [What can be replaced](#what-can-be-replaced).
- **Errors are values.** Functions return `Result` and add context on the way. Failures that a caller can react to have types of their own, such as
  `AccessDenied`, `RateLimited` or `MissingDependency`. `unwrap` outside of tests is almost only for locks, where it means that another
  thread panicked before.
- **Little `unsafe`.** It is where C begins: SQLCipher's interface for cryptography, SQLite's file interface, the systems' own service discovery and
  crash logs, and the generated bindings. Database logic, rights and sync have none.
- **Established crates for cryptography**: RustCrypto and dalek for encryption, signatures, hashes and key derivation. We wrote three small parts
  ourselves, on top of these or next to them: Shamir's secret sharing (`shamir.rs`), checking many signatures of the same author with precomputed tables
  (`crypto.rs`), and a table-based AES with which browsers write their local files (`sqlite/aes_table.rs`).
- **Threads end where they begin.** Parallel work uses `std::thread::scope`. Only a few long-lived tasks, such as a live connection, keep a thread.
- **Formatted by `rustfmt`, checked by Clippy**, with the settings in `rustfmt.toml`. Lints are switched off only at single places. Dependencies are
  checked with `cargo audit` before each version.

### What we do differently, and why

- **Calls block, there is no `async` in the core.** SQLite blocks, and most of the time goes into decrypting and merging, which `async` does not speed up. A
  runtime inside would also force itself on every app. So there is one call stack from the app to the disk, and nothing changes between two
  lines unless a lock is given back. Bindings move calls to a background thread, the server uses `spawn_blocking`, and in a browser the
  library runs in a worker.
- **Pull instead of events.** Indexes, views and live queries are brought up to date by whoever reads them. Watchers are only told that
  something changed. Several changes in a row cost one update, and there are no background jobs to stop or to wait for.
- **`anyhow` in a library.** Libraries usually define an error enum. Here most failures only need a good text for people, so `core` returns `anyhow::Error`, and
  the typed failures above are found with `downcast_ref`. For programs, `error.rs` turns them into one list, `ErrorKind`; it is the only place that
  does. The public crate `mindoodb` hides this behind its own `Error`.
- **One large `core` crate** instead of many small ones. Its parts need each other's internals, which `pub(crate)` allows without making them public.
- **SQLite sorts and filters.** Values get a key whose bytes sort like the language (`collate.rs`, `sort_key.rs`), and expressions become SQL where that is
  possible (`summary/sql.rs`). Where it is not, SQL finds too many rows and the expression decides (`expr/eval.rs`).
- **Locks of our own type** (`lock.rs`). In release builds they are those of `std`. In debug builds, and so in the tests, they panic if a thread takes one twice or if
  two are ever taken in different orders, which would sooner or later be a deadlock. The order is always: directory and keys, then
  a summary, then a store; attachments before documents.
- **Panics of Automerge are caught** (`foreign.rs`). Documents come from others, and some damaged changes pass Automerge's checks and make it panic
  later. All foreign bytes go through this one file. It limits their size first and turns a panic into an error, so that only this one document
  cannot be read. In browsers a panic cannot be caught; there it ends the worker.

### What is still open

- `sdk::Error` says of what kind it is (`ErrorKind`). The packages for the other languages still give only the text of most errors.
- `core` makes most of its modules public, more than users of the library need. Only the interface of `sdk` is meant for programs, and it may still
  change before version 1.0.
- Continuous integration (`.github/workflows/checks.yml`) covers Rust only. The packages for the other languages and `cargo audit` are run by hand.
- The cryptography of SQLCipher is chosen by a compiler flag in `.cargo/config.toml`. Cargo does not pass it on, so programs that use the crate have to set
  it themselves. `crates/sdk/build.rs` says so when it is missing.

## Tests

Unit tests are next to the code, all others in `crates/*/tests`.

- **Ported tests** are in the files `ts_*.rs`. The comment `// ts: <File> › <title>` names the original, and `interop/parity.cjs` counts them into
  [`PARITY.md`](PARITY.md). One Rust test may cover several originals.
- **Both implementations against each other**: `interop/` lets them work on the same directory and the same server, through the same scenarios.
- **Damaged input**: `tests/garbage.rs` feeds broken data to everything that reads foreign text or bytes. It finds mistakes that ported tests
  cannot, because the original may make them as well. `tests/absurd_numbers.rs` puts times and sizes at the edge of what fits into signed entries, and
  `tests/from_device.rs` says what a device refuses to take from another one.
- **Coverage**: `coverage.py` shows which lines no test reaches.
- **Browsers**: `crates/wasm/src/checks.rs` and `bindings/web/test` run in Chromium and WebKit.
- **Bindings**: each package has a test that goes through its whole interface. `bindings/react-native/test/common.ts` has the shared ones for Node.js and browsers.
- **Measurements**: `core/tests/benches.rs` and `server/tests/benches.rs` are ignored in normal runs. Their first lines say how to start them.

For writing tests: `tests/common/crew.rs` has people with keys and a tenant, `server/tests/common/net.rs` a server in the same process, and `clock::fix` sets
the time. `each.py` runs each test by itself and shows where a hanging one waits. `MINDOODB_LOCKS=<file>` writes wrong lock orders into a file
instead of stopping. Cargo starts every program through `limited.py`, which stops it at 4 GB of memory (`LIMIT_GB`), and a test program after ten
minutes (`LIMIT_SECONDS`). `LIMIT_SHOW=1` tells how much was used: look at that before a test runs many more rounds than usual.

## Compatibility with the TypeScript implementation

You can skip this section unless you use the [TypeScript implementation](https://github.com/klehmann/MindooDB) or its data.

Both read and write the same formats: entries and their signatures, the sync protocol (`sync-v5`), the SQLite tables of a store, identity files, key bags, and
the JSON of queries, views and formulas. Clients of both kinds can share a tenant, and servers of both kinds can sync with each other. A server can
move between the two programs with its data directory, one program at a time. As long as both exist, the TypeScript implementation is the reference
for how something behaves, which is why many comments in the code name its files.

| TypeScript | Here |
|---|---|
| `ContentAddressedStore` | `store::Backend` for keeping entries, `store::Store` for the rules around them |
| `ContentAddressedStoreFactory` | `store::Stores` |
| `BaseMindooTenant`, its factory | `Tenant`; there is no factory |
| `BaseMindooDB` | `Db`, with its methods in `db.rs`, `edit.rs`, `files.rs`, `history.rs`, `sealed.rs` and others |
| `LocalCacheStore` | `cache::CacheStore` |
| Promises and events | calls that wait, and watchers that say only that something changed |

`bindings/haven` offers the interfaces of the TypeScript package over this core, for programs that were written for it.
