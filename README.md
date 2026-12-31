# MindooDB core in Rust

MindooDB is an end-to-end encrypted document database that people share. It works offline on every device, syncs directly
between devices or through servers that cannot read the data, and merges what several people changed at the same time. This repository has its core, written in Rust: **one implementation for phones, desktops,
browsers and servers**.

[![MindooDB platform overview: Your data. Your keys. Every device. Click to watch the three-minute video.](docs/images/video-platform-overview.jpg)](https://mindoodb.com/en/mindoodb/#watch-and-listen)

- **Local first.** All data is on the device. Reading, writing and searching need no connection.
- **Encrypted end to end.** Keys stay with the people and their devices. A server stores and passes on what it cannot read.
- **Signed.** Every change carries the signature of its author, and each document keeps its history.
- **A real database.** Queries with joins and totals, categorized views, full-text, vector and place search, files, and drafts, all on the device.
- **Live messages.** "Anna is typing", who is here, where a cursor is: encrypted messages between everyone who has a database open, which nobody stores.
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
| [Blood](https://blood-lang.org), experimental | [mindoodb-sdk-blood](https://github.com/klehmann/mindoodb-sdk-blood) |

This is how it looks in Rust. The other languages use the same names:

```rust
let team = Tenant::create("data/team", "Our shopping", "Anna Smith/Acme", "secret")?;
let list = team.database("shopping");
list.create(&Item { title: "Milk".into(), done: false })?;
for item in list.query::<Item>(Query::from(field("done").eq(false)).sort(Sort::ascending("title")))? {
    println!("{}", item.fields.title);
}
```

## What you get

| | |
|---|---|
| **Data** | JSON-like documents, texts, lists and counters that merge; files of any size, read in pieces; drafts to look at before they count |
| **Finding** | Filters, joins and totals, categorized views, full-text, vector and place search, lists that follow every change |
| **History** | Every signed change, any earlier state, and what an AI agent did |
| **People** | Invitations, several devices for each person, groups and rights, documents only for some, links for guests |
| **Sync** | Through a server that sees only encrypted data, or from device to device over [Iroh](https://www.iroh.computer/) or the local network |
| **Live messages** | Real-time messages through the server, encrypted, signed and never stored |

[`docs/guide.md`](docs/guide.md) shows each of them in Swift, Kotlin, Rust, Dart and TypeScript.

### Live messages

Typing, presence and cursors matter now and not in a minute. As documents they would stay in the history for good, so every database has a channel for them:

```rust
let live = team.database("chat").live();
live.send("typing", json!({ "room": "lobby" }))?;

let listening = live.on_message(|message| {
    println!("{}: {} {}", message.from, message.kind, message.data);
})?;
```

The server passes a message on to whoever listens right now and cannot read it. `from` can be trusted, because the device of the sender signs each message. It needs the
server: devices that are connected directly do not pass these messages on. In the SDK packages it comes with the first version after 0.0.8.
[More in the guide](docs/guide.md#messages-that-nobody-keeps).

## See it at work: Haven

**[Haven](https://haven.mindoodb.com)** is the workspace built on MindooDB, for people who do not want to write code: encrypted chat and calls, mail, calendar and contacts,
office documents, AI agents, and a platform for your own apps. It runs in the browser, on macOS and Windows, and as a public beta on iPhone, iPad and Android.
It shows what the database can do, and its data format and protocol are the ones of this core.

[![The Haven film: one workspace on every device your team owns. Click to watch, 70 seconds.](docs/images/video-haven.jpg)](https://mindoodb.com/haven-film/?lang=en)

How it works inside, in three videos: [how MindooDB stores your data](https://www.youtube.com/watch?v=Lj3e-CQ-OW8) (5:15),
[how it stays fast](https://www.youtube.com/watch?v=SNRqcWTYUhQ) (4:41) and [where the indexes live](https://www.youtube.com/watch?v=epk4OpXtlgU) (5:40). They were
made with the TypeScript implementation; the ideas are the same here.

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

- [`README-server.md`](README-server.md): installing, opening and updating a server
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

## Run a server

`mdb-server` is the sync server. On a fresh Debian or Ubuntu server, as root in a checkout:

```sh
./serversetup.sh           # WireGuard (10.12.0.0/24), SSH only over the tunnel, firewall, updates, Docker
./install.sh               # the server, and Caddy with a certificate for HTTPS; --dry-run shows what it would do
./install.sh update        # pull, build, restart; back to the old image if the new one does not get healthy
./install.sh backup        # everything into <data>/backups
```

**[`README-server.md`](README-server.md)** has the steps in detail: a server on your own computer, one on the internet, a demo server on which everybody may create tenants,
updates, backups, and all settings.

To test an app you need no server of your own: `https://demo-server1.mindoodb.com` is open for developers.

**The scripts are tested in containers** by `test/serversetup/renumber.sh` and `MINDOODB_DIR=DIR test/deploy/run.sh`. The image is built from `Dockerfile`:
static programs on Alpine.

## License

[Apache License 2.0](LICENSE)
