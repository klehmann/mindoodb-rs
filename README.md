# mindoodb-rs (spike, internal)

Question: does a Rust core make MindooDB easier to embed in native apps, and does
it give a predictable memory footprint on small devices (router with 1 GB RAM)?
Not published, not production-ready. Reference is `../mindoodb` (TypeScript, 0.5.2),
which this spike does not change.

## What is here

| Path | Content |
|---|---|
| `crates/core` | entry layout v1 and signatures, AES-GCM/RSA-OAEP/PBKDF2, Automerge documents, SQLite store (same tables as TS), sync-v5 client (scan, pull, push), `Session` facade |
| `crates/server` | `mdb-server`: one tenant, one database, enough of sync-v5 for Rust and TS clients |
| `crates/cli` | `mdb pull\|push\|verify\|create\|edit` for tests and measurements |
| `crates/ffi`, `bindings/swift` | UniFFI probe (Swift runs, Kotlin is only generated) |
| `crates/dart`, `bindings/dart` | flutter_rust_bridge probe, run as a Dart program, not in a Flutter app |
| `interop` | seed, compatibility check, memory measurement |

## Not covered

Tenant directory and trust decisions (the Rust client checks that a signature is
valid, not that its author is trusted; the Rust server trusts a static file), access
control, attachments, sealed documents beyond their signature layout, views, full
text, drafts, purge, Iroh, live feed, rate limits, TLS, scan filters, bloom filter.
RAM figures of `mdb-server` are therefore a lower bound for a full server.

Fixture files contain the raw keys of throwaway test identities. Never use them
with a real tenant.

## Run

```bash
cargo test -p mindoodb-core                     # layouts against TS vectors, store, merge, tamper
node interop/init-server.cjs DATA admin.json    # Node server data dir
MINDOODB_SERVER_PASSWORD=server-pass node ../mindoodb/dist/node/server/server.js -d DATA -p 1891
node interop/seed.cjs http://127.0.0.1:1891 admin.json fix.json 100 3
./interop/check.sh fix.json WORKDIR             # Rust <-> Node server <-> TS, Rust server <-> TS
./bindings/swift/build.sh && build/swift/swift-probe fix.json store.db
./bindings/dart/build.sh                        # needs flutter_rust_bridge_codegen 2.13.0
```

`check.sh` needs a freshly seeded fixture. `interop/vectors.cjs` rewrites the test vectors.
The Linux binary (aarch64, musl, static) is built in `rust:1.97-alpine`; the Node
server for the comparison is the image from `../mindoodb/src/node/server/Dockerfile`.

## Measurements

See `MEASUREMENTS.md`. `interop/parallel.sh` measures several clients at once, `interop/store-file.cjs` opens a store file
written by Rust with the TypeScript SQLite store.
