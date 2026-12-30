# How this is built

For someone who knows the TypeScript variant and wants to find their way here. The formats are the same: entries and their
signatures, sync-v5, the SQLite tables of a store, identity files, key bags, the JSON of queries, views and formulas. The ideas are
the same, too. What differs is how the parts are cut, and the last section says why.

## The parts

```mermaid
flowchart TB
  subgraph programs [Programs and bindings]
    ffi["ffi: Swift and Kotlin"]
    dart["dart: Flutter"]
    rn["rn: React Native"]
    wasm["wasm: browser"]
    server["server: mdb-server"]
    cli["cli: mdb"]
  end
  subgraph core [core]
    app["app: what a native app needs"]
    derived["summary, query, view, fulltext, timeline, activity"]
    db["tenant, db, doc: documents"]
    trust["trust, access, rights, guard: who may do what"]
    sync["transfer, sync, rpc: exchange"]
    store["store: entries"]
    sqlite["sqlite: files, SQLCipher"]
  end
  iroh["iroh: direct connections"]
  web["iroh-web: the same for browsers"]
  ffi --> app
  dart --> app
  rn --> app
  wasm --> db
  cli --> db
  server --> trust & sync & store
  server -.optional.-> iroh
  app --> db & derived & sync
  ffi & dart & rn --> iroh
  wasm -. on demand .-> web
  derived --> db
  derived --> sqlite
  db --> trust --> store
  sync --> store --> sqlite
  iroh --> sync
```

`core` is one library without an async runtime and almost without global state (only the logger). Every call waits until it is done.
Some use several threads meanwhile, for reading many documents or for a sync; only a live channel keeps one afterwards. The bindings move calls to a background thread, the server gives each request a thread, and in a browser
the whole library is in a worker. Only the server uses `tokio`, and `iroh`, which hides it.

## From a change to the disk, and back

A database is a list of **entries**. Each has a signed description (`EntryMeta`: id, document, type, author, time, what it builds on)
and encrypted content, which is a change or a snapshot of an Automerge document. Entries are never changed, and their id is made
from their content. Everything else can be computed from them.

**Writing** (`Db::edit`): load the document, let the caller change a draft of it (`edit.rs`), ask the rules (`guard.rs`), take the new
Automerge change, encrypt it with the document's key, sign it (`entry.rs`), put it in the store, tell whoever watches (`watch.rs`).

**Reading** (`Db::get`): list the descriptions of the document's entries, leave out those whose author was not allowed to write them
(`trust.rs` for the time of the change, `guard.rs` for the content), choose the best snapshot and what has to be replayed on it
(`plan.rs`), decrypt and apply. `cache/docs.rs` keeps the result, so that the next time only new entries are applied. The cache never
decides what counts: the first two steps are done every time.

**Following**: a store numbers its entries in the order in which they arrive. Whoever keeps something derived from documents
remembers the last number and asks for what came later (`feed.rs`, `Store::changed_docs`). That is how the summary follows the
store. Queries read the summary, views and the full-text index follow it in the same way. Nothing of this runs in the background:
it is brought up to date by the call that needs it. All of it can be deleted and is built again. If an app asks for the same fields a second
time, and nobody declared an index for them, the summary makes one itself (`Table::is_reading`): with nothing but these fields in it, there is far less to
read and to decrypt. It keeps twelve of them.

**Syncing** (`transfer.rs`) is one function between two `Peer`s: ask one side what it has since the last time, ask the other what it is
missing, move that. It sees only encrypted entries. A store, a server over HTTP (`sync.rs`), a server over Iroh and another device
(`rpc/store.rs`) are all `Peer`s.

## What can be replaced

| Interface | For | What is there |
|---|---|---|
| `store::Backend` | where the entries of a database are (TypeScript: `ContentAddressedStore`) | `SqliteBackend`, `FileBackend` (a file for each entry), `MemoryBackend`, one behind a link |
| `store::Stores` | which backend a database gets (`ContentAddressedStoreFactory`) | `SqliteStores` (plain or encrypted), `FileStores`, `MemoryStores`, `MixedStores` (some databases in another way), `RemoteStores`, `MovedStores` to change from one to another |
| `store::Link` | what connects an app with stores in another process or thread | none; `store::Host` answers on the other side |
| `transfer::Peer` | the other side of a sync | a store, `HttpClient`, `rpc::store` |
| `rpc` streams | what carries a direct connection | `crates/iroh`, `rpc::loopback` |
| `cache::CacheStore` | where documents that were read are kept (`LocalCacheStore`) | SQLite, a directory, memory |
| `fulltext::TextExtractor` | the text in attached files | none; an app brings its own |
| `log::Logger` | where messages go | standard error |

A backend has thirteen methods it must have and about as many it may have, if it can answer something faster than with the
others. It knows nothing of rules: drafts, listeners and what a sync still needs are in `Store`, once for all backends. This is the
main difference to TypeScript, where each store implements the whole `ContentAddressedStore`. `tests/backends.rs` compares backends with
random operations; a new one only has to be added to its list.

```rust
let tenant = Tenant::open(id, admin_key, &user, password, keys, None)?.with_stores(Box::new(MyStores::new()));
```

## Who may do what

`trust.rs` reads the `directory` database into a `Directory`: administrators, people, devices, servers whose receipts count, and since when.
`access.rs` has the tenant's rules, `builtin.rs` those that no tenant can change. `rights.rs` answers questions for an open tenant.

The rules are applied in two places. A **server** (`server/host.rs`) sees no content. It decides by the description of an entry, when it
arrives and when it is handed out. A **client** (`guard.rs`) sees the content and decides again when it reads a document, because the
server is not trusted. Both use the same functions of `access.rs` and `trust.rs`.

People, not only devices, have keys (`person.rs`): documents for certain people are in `sealed.rs`, ways back after losing all devices in
`recovery.rs` and `rescue.rs`. An administrator's key can be shared among a person's devices: `admin_parts.rs` splits and combines it (the
same format as in Haven), and `app/admin_key.rs` keeps the parts, requests and answers as sealed `wks_` documents in `userdirectory`. Any
two parts open it for five minutes, on one device and only in memory. Guests without an account are in `guests.rs` (for the tenant) and `guest.rs` (what a guest does).

## On disk

```text
<tenant>/<database>/docs/store.db    entries, SQLite with the tables of TypeScript
<tenant>/<database>/docs/blobs/      contents of 64 KB and more, named by their hash
<tenant>/<database>/docs/entries/    instead of these two: a file for each entry, and content/ for each payload
<tenant>/<database>/attachments/     the same for files
<tenant>/<database>/summary.cache    rows for queries, SQLite
<tenant>/<database>/documents.cache  documents that were read, SQLite
<tenant>/<database>/past/<time>.cache  summaries of a time in the past
<tenant>/<database>/fulltext.cache   words, SQLite with FTS5, and vectors
<tenant>/<database>/history.cache    values of fields over time, SQLite
<tenant>/<database>/activity.cache   events, SQLite
<tenant>/views.cache                 rows of views, SQLite
```

A client opens these files with SQLCipher and keys derived from the user's signing key; `documents.cache` has values that are
encrypted one by one. A server leaves `store.db` as it is, see the README.

All the caches are made the same way (`sqlite/`). `CacheFile` is a file that can be thrown away: it locks the file, so that only one
process writes to it, and makes it again if it cannot be read. `Loose` is a database without a file of its own: in memory, or in a
temporary encrypted file if the tenant has a directory; copies for a second process and for drafts are of this kind. `Kept` puts
both together with a small state (JSON in a table), which says up to where in the store the tables are; full text, history and activity
use it. A transaction moves rows and state together, so a file always has the state of some moment, and what was interrupted goes on
from there.

Bringing one of them up to date works the same everywhere: ask the store for the next part of what changed since the state
(`Store::changed_part`), read those documents with several threads, write them down with the new place, go on. That something was
removed from the store is seen by comparing how many numbers are missing in it (`Store::gaps`); only then all documents are compared,
again in parts.

**Vectors** (`fulltext/vectors.rs`) are fields with the numbers that a model made of a text or a picture; the app has the model, the
database only compares. They are in the same cache as the words, twice: with 8 bits for each number, and with one bit in pages of 256
vectors. A search (`near` in a query) reads all the pages, which is little, compares bits, and compares the best thousand and more again
with 8 bits. There is no graph to keep up to date, so it is as quick to change as words are, and exact enough: of 59,900 sentences with
512 numbers it takes 14 ms and finds 985 of the 1000 that are really nearest, and others that are as near within 0.002 for the rest. What else the query asks for is answered first, and
the nearest are looked for among those documents only.

**Places** (`query/geo.rs`) need no index of their own. A document has latitude and longitude as two numbers, which are in the summary like
all others. `geo` in a query computes the distance for each row that the rest lets through. For a circle or a box on the map, an index on
the two fields first leaves out what is outside of the box around it.

## Server

`hub.rs` has the data directory and opens tenants when they are needed. `host.rs` is one tenant as the server sees it: what to accept,
what to hand out, receipts. `http.rs` translates requests; `direct.rs` sends the same requests through the same routes when they come over
Iroh. `replicator.rs` keeps tenants in step with other servers and is a client of theirs. A tenant that nobody used for a while is
closed, which gives back its memory.

The **history index** (`timeline`) knows only what the rules accept. `timeline/access.rs` notes for each document which verdict its entries
got. When the directory changes, `Directory::verdict_inputs` says from which time on something about this database is different, and only
documents with entries from then on are judged again. Groups count with their members at the time of the entry (`Directory::groups_for`);
what somebody may do now, a push or a guest's access, goes by the members of today.

## Native apps

`core::app::App` is the small interface for them: a directory, a password, documents and queries as JSON, `sync`. It covers a tenant from
founding it or joining with an invitation up to views, full text, history and files. Two layers are around it:

1. Generated: `crates/ffi` with UniFFI for Swift and Kotlin, `crates/dart` with flutter_rust_bridge, `crates/rn` with an
   older UniFFI for React Native. Calls block and JSON is text; in `rn` they are promises, as JavaScript has only one thread, and
   nothing calls into JavaScript: it asks for the next change (`Changes::next`) and the next step of a sync (`SyncRun::next`).
2. Written by hand, thin, and what apps use: `Tenant` and `Database` in `bindings/swift/Sources`, `bindings/android/mindoodb` and
   `bindings/dart/lib`, `bindings/react-native/src`. Calls are asynchronous, rows are typed in Swift and Kotlin, changes are an `AsyncSequence`, a `Flow`, a `Stream` or
   a callback; `useQuery` and `useView` are hooks on top of it.

`App::create` makes the id of the tenant itself and takes a label for people; names of persons need an organization. Files go in and out
whole, or piece by piece (`app/files.rs`): `FileWriter` hands the pieces to a thread that is inside of an `edit`, so a file belongs to
its document when all of it is there, or not at all. `FileReader` reads anywhere in a file.

Changes of several values (`app/edit.rs`): `edit_doc` takes a list of steps as JSON and makes them one change. `since` is the version somebody
read, as the names of its heads; a text is then compared with that version, so that what others wrote stays. `Values.*` and `Query.*` of
the SDKs only write such steps and filters in the way of their language.

`sync_with` goes through the databases in steps and tells after each portion how far it is. `cancel_sync` ends it after the current one;
what has arrived stays.

`watch_query` and `watch_view` find out which databases a query or view shows, and tell of changes in any of them. The SDKs then ask
again; a stored view only reads what changed. A source of a view can be in another tenant: `app/others.rs` knows those that are open in
this process. The rows are kept in the `views.cache` of the tenant that was asked. `app/walk.rs` is `view::Navigator` for the SDKs: one object
with one method, `ask`, which takes and returns JSON (`Op` lists all requests). So a new function needs no new binding, only a line in
the wrapper of each language. It reads rows as they are and only looks for changes when `update` is asked for.

**More with documents** (`app/documents.rs`): readers, copies, conflicts and the words in files are one call with JSON, `App::documents`, as
`App::manage` is for people and rights. So a new question needs no new function in five bindings. `App::database` answers the same questions
with the names of the TypeScript variant, for a client that has its interface.

**Drafts** (`app/draft.rs`) need no calls of their own for documents: a database in one has the name `draft:ID/NAME`, and `App::db`
opens it. So everything that takes a name works there. Names in a query or a design are those of the draft, too, and whoever watches also
hears of changes in the live database, which show in a draft. A sync takes no such name.

**Agents** work the same way: what is written to `agent:JSON/NAME` carries the attribution in that JSON, for each call that writes, and
NAME can be one of a draft, or the draft can be around it. Reading, watching, views and rules drop the mark (`draft::unmarked`,
`draft::base`), so runs of an agent do not get a cache of their own each.

**Questions about the whole history** (`queryHistory`, `agentRuns`, `durations`, `transitions`, `trend`, `changeStats`), its setup, and the
scan of entries are requests of `App::documents`, JSON in and out, as are readers, copies and conflicts. No binding had to be generated
anew for them. This layer adds the names of people to the keys in the answers (`show::Names`) and puts the devices of a person together.

**Device to device** (`app/direct.rs`). `start_direct` takes an `Endpoint`, publishes its id with a label in `userdirectory`, and answers
others. The key of the endpoint is derived from the signing key of the device and the id of the tenant, so there is no file for it. A
sync goes through the same steps as with a server (`Other::Server`, `Other::Device`). But a device is no server whose word counts:

- What it hands out goes by the rules for the person at the other device. Someone who may only read their own documents gets none.
- What it takes, from either direction, goes through `from_device.rs`: receipts only if a trusted witness signed them, otherwise the
  author must be allowed to write now, and the entry is as new as any that was never on the server.
- It creates no database because somebody else has it, and does not take receipts from the other device.

`crates/iroh/src/near` finds devices in the same network by DNS-SD (`_mindoodb._udp`, the name is the endpoint's id). On Apple's systems
the system does it (`dns_sd.h`), because an app may not send multicast itself; elsewhere `mdns-sd` does. On Android `android.rs` gets
the Java VM of the process, for the multicast lock and the name servers, so an app has nothing to hand over.

**Administration** (`app/admin.rs`). People, groups and rights go through a single call, `App::manage`, with a request and an answer in
JSON. `Administration` in each language is what gives them types, so a new request needs no change in the glue.

When limits are set for all databases, `directory` and `userdirectory` first get a policy of their own that keeps them open. Otherwise
servers would refuse what the administrator writes there later.

**Behind the interfaces of the TypeScript variant** (`bindings/haven`). For a program that was written for the package `mindoodb`, this is a
module with the same names, over the core in a browser. What the core does not do yet stays with the original classes:

- `tenant.ts` opens databases of the core and hands entries back and forth, so both sides know the same. That includes receipts that come
  later for entries that are there already (`App::waiting_ids`, `App::take_receipts`).
- `directory.ts` sends the calls about people, groups, rights, keys and guests to `App::directory` (`app/directory.rs`), which knows the
  names and the JSON of `MindooTenantDirectory`. The history of people, groups and rights comes as steps (`past.rs`), each with one thing and
  what it is from then on; the layer makes the nodes of them that Haven goes through.
- `person.ts` does the same for everything a tenant knows about its user, over `App::person` (`app/person.rs`): the keys and devices of the
  person, certificates, joining, recovery contacts and paper, shares, sealed values and signatures. After a change, `handOver` in `tenant.ts`
  gives the app's key bag and identity what is new, because the app keeps those.
- `ways.ts` finds out what a store of the original stands for: a server, also one with a ticket or for somebody else's keys (an
  administrator's), or another device. The core syncs with all of them itself. For Iroh, Haven keeps its own connection, which it has in
  the browser and in its native apps: the worker sends the page each frame, and the page the answer (`syncOf` with `carry`). When others
  ask this device, Haven still answers: `store.ts` has everything that they may ask (`App::ask_store` over `asked.rs`, the same code
  as `rpc` has), and `is_genuine` and `refuses_from_device` are what Haven checks before it takes an entry. Only for two stores of which
  the core knows neither, for example in memory, the original's code compares them.
- `db.ts` and `doc.ts` have databases and documents. Reading, writing and queries use the calls that the packages use, too. The rest goes to
  `App::database` (`app/database.rs`): readers, history, conflicts, text cursors, copies, words and care, with the names and the JSON of
  `MindooDB`. A change with files is one call, `App::write_doc`, so either all of it is stored or nothing. How a database is set up and its
  folders are ordinary documents, so that code is borrowed from the original.
- `drafts.ts` has drafts. A database in a draft has a name of its own for the core, `draft:ID/NAME`, and so has one as it was:
  `past:TIME/NAME`, `past.trusted:TIME/NAME` by the clock of the servers, `past.kept:TIME/NAME` if what it builds shall stay until
  `forgetPast`. Everything that takes a name works there, too (`app/draft.rs`).
- The app gets a wrapper around the tenant (`faceOf` in `tenant.ts`). For the app `directory` and `userdirectory` are databases of the
  core. The original goes on with its own copies, because it still answers some questions itself. `giveBack` hands it what the core
  wrote or fetched, with the receipts, and tells every tenant object of this person. While the core is being fed, nothing may wait
  for the original: it may ask the core for a key, which waits for the feeding.
- A copy of a sealed document gets readers of its own (`copy.rs`): those that are named, or only who copies. With history it needs the name
  of a key, because everyone who has that key reads all of it.
- The text of files for searching: the app has the programs that read a PDF or a Word file, and they need time. So the index
  only notes such files (`FullText::unread_files`), the app reads them before it searches, and `take_file_text` puts the words in.
  A file is read once, until it changes.
- The core of a person's tenant stays open as long as the app has a tenant object of it that was not closed. With the last one it is
  closed, so its keys leave the worker. `deleteLocalTenant` deletes what is left of one that nobody can open any more.
- `views.ts` has views and navigators over `app/walk.rs`. Marks are kept in JavaScript, because there they are set without waiting, and
  sent before the next step. Folders of documents (`withFilingStore`) are part of the design, as `filing`. Views with functions stay with
  the original: for them only JavaScript knows the values. Haven has these for the views that people make there. They may show databases of
  several persons, so Haven keeps their rows itself, and only the documents come from the core (`test/own.js`).
- The tests in `bindings/haven/test` ask both variants the same and compare the answers.

What is not asked for a thousand times a second does not get a function of its own in each binding. `App::manage` (`app/admin.rs`) takes JSON such
as `{"do":"addToGroup",…}` and answers in JSON: members, groups, rules, administrators, named keys, links for guests, what is published for
others, recovery. `App::documents` does the same for documents: readers, copies, conflicts, archives. `App::guest` needs no tenant. So a new one of
these is a line in the core and a method with types in each language, and no library has to be generated again.

All SDKs use the same names, as far as the languages allow: `share` in Swift is `share` in Dart. Streams of changes are nouns where a
language has streams (`changes`, `serverChanges`) and begin with `on` where it takes callbacks.

Whoever needs more than that adds a method to `App`, to `crates/ffi/src/app.rs`, `crates/dart/src/api.rs`, `crates/rn/src/lib.rs` and `crates/wasm/src/app.rs`, to the four `Database` or
`Tenant` classes, and to those of `crates/sdk`. Each package has a test that goes through all of it.

The library gets into an app as an xcframework, as an AAR with one `.so` per processor, and for Flutter by `hook/build.dart`, which
picks the file for the platform out of `native/`. For Java on servers and desktops it is one jar with a library per platform. For React Native it is a library that `@ubjs/react-native` opens; the same TypeScript
runs in Node with `@ubjs/node`, which is how the tests run.

**Node.js** (`bindings/node`) is that made into a package: `build.sh` compiles the TypeScript of React Native with `#core` for Node, and puts the library
for macOS, Linux and Windows next to it. `library.js` picks the one that fits. The core works in threads of its own, so a server goes on
meanwhile. A process ends when nothing listens any more. `sdks/computers.sh` builds the libraries, for this and for Java.

**Java servers and desktops** (`bindings/jvm`). The Kotlin sources and most tests are those of `bindings/android/mindoodb`, because they use
nothing of Android; only the libraries and the build are different. So whoever changes them runs both builds. What a server does and an app
does not is in `ServerTest`: many tenants open at once, many threads. `build.sh` makes the libraries for macOS, for Windows with cargo-xwin, and for
Linux in a container with glibc 2.31, which decides on which systems it runs. JNA finds them in the jar by the name of the platform.

**Programs in Rust** (`crates/sdk`, the crate `mindoodb`). It has the same `Tenant` and `Database`, directly over `App`, with serde for the
fields. What is different from the other languages:

- **Calls wait.** The core does, and a runtime of its own would force one on every program. So there are no futures; async programs use
  `spawn_blocking`, and closures tell them about changes. Such a closure runs on the thread that writes and must not call the database.
- `crates/iroh` has a Tokio runtime inside. Nothing may wait for it or drop it on a thread of another runtime, so it does both `aside`.
- **The setting for SQLCipher** in `.cargo/config.toml` does not reach programs that depend on the crate, because Cargo reads only that of the
  program. The guide names it, and `crates/sdk/build.rs` says so when it is missing. For the same reason `sdks/try.sh rust` builds outside of
  this directory.
- What developers get is the source of `crates/sdk`, `core` and `iroh`, not a library.

**Blood** is in a repository of its own, `mindoodb-sdk-blood`, because people work there: its package makes questions in JSON, and never calls anything itself.
Programs answer them by `mdb-c`, a library with five C functions around `App`, and apps by `npm/ask.js` over the SDK for React Native. Both have to
read and write the same JSON: `sdks/blood/test.sh` runs the first against a server, `sdks/blood/ask.test.mjs` the second on the core by the
package for Node.js.

**Browsers** (`bindings/web`). The TypeScript of React Native again, with another `#core`:

- `src/core.ts` has what is generated elsewhere. Each call is a message to a worker, because only there files can be used without
  waiting. `src/worker.ts` answers one after the other, with `crates/wasm/src/app.rs` around `App`.
- There is no second thread. So a sync runs in parts (`App::start_sync`, `App::sync_part`) of about 100 ms, and what the app asks
  meanwhile comes in between. Only a single request to the server cannot be interrupted.
- News of the server come through a `fetch` that stays open. `App::news_address` has the address with a token.
- `core::disk` replaces small files such as `account.json` as a whole. In a browser each is a tiny SQLite file, because OPFS
  cannot rename.
- Cryptography is several times slower there than in a native program. So a signature is checked once and then remembered, stores keep a
  write-ahead log (which needs a connection of its own, `sqlite::open`), and a sync moves more entries at a time. SQLCipher uses the same
  provider as elsewhere (`sqlite/cipher.rs`), but writes with table-based AES (`sqlite/aes_table.rs`), and the build needs `simd128`.
- WebCrypto is not used: it only answers later, and the core cannot wait in the middle of something.
- While a sync computes, the browser already fetches what is needed next (`transport::ahead`, `Peer::scan_ahead`, `Peer::get_ahead`).
  Between two parts the worker waits for the answer that was asked for last, for nothing else.
- Up to four more workers, on phones two, the helpers (`src/helper.ts`), do what needs neither files nor keys of the tenant. The page starts them,
  because only that works with every browser and bundler, and ends them after ten seconds without work. If one fails, nobody asks them
  again, and the core does all of it itself, with the same result.
  - Before a query they replay documents (`summary/elsewhere.rs`). They get entries that were already judged and decrypted, and run the
    same `Document::load_from`. An answer only counts if nothing it depends on has changed since.
  - During a sync they check signatures as soon as the list of entries is there (`crypto::soon`, `to_check`). What they found right is
    not checked again; everything else is checked as if they did not exist.
- Several tabs: only one worker can have the files (a lock of the browser), so the core runs in one tab, and the pages of the others send
  their calls there with a `BroadcastChannel` (`line.ts`). A tenant that is open in several tabs is open once in the core. Each page has a
  worker that waits for the lock. When the tab with the core is closed, even in the middle of a call, the next worker starts it, and
  every page opens again what it had open, goes to the same row of its views, and looks again at what it follows. Calls are repeated,
  except a change that was under way (one at most): it fails and says that nobody knows whether it was stored. An iPhone stops hidden
  tabs, so there one that is hidden lets go of the files.
- Workers send with a `BroadcastChannel` but do not listen: WebKit crashes when a worker ends that has just got something this way.
- Files come and go as `Blob`, which a browser may keep on disk. There are no paths.
- The core cannot wait for an answer over Iroh, and there is no request that blocks. So a call to such an address ends with `NotYet`
  (`rpc::Later`), the worker takes the question, brings the answer while other calls get their turn, and does the same part of the sync
  again, with all answers since the last batch at hand. That is harmless for a sync, where everything may happen twice, and only a sync
  can do it. `src/direct.ts` brings the answers with `crates/iroh-web`, a module of its own that is loaded on demand, in the worker
  that has the core. Frames of other devices go to `App::reply_to_device`. If the core moves to another tab, the endpoint starts
  there again.

The notes apps in `bindings` are built the same way:

- One object holds the notes on screen. `observe` fills it, now and after every change, whether the user or a sync made it.
- Calls go to background threads by themselves, also while a sync is running.
- The password is random and only in the keychain or the Android keystore; on a desktop with Java people type it. It protects the private keys in `account.json` and `keys.bag`;
  SQLCipher's keys come from the signing key. `App::change_password` therefore writes only these two files: first the new bag as
  `keys.next`, then the account, which decides which password is right, then `keys.bag`. `open` finishes what was interrupted.
- People add their own devices without an administrator. `request_to_join` makes the keys of the new one and returns a join request as
  text; `add_own_device` on another device of the person signs a certificate for it in `userdirectory` and wraps the person's key for it
  (`certificates.rs`); `enter` finds the tenant by the server's device discovery. The right to do so is given when somebody is let in and
  when a tenant is founded. The same text can go to an administrator, `read_request` and `decide_join_request`.
- `app/local.rs`: which databases are here, and deleting one or the whole tenant from this device only. A place of the last push and the
  receipts say what the server does not have. A deleted database is marked in the store of `directory`, so that `sync` leaves it out.
- **An administrator can have a tenant deleted from a device.** `App::sync` looks for that order before anything else and after `directory` came,
  deletes everything, and fails with `Wiped`. The server gives such a device only the document with the order, also when it is revoked or its
  person took the certificate back: `Tenant::encryption_key_to_wipe`.
- An administrator can let a second device of a person in as well, but it has no keys at first: only a device of the person can give it
  the keys. `waiting_devices` lists it there with a code to compare, `decide_device` answers. Until then `is_approved` is false.
- Servers answer an address only a few times in a minute when it asks for its tenants. `enter` takes that for "not yet".
- When the app goes to the background it calls `pause`, so the next start is quick.

SQLite and SQLCipher are part of the library, compiled in; the app does not link the SQLite of the system.

**What developers get** are repositories of their own, `mindoodb-sdk-swift`, `-android`, `-jvm`, `-flutter`, `-react-native`, `-web`, `-node` and `-rust`. Nobody
works there: `sdks/make.py` puts them together from `bindings`, with the built library, a guide and an example that uses the package like
any app. `docs/guide.md` is one text for all of them with the code of every language; `sdks/guide.py` leaves in what is for one,
and writes names in the text the way Rust does. `sdks/rust_snippets.py` compiles all code for Rust in it. Apple's
library is a dynamic framework, because the static one has 250 MB for each processor and GitHub takes no file above 100 MB.
`sdks/no_paths.py` takes the home directory of whoever built them out of the libraries.

**When something goes wrong inside of the library**, an app developer should see where. `crash.rs` keeps the place of each panic, because Rust gives
only the message to whoever catches it. Every binding adds it, so the error in the app ends with `(crates/core/src/….rs:77)`: `sdks/panics.py` changes the
Swift and Kotlin that UniFFI writes, `dart/src/handler.rs` and `rn/src/lib.rs` do it in Rust, and the browser asks for `last_panic`. On phones the
line is in the log of the system as well, without what a message quotes from the data. Crashes that are no panic leave only addresses. For them `sdks/symbols.sh` builds with
line numbers and moves these into files of their own, dSYM for Apple and `.so` for Android, so the libraries stay as small as before. `make.py`
packs them and `push.sh` puts them at the release, since they fit only the very build they come from. `CRASH=1` builds the libraries for
Swift and Android with a function that crashes on purpose; never release those.

## Tests

Tests for a browser are in `crates/wasm/src/checks.rs` and `bindings/web/test`, and run there. Those of the TypeScript interface are in
`bindings/react-native/test/common.ts`, for Node and browsers. Unit tests are next to the code, all others in `crates/*/tests`. `ts_*.rs` are ports: the comment `// ts: <File> › <title>` names the
original, and `PARITY.md` counts them. `tests/common/crew.rs` has people with keys and a tenant, `server/tests/common/net.rs` a server in the
same process. `interop/` runs both implementations against each other: same directory, same server, same scenarios.

`core/tests/benches.rs` and `server/tests/benches.rs` measure with much data. They are ignored in normal runs; their first lines say how
to start them.

Locks come from `lock.rs`, not from `std`. In debug builds, so in all tests, they fail at once if a thread takes one twice, or if two are
ever taken in different orders, which would end in a standstill sooner or later. `MINDOODB_LOCKS=<file>` writes all such places into a file instead.
`clock::fix` sets the time for a test. `each.py` runs each test program by itself and shows where a hanging one waits.
Cargo starts every program through `limited.py`, which stops it at 4 GB of memory (`LIMIT_GB`), and a test program after ten minutes
(`LIMIT_SECONDS`); `each.py` has the same limit for memory. `LIMIT_SHOW=1` tells how much it was: look at that before a test runs many more
rounds than usual.

What the ported tests do not find is a mistake that the reference makes as well. For that there is `tests/garbage.rs`, which feeds damaged input to
all readers of foreign text and bytes and checks properties (what `format` writes means the same when it is read), and `coverage.py`, which shows
what nothing reaches. `tests/from_device.rs` says what a device refuses of another one.
`tests/absurd_numbers.rs` puts times and sizes at the edge of what fits into signed entries and then does with the database all a program can do.

The content of a document comes from whoever may write it, and Automerge takes some damaged changes for sound and panics later; others claim
billions of rows in a few bytes. So everything that gives Automerge bytes of others goes through `foreign.rs`: it counts the rows first (at most
50 million per column; in the few records that a server reads about as many as there are bytes) and turns a panic into an error, so that only
that one document cannot be read. A panic while a lock is held would block the whole tenant. In browsers a panic cannot be caught.

## Differences to TypeScript, and why

- **Waiting instead of promises.** One call stack from the app to the disk. No state can change between two lines unless a lock is
  given back. An app needs a thread for it, which every platform has.
- **Pull instead of events.** Summaries, views and live queries are brought up to date by who reads them. An app is told that something
  changed (`watch.rs`) and asks when it wants to. Several changes in a row cost one update.
- **One type per thing.** `BaseMindooDB.ts` is `db.rs`, `doc.rs`, `edit.rs`, `files.rs`, `history.rs`, `sealed.rs` and others here. They extend
  `Db` with methods, so for the caller it is still one object.
- **Sharing is explicit.** `Db` borrows the `Tenant`, so a database cannot outlive it. Stores are behind a lock (`SharedStore`). The order is
  always: directory and keys, then a summary, then a store; attachments before documents.
- **SQLite sorts and filters.** Values get a key whose bytes sort like the language (`collate.rs`, `sort_key.rs`), and expressions become SQL where
  that is possible (`summary/sql.rs`). Where it is not, SQL finds too many rows and the expression decides (`expr/eval.rs`).
