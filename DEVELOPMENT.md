# Working on this repository

How to build, test, measure and package the core. [`ARCHITECTURE.md`](ARCHITECTURE.md) explains how it is built, [`crates/core/README.md`](crates/core/README.md) what each
part of the core does.

Several commands need a checkout of the [TypeScript implementation](https://github.com/klehmann/MindooDB) next to this one, in `../mindoodb`, or its place
in `MINDOODB_DIR`.

Fixture files contain the raw keys of throwaway test identities. Never use them with a real tenant.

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
./bindings/blood/build.sh test && (cd bindings/blood && blood test && npm test)   # needs Blood 0.0.29; without "test" the library for programs, on a Mac
node --test sdks/blood/ask.test.mjs                               # the module for apps on the core, by the package for Node.js
cd bindings/react-native/example && npm install && (cd ios && pod install) && npm run ios
```

The repositories that developers get, `mindoodb-sdk-swift`, `-android`, `-jvm`, `-flutter`, `-react-native`, `-web`, `-node`, `-rust` and `-blood`:

```sh
# after the build.sh of each, without arguments
python3 sdks/make.py                   # into build/sdks; the texts are in sdks/readme and docs/guide.md
PLAYWRIGHT_DIR=... sdks/try.sh swift android jvm flutter react-native web rust blood    # uses each like a developer would
sdks/push.sh swift android jvm flutter react-native web rust blood                       # with VERSION of make.py as the tag
```

For Blood: `crates/blood/src/lib.rs` and `bindings/blood/npm/ask.js` read the same JSON and answer in the same. Whoever changes one changes both, and
the tests of both. The package `mindoodb` has no `needs` and no native code, which is what lets apps use it. `bindings/blood/scripts/server.sh start`
runs a server for trying, with throwaway keys, which the last test of `tests/direct_tests.blood` and `sdks/blood/test.sh` need.
`scripts/try-blood.sh VERSION` there tries another version of Blood. Its own version is `0.0.0` here: `make.py` writes that of the release. The library
is no file of the repository but of the release, and `make.py` writes its checksum into `get-library.sh`.

`MINDOODB_DIR=DIR interop/invitations.sh` runs the TypeScript scenario for invitations against the Rust server.
`MINDOODB_DIR=DIR interop/peers.sh` lets a TypeScript server and the Rust server sync with each other.
`MINDOODB_DIR=DIR interop/joining.sh ts|rust COMMAND` starts a server of either kind and runs a command with its address: the tests of the core
and of every SDK then go through all ways into a tenant (links, requests, own devices with and without an administrator). `interop/mixed.mjs`
does it with devices of both kinds in one tenant. `interop/joining-all.sh` runs all of that.
`interop/vectors.cjs` rewrites the test vectors.
The Linux binary (aarch64, musl, static) is built in `rust:1.97-alpine`; the Node
server for the comparison is the image from `../mindoodb/src/node/server/Dockerfile`.

## Porting tests

A Rust test names its original in a comment, `// ts: <File> › <title>`. `node interop/parity.cjs` counts
them into `PARITY.md` and fails when TypeScript has no such test (any more). Tests about something that
does not exist in Rust are in `interop/not-in-rust.cjs` with the reason; they count as open.

Tests of the TypeScript file store count when they describe behaviour (restart, cursors, purge) and stay open when they
describe its segment files, which Rust does not have. The browser store tests run in a browser, see [`crates/core/README.md`](crates/core/README.md#browser). `Store::open_dir` uses the server's directory layout (`store.db`, `blobs/`);
`interop/store-file.cjs` checks it in both directions.

## Measurements

See `MEASUREMENTS.md`, also for a comparison with the TypeScript variant (`benches.rs` in core and server: `cargo test --release --test
benches -- --ignored --nocapture`). `interop/parallel.sh` measures several clients at once, `interop/store-file.cjs` opens a store file
written by Rust with the TypeScript SQLite store.

The memory figures in `MEASUREMENTS.md` are from an earlier server with one tenant and a static list of devices.
