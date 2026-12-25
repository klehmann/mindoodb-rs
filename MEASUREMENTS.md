# Measurements (2026-12-24)

Test data: 10,000 documents, 40,000 entries, 21.5 MB encrypted payload, one database.
Server process RAM in a Linux aarch64 container on a Mac (4 CPUs, limit 1 GB unless noted), MB = kB/1024.
Reproduce with `interop/seed.cjs`, `interop/measure.sh`, `interop/parallel.sh`.

## The library, Rust and TypeScript with the same data (2026-12-25, MacBook, macOS)

One process each, the same documents from the same random numbers. Rust: `core/tests/benches.rs` and `server/tests/benches.rs`, everything on
disk encrypted with SQLCipher. TypeScript: its benchmarks of the names given, in Node. The mails are on
disk there, not encrypted by SQLite; the other three keep their stores in memory, which favours TypeScript. Other programs were running, so small differences mean nothing.

10,000 mails (`LargeScaleBench`):

| | Rust | TypeScript |
|---|---|---|
| Create the documents | 1.2 s | 5.4 s |
| Build the summary | 1.7 s | 2.3 s |
| Build the full text index | 1.0 s | 3.6 s |
| Read 2,000 documents | 0.23 s | 0.90 s |
| One folder, newest first, 50 rows | 2.4 ms | 21 ms |
| Search for two words | 6.2 ms, all hits | 5 ms, 50 hits |
| Largest memory of the process | about 100 MB | 543 MB with Jest |

A year of 5,000 deals (`HistoryIndexBench`):

| | Rust | TypeScript |
|---|---|---|
| Build the index | 2.3 s | 1.7 s, 4 workers |
| Sum by stage on a day | 1.5 ms | 1.7 ms |
| Trend by weeks and stage | 3.6 ms | 16 ms |
| Time spent in each stage | 5.3 ms | 7.4 ms |
| Changes of each author | 8.9 ms | 6.9 ms |
| Largest memory of the process | about 180 MB | 837 MB with Jest |

A draft over 5,000 deals (`DraftBench`):

| | Rust | TypeScript |
|---|---|---|
| Open and first query | 8 ms | 42 ms |
| 100 changes | 50 ms | 0.12 s |
| Sum by stage | 3.6 ms | 14.5 ms |
| Categorized view | 35 ms, built | 22 ms, copied |

First sync of 1,000 documents with 3 changes each over HTTP (`InitialSyncBench`), server in the same process:

| | Rust | TypeScript |
|---|---|---|
| Pull, summary and full text | 0.65 s | 1.8 s |
| Read every document afterwards | 0.75 s | 1.3 s |

Large documents in Rust: a chat of 2,400 messages (12 MB of text) takes 0.18 s to create and 0.06 s to read after a restart, a grid of 64,000
rows 4.2 s and 0.6 s. That is for atomic texts, as the apps write them. Mergeable text costs one operation per character: the same chat
that way needs 8 s and several GB to read. `load::set_budget` limits what a device tries.

## The server

## One client

| Server | Idle RSS | Idle anon | Pull peak | After pull | Push peak | Pull | Push |
|---|---|---|---|---|---|---|---|
| Rust (SQLite) | 3.4 | 0.3 | 9.2 | 5.8 | 7.8 | 12.8 s | 6.2 s |
| Node (SQLite store) | 99.8 | 42.4 | 174.2 | 167.0 | 164.5 | 7.4 s | 27.1 s |
| Node (file store) | 101.6 | 44.1 | 336.8 | 291.6 | 352.7 | 14.9 s | 91.5 s |

The Node push was once measured at 99.9 s with the SQLite store while builds were running. Treat times as rough.

## Five clients pulling everything at once

| Server | Limit | Clients finished | Peak RSS | Time |
|---|---|---|---|---|
| Rust | 1 GB | 5/5 | 9.6 | 11 s |
| Rust | 16 MB | 5/5 | 9.8 | 11 s |
| Node (SQLite store) | 1 GB | 5/5 | 209.0 | 14 s |
| Node (SQLite store) | 128 MB | 5/5 | 167.9 | 17 s |

RSS can exceed the container limit because it counts shared file pages that are not all charged to the container.

## Rust client (macOS)

Pull of 40,000 entries: 7.8 s, 18.9 MB peak. Decrypting and materialising all 10,000 documents and checking
40,000 witness receipts: 9.8 s, 13.4 MB peak.

## Rust core in the browser (WebAssembly, trust checks on, headless on a Mac)

| Browser | First pull, 40,000 entries | Read all 10,000 documents | Sync without news | WebAssembly memory |
|---|---|---|---|---|
| Chromium 149 | 13.9 s | 11.5 s | 0.8 s | 7.9 MB |
| WebKit 26.5 | 10.6 s | 10.3 s | 0.7 s | 7.9 MB |

The memory is the module's linear memory only, not the whole tab. Download size 4.8 MB, 1.8 MB with gzip.

## Limits of the comparison

- The Rust server is a spike: one tenant, one database, no directory, access control, attachments, live feed or TLS.
  Its RAM is a lower bound for a complete server.
- Node RSS includes file-backed pages of the node binary; "anon" is the part that cannot be dropped.
- The server was measured with small documents only.
- Nothing was measured on the router yet.
- The native client figures were taken before the trust checks existed.
- Push slowness of the Node server is unexplained; carrying witness receipts is not the cause.
