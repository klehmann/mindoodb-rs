# Draft: MindooDB next to other databases for mobile apps

Not published. As of 26 December 2026, from the makers' documentation. ⟨?⟩: I found no clear statement, so ask or try before publishing.

| | MindooDB (mobile SDKs, not released) | Couchbase Lite | Ditto | PowerSync | Cloud Firestore |
|---|---|---|---|---|---|
| The server cannot read the data | **yes, always** | fields can be encrypted, with the Enterprise edition | ⟨?⟩ protected on the way and, optionally, on the device | no: it reads your source database | no |
| Encrypted on the device | yes, by default | [Enterprise edition](https://www.couchbase.com/products/editions/mobile/) | [optional](https://docs.ditto.live/sdk/latest/security/encryption-at-rest.md); Swift, Kotlin, React Native, JavaScript | [optional](https://docs.powersync.com/client-sdks/advanced/data-encryption.md) | ⟨?⟩ |
| Two people change the same document | merged, also inside of texts and lists | [the last one wins](https://docs.couchbase.com/couchbase-lite/current/swift/conflict.html), or write your own merge | merged by CRDTs; text inside of a string ⟨?⟩ | [your server decides](https://docs.powersync.com/handling-writes/custom-conflict-resolution.md) | [the last one wins](https://firebase.google.com/docs/firestore/manage-data/enable-offline) |
| Files that sync with the data | yes, any size, read in pieces | yes, as blobs | [yes, as attachments](https://docs.ditto.live/sdk/latest/crud/working-with-attachments.md) | [through a storage of your own](https://docs.powersync.com/client-sdks/advanced/attachments.md) | no, a second product |
| Joins on the device | yes, also between databases | [yes, within one database](https://docs.couchbase.com/couchbase-lite/current/swift/query-n1ql-mobile.html) | [yes, from SDK 5.1](https://docs.ditto.live/dql/select.md) | yes, SQL | [not offline](https://firebase.google.com/docs/firestore/manage-data/enable-offline) |
| Full-text search on the device | yes, together with any query | yes | none found ⟨?⟩ | [yes, with FTS5 tables and triggers you make](https://docs.powersync.com/client-sdks/full-text-search.md) | no |
| Vector search on the device | yes, together with any query; the app brings the model | [Enterprise edition, as an extension](https://docs.couchbase.com/couchbase-lite/current/swift/gs-install.html) | none found ⟨?⟩ | [with an SQLite extension you add](https://docs.powersync.com/client-sdks/advanced/sqlite-extensions) | [on the server](https://firebase.google.com/docs/firestore/pipelines/stages/transformation/find-nearest); offline ⟨?⟩ |
| Search by place on the device | yes: circles, map sections, distance, together with any query | none found ⟨?⟩ | none found ⟨?⟩ | none found ⟨?⟩ | [with geohashes you compute](https://firebase.google.com/docs/firestore/solutions/geoqueries) |
| Drafts: changes to look at before they count | yes, with a comparison | no ⟨?⟩ | no ⟨?⟩ | no ⟨?⟩ | no ⟨?⟩ |
| Categorized views with totals | yes, kept up to date on disk | with GROUP BY | with GROUP BY | with GROUP BY | no |
| History of each document, and back | yes, signed | no ⟨?⟩ | [a pattern you build](https://docs.ditto.live/best-practices/conflict-resolution-patterns) | no, only what your server keeps | no |
| Device to device without a server | yes: same Wi-Fi without internet, or over the internet; no Bluetooth; not tried on real devices yet | Enterprise edition | **yes, its strength**: Bluetooth, Wi-Fi | no | no |
| Works with an existing SQL database | no | no | no | **yes, its strength**: Postgres and others | no |
| Run the server yourself | yes | yes | ⟨?⟩ | yes | no |

**Realm** is no longer a choice for sync: MongoDB [ended Atlas Device Sync](https://mongodb.com/docs/atlas/device-sdks/deprecation) on 30 September 2025. The database on the device goes on as open source without MongoDB's team. People who look for a replacement are a good audience for us.

## Where the others are ahead

- They are released, used by many, and have support and tools. We have four example apps and no test on real devices yet.
- Ditto: devices find each other also without a Wi-Fi, by Bluetooth, and pass on data for others by themselves.
- PowerSync: the data already lies in Postgres, and stays there.
- Couchbase: .NET, C and Java.
- Firestore: no server to run at all, and login, push messages and functions from the same place.
- For all of them: the server can work with the data, for reports or an existing backend. With us only a member can.

## One sentence for the page

> The whole database lives in your app: joins, full-text search, history and files, merged when people work at the same time, and
> encrypted so that the server never reads a word.

# The comparison table on mindoodb.com

`src/i18n/locales/*/compare.ts`. These are out of date and make us smaller than we are:

| Entry | Now | Better |
|---|---|---|
| `mongodb.rows.queryFlexibility` | ⚠️ Via Virtual Views/indexing | ✅ Queries with filters, joins and full-text search |
| `cloud.rows.realtime` | ⚠️ Via sync patterns | ✅ Live queries |
| `sql.rows.sqlQueries` | ❌ No (document model) | ⚠️ No SQL, but joins, groups with totals and full-text search |
| `alternatives.sqlQueries` | complex relational queries with SQL joins | reporting in SQL over many tables |
| `alternatives.serverSideQuery` | stays | the honest limit of end-to-end encryption |
| `cloud.rows.localFirst`, Firebase | ⚠️ Supported but not core | ⚠️ A cache for offline use, the last write wins |

Worth new rows: views with categories and totals across tenants and databases, full-text search inside of encrypted data, files that sync
with the documents. A row on memory needs a measurement of the TypeScript variant first; the figures here are those of the Rust variant.
