# mindoodb-rs (internal)

Goal: feature parity with the TypeScript implementation, with every one of its tests
reimplemented here and passing. `PARITY.md` shows how far that is.

Question: does a Rust core make MindooDB easier to embed in native apps, and does
it give a predictable memory footprint on small devices (router with 1 GB RAM)?
The spike answered yes to both. Not published, not production-ready. Reference is `../mindoodb` (TypeScript, 0.5.2),
which this spike does not change.

## What is here

| Path | Content |
|---|---|
| `crates/core` | entry layout v1 and signatures, AES-GCM/RSA-OAEP/PBKDF2, Automerge documents, SQLite store (same tables as TS), trust decisions from the directory, sync-v5 client (scan, pull, push), `Session` facade |
| `crates/server` | `mdb-server`: one tenant, one database, enough of sync-v5 for Rust and TS clients |
| `crates/cli` | `mdb pull\|push\|verify\|create\|edit` for tests and measurements |
| `crates/ffi`, `bindings/swift` | UniFFI probe (Swift runs, Kotlin is only generated) |
| `crates/dart`, `bindings/dart` | flutter_rust_bridge probe, run as a Dart program, not in a Flutter app |
| `crates/wasm`, `bindings/web` | browser probe, run in Chromium and WebKit |
| `interop` | seed, compatibility check, memory measurement |

## Not covered

Policy rules, the directory in the Rust server (it trusts a static file), attachments, sealed documents beyond their signature layout, views, full
text, drafts, purge, Iroh, live feed, rate limits, TLS, scan filters, bloom filter.
RAM figures of `mdb-server` are therefore a lower bound for a full server.

Fixture files contain the raw keys of throwaway test identities. Never use them
with a real tenant.

## Run

```bash
./test.sh                                       # all core tests: layouts against TS vectors, store, directory, login
node interop/init-server.cjs DATA admin.json    # Node server data dir
MINDOODB_SERVER_PASSWORD=server-pass node ../mindoodb/dist/node/server/server.js -d DATA -p 1891
node interop/seed.cjs http://127.0.0.1:1891 admin.json fix.json 100 3
./interop/check.sh fix.json WORKDIR             # Rust <-> Node server <-> TS, Rust server <-> TS
MDB_TENANT=DIR cargo test -p mindoodb-core --test ts_tenant -- --ignored && node interop/directory.cjs DIR
MDB_IDENTITY=FILE cargo test -p mindoodb-core --test ts_identity -- --ignored && node interop/identity.cjs FILE
./bindings/swift/build.sh && build/swift/swift-probe fix.json store.db
./bindings/web/build.sh && PLAYWRIGHT_DIR=... node bindings/web/probe.cjs fix.json chromium "Title"  # or webkit
./bindings/dart/build.sh                        # needs flutter_rust_bridge_codegen 2.13.0
```

`check.sh` needs a freshly seeded fixture. `interop/vectors.cjs` rewrites the test vectors.
The Linux binary (aarch64, musl, static) is built in `rust:1.97-alpine`; the Node
server for the comparison is the image from `../mindoodb/src/node/server/Dockerfile`.

## Porting tests

A Rust test names its original in a comment, `// ts: <File> › <title>`. `node interop/parity.cjs` counts
them into `PARITY.md` and fails when TypeScript has no such test (any more).

Rust has one store, SQLite. Tests of the TypeScript file store count when they describe behaviour (restart,
cursors, purge) and stay open when they describe its segment files. The browser store tests stay open until the
same tests run inside a browser. `Store::open_dir` uses the server's directory layout (`store.db`, `blobs/`);
`interop/store-file.cjs` checks it in both directions.

## Trust

`trust.rs` derives from the `directory` database who may sign: root admin key, delegated admins with
their windows, trusted witnesses, user grants and revocations. `Document::load` leaves out entries that do not count and
everything built on them. `crates/core/tests/trust` holds cases written by the TypeScript implementation
(`interop/trust.cjs`); both decide the same for every key at every checked time.

Not supported yet and therefore refused: devices certified by a person, guest tickets, join requests.
Not checked yet: policy rules about what an author may do (tier 1 and 2), so do not rely on them here.

Two gaps in the format's rules, found while comparing (access control on, entry handed over without an honest server):

1. TypeScript accepts a `receivedAt` without a witness signature, so a revoked device can pick the time it is judged
   at. Rust refuses incomplete receipts.
2. An entry without `entryVersion` counts as older than witnesses and is judged at its author's `createdAt`. A revoked
   device can leave the unsigned field out and backdate. **Rust behaves like TypeScript here**; closing it needs a decision
   about genuine old entries.

## Browser

The same core runs as WebAssembly in a dedicated worker, with SQLite on OPFS and synchronous requests. Not
solved yet: several tabs at once (the OPFS pool allows one connection) and encryption of the local file.

## Measurements

See `MEASUREMENTS.md`. `interop/parallel.sh` measures several clients at once, `interop/store-file.cjs` opens a store file
written by Rust with the TypeScript SQLite store.
