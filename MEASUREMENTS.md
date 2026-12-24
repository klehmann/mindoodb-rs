# Measurements (2026-12-24)

Test data: 10,000 documents, 40,000 entries, 21.5 MB encrypted payload, one database.
Server process RAM in a Linux aarch64 container on a Mac (4 CPUs, limit 1 GB unless noted), MB = kB/1024.
Reproduce with `interop/seed.cjs`, `interop/measure.sh`, `interop/parallel.sh`.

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
- Small documents only. Automerge history of large documents was not measured.
- Nothing was measured on the router yet.
- The native client figures were taken before the trust checks existed.
- Push slowness of the Node server is unexplained; carrying witness receipts is not the cause.
