# MindooDB core in Rust

MindooDB is an end-to-end encrypted document database that people share. It works offline on every device, syncs directly
between devices or through servers that cannot read the data, and merges what several people changed at the same time. This repository has its core, written in Rust: **one implementation for phones, desktops,
browsers and servers**.

- **Local first.** All data is on the device. Reading, writing and searching need no connection.
- **Encrypted end to end.** Keys stay with the people and their devices. A server stores and passes on what it cannot read.
- **Signed.** Every change carries the signature of its author, and each document keeps its history.
- **A real database.** Queries with joins and totals, categorized views, full-text, vector and place search, files, and drafts, all on the device.
- **With or without a server.** Devices of a tenant can also sync directly with each other.

> **Early version.** It is for trying out, names may still change, and the server is not for production yet.

## Use it in your app

You do not need this repository to build an app. Take the package for your platform; each has a guide and an example app.

| Platform | Package |
|---|---|
| iOS, macOS (Swift) | [mindoodb-sdk-swift](https://github.com/klehmann/mindoodb-sdk-swift) |
| Android (Kotlin) | [mindoodb-sdk-android](https://github.com/klehmann/mindoodb-sdk-android) |
| Java and Kotlin on servers and desktops | [mindoodb-sdk-jvm](https://github.com/klehmann/mindoodb-sdk-jvm) |
| Flutter | [mindoodb-sdk-flutter](https://github.com/klehmann/mindoodb-sdk-flutter) |
| React Native | [mindoodb-sdk-react-native](https://github.com/klehmann/mindoodb-sdk-react-native) |
| Browsers | [mindoodb-sdk-web](https://github.com/klehmann/mindoodb-sdk-web) |
| Node.js | [mindoodb-sdk-node](https://github.com/klehmann/mindoodb-sdk-node) |
| Rust | [mindoodb-sdk-rust](https://github.com/klehmann/mindoodb-sdk-rust) |

This is how it looks in Rust. The other languages use the same names:

```rust
let team = Tenant::create("data/team", "Our shopping", "Anna Smith/Acme", "secret")?;
let list = team.database("shopping");
list.create(&Item { title: "Milk".into(), done: false })?;
for item in list.query::<Item>(Query::from(field("done").eq(false)).sort(Sort::ascending("title")))? {
    println!("{}", item.fields.title);
}
```

## Why we wrote it again in Rust

The first MindooDB is a [TypeScript library](https://github.com/klehmann/MindooDB) for browsers and Node.js. When a developer asked for a Flutter SDK, our first
draft ran that library in a hidden WebView. It worked, but it was a hack, and every other native platform would have needed one like it. So we
measured a proof of concept in Rust, and then ported the whole code base and its tests.

The goals:

1. **Native SDKs for many platforms from one core**, without a WebView or a second process.
2. **Little and predictable memory**, on phones and small servers too.
3. **Faster database operations.** With 10,000 documents, for example, creating them takes 1.2 s instead of 5.4 s, and building the full-text index 1.0 s instead of
   3.6 s. [`MEASUREMENTS.md`](MEASUREMENTS.md) has all figures, also those where TypeScript is ahead.
4. **The same behaviour and the same data.** 2,945 of the 3,012 TypeScript tests are reimplemented here. The others are about things that do not exist in Rust, see
   [`PARITY.md`](PARITY.md). Clients and servers of both kinds work together in one tenant.

This core is meant to replace the TypeScript implementation over time. Until then, that one remains the reference for how something behaves.
[`ARCHITECTURE.md`](ARCHITECTURE.md#why-rust) tells the story in more detail.

## What is in this repository

| Path | Content |
|---|---|
| `crates/core` | The database: documents, keys, rights, storage, queries, sync |
| `crates/sdk` | The crate `mindoodb` for programs in Rust |
| `crates/server` | `mdb-server`, the sync server |
| `crates/cli` | `mdb`, a tool for identities, servers and tests |
| `crates/iroh`, `crates/iroh-web` | Direct connections between devices, natively and in browsers |
| `crates/ffi`, `crates/dart`, `crates/rn`, `crates/wasm` | The interfaces for the other languages |
| `crates/drive` | All files of SQLite in one, for browsers |
| `bindings` | What developers use in each language, with example apps |
| `sdks` | Makes the packages above out of `bindings` |
| `interop` | Tests this core and the TypeScript implementation against each other |
| `docs` | The guide for all SDKs, and drafts for the website |

## Read on

- [`ARCHITECTURE.md`](ARCHITECTURE.md): the words and ideas, how the core is built, and which Rust practices it follows
- [`crates/core/README.md`](crates/core/README.md): the core, function by function
- [`bindings/ARCHITECTURE.md`](bindings/ARCHITECTURE.md): how the core gets into each language
- [`DEVELOPMENT.md`](DEVELOPMENT.md): building, testing, measuring and packaging
- [mindoodb.com](https://www.mindoodb.com): MindooDB and what is built with it

To build the core and run its tests you need Rust, a C compiler and Python 3:

```sh
cargo build --release -p mdb-server -p mdb
./test.sh
```

## A server on the internet

The same two scripts as for MindooDB for Node.js and the Mindoo gateways, on a fresh Debian or Ubuntu server, as root in a checkout:

```sh
./serversetup.sh           # WireGuard (10.12.0.0/24), SSH only over the tunnel, firewall, updates, Docker
./install.sh               # the server and Caddy with a certificate; --dry-run shows what it would do
./install.sh update        # pull, build, restart; back to the old image if the new one does not get healthy
./install.sh backup        # everything into <data>/backups
```

On the first run, `install.sh` also creates the server's identity (its name and keys) and offers to create a system administrator, so nothing else is needed.

**HTTPS is included:** `install.sh` runs Caddy next to the server, which gets a certificate from Let's Encrypt and renews it. You only enter the host name
at your DNS provider; the script shows the records and waits until they are right. Port 443 has to be reachable from the internet, and no access to
the DNS provider is needed. With a proxy of your own, set `PROXY=none` and forward to `127.0.0.1:1661`.

**Data of a Node.js server:** `DATA_DIR=<directory> ./install.sh` goes on with it. The Node.js server must be stopped. Its password file
`.server_unlock` is expected beside `server/`.

**Without `install.sh`:** `mdb` is the command line tool of this repository, a Rust program from [`crates/cli`](crates/cli). It is also in the Docker image,
next to the server. Its command `init` creates the identity and a `config.json` in a new data directory. Then the server can start:

```sh
cargo build --release -p mdb-server -p mdb
export MINDOODB_SERVER_PASSWORD_FILE=<file>                      # protects the identity
target/release/mdb init --name server1/acme --data-dir <data>    # once
target/release/mdb-server <data> 1661
```

**The scripts are tested in containers** by `test/serversetup/renumber.sh` and `MINDOODB_DIR=DIR test/deploy/run.sh`. The image is built from `Dockerfile`:
static programs on Alpine.

### Environment variables

`install.sh` creates `server.env` for these. After a change: `docker compose up -d`.

| Variable | For |
|---|---|
| `MINDOODB_CORS_ORIGIN` | web pages that may use the server |
| `MINDOODB_ADMIN_ALLOWED_IPS` | addresses from which the server may be administered |
| `MINDOODB_TRUST_PROXY` | proxies whose word about a client's address counts |
| `MINDOODB_JSON_BODY_LIMIT` | the largest request, `5mb` if not set |
| `MINDOODB_TENANT_IDLE_MINUTES` | after how long an unused tenant is closed |
| `MINDOODB_DEFAULT_STORE_TYPE` | how new tenants are stored: `sqlite`, `file` or `inmemory` |
| `MINDOODB_ENCRYPT_STORES` | `on` encrypts the stores with SQLCipher; a Node.js server cannot open them then |
| `MINDOODB_IROH_RELAYS` | for direct connections: `off`, `local`, or the address of your own relay |

The first lines of [`crates/server/src/main.rs`](crates/server/src/main.rs) name all of them.

## License

[Apache License 2.0](LICENSE)
