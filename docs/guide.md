# Guide

<!-- One text for all SDKs. `sdks/make.py` makes the guide of each out of it: it keeps code in the language of that SDK, the
columns of tables with the name of that language, and what is between `for` and `end`. On a website it can be one page with tabs.
Places with ⟨…⟩ are not decided yet. -->

## A shared list in five minutes

Add the package as the README says, create a tenant, show a query.

> **Five words you need**
>
> - A **tenant** is what a group of people shares: a family, a team, a company. It has its own keys, and nobody outside can read it.
> - A **database** is a part of a tenant, such as `team["shopping"]`. It is there as soon as you write to it.
> - A **document** is a JSON object with an id, a history and files. Fields that two people change at the same time are merged.
> - The **administrator** founded the tenant and lets others in. The app that calls `Tenant.create` is the first one.
> - A **sync** exchanges what is new with a server. Until then everything stays on the device, and nothing waits for it.

<!-- for swift -->
### SwiftUI

```swift
import MindooDB
import SwiftUI

struct Item: Codable, Sendable { var title: String; var done = false }

struct Shopping: View {
    let list: Database
    @State private var items: [Doc<Item>] = []
    @State private var new = ""

    var body: some View {
        List {
            ForEach(items) { item in
                Button(item.fields.title) { Task { try? await list.update(item.id, ["done": true]) } }
                    .strikethrough(item.fields.done)
            }
            TextField("New", text: $new).onSubmit {
                let item = Item(title: new); new = ""
                Task { try? await list.create(item) }
            }
        }
        .task {
            // The result now, and again after every change, by whomever.
            do {
                for try await rows in list.observe(sortBy: ["title"], as: Item.self) { items = rows }
            } catch { print(error) }
        }
    }
}
```

Open or found the tenant once at the start of the app:

```swift
let directory = URL.applicationSupportDirectory.appending(path: "team")
let team = Tenant.exists(at: directory)
    ? try await Tenant.open(at: directory, password: password)
    : try await Tenant.create(at: directory, label: "Our shopping", name: "Anna Smith/Acme", password: password)
Shopping(list: team["shopping"])
```
<!-- end -->

<!-- for kotlin -->
### Jetpack Compose

```kotlin
@Serializable data class Item(val title: String, val done: Boolean = false)

val directory = File(filesDir, "team")
val team = if (Tenant.exists(directory)) Tenant.open(directory, password)
    else Tenant.create(directory, "Our shopping", "Anna Smith/Acme", password)
val list = team["shopping"]

@Composable fun Shopping(list: Database) {
    val scope = rememberCoroutineScope()
    val items by remember {
        list.observe<Item>(sortBy = listOf(Sort.ascending("title")))
    }.collectAsState(emptyList())
    LazyColumn {
        items(items, { it.docId }) { item ->
            Text(item.fields.title, Modifier.clickable {
                scope.launch { list.update(item.docId, fieldsOf("done" to true)) }
            })
        }
    }
}
```

<!-- end -->
<!-- for dart -->
### Flutter

```dart
await Tenant.load();
final directory = '${(await getApplicationSupportDirectory()).path}/team';
final team = Tenant.exists(directory)
    ? await Tenant.open(directory, password: password)
    : await Tenant.create(directory, label: 'Our shopping', name: 'Anna Smith/Acme', password: password);
final list = team['shopping'];

StreamBuilder(
  stream: items, // once, in initState: list.observe(sortBy: const [Sort.ascending('title')])
  builder: (context, rows) => ListView(
    children: [
      for (final item in rows.data ?? <Doc>[])
        ListTile(title: Text('${item.fields['title']}'), onTap: () => list.update(item.id, {'done': true})),
    ],
  ),
);
```

<!-- end -->
<!-- for react-native -->
### React Native

```tsx
import { newPassword, Tenant, type Database } from 'mindoodb-react-native';
import { useQuery } from 'mindoodb-react-native/react';

type Item = { title: string; done: boolean };

const team = (await Tenant.exists(directory))
  ? await Tenant.open(directory, { password })
  : await Tenant.create(directory, { label: 'Our shopping', name: 'Anna Smith/Acme', password });
const list = team.database<Item>('shopping');

function Shopping({ list }: { list: Database<Item> }) {
  const { rows } = useQuery(list, { sortBy: [{ field: 'title' }] });
  return (
    <FlatList
      data={rows}
      keyExtractor={(item) => item.id}
      renderItem={({ item }) => <Text onPress={() => list.update(item.id, { done: true })}>{item.fields.title}</Text>}
    />
  );
}
```

<!-- end -->
<!-- for web -->
### In a browser

The same calls and hooks as for React Native, with another import. Any framework works; `useQuery` is for React.

```tsx
import { keepData, Tenant, type Database } from 'mindoodb-web';
import { useQuery } from 'mindoodb-web/react';

const team = (await Tenant.exists('/team'))
  ? await Tenant.open('/team', { password })
  : await Tenant.create('/team', { label: 'Our shopping', name: 'Anna Smith/Acme', password });

// Without React
const stop = team.database<Item>('shopping').observe({ sortBy: [{ field: 'title' }] }, (rows) => show(rows));
```

The data is in the browser's private files, encrypted, and there without a connection. `/team` is a name in there, no path on the disk.
Everything runs in a worker, so the page stays smooth. Some things are different from an app:

- **One tab at a time.** In a second one `Tenant.open` fails after five seconds with a message you can show. It works as soon as the
  first one is closed.
- **The password.** A browser has no keychain. Ask for it, or let a passkey protect it.
- **Browsers clean up.** They may delete the data of pages that were not used for long. `keepData()` asks to keep it; what was synced
  comes back in any case.
- **Files** are `Blob`s: `addFile(id, input.files[0], …)` takes one of any size, `fileAsBlob()` gives you one for a picture or a video.
- **No direct connections** to other devices. The server has to allow the address of your page (`MINDOODB_CORS_ORIGIN`).
<!-- end -->
<!-- for react-native,web -->

`useQuery` draws the list again after every change, by whomever. All work is done on other threads, so scrolling stays smooth.
<!-- end -->

The *label* is what people read; only members can. The *id* of the tenant, `team.id`, is made by the SDK and is unique, so two teams may
have the same label. The *name* is the person with their organization, short as here or as `cn=Anna Smith/o=Acme`. It cannot be left out,
because rules can apply to a whole organization, `*/o=Acme`. An app for families can put its own word there.

<!-- for swift,kotlin,dart,react-native -->
> **Which password?** Make a random one at the first start and keep it in the keychain or keystore. Nobody has to type it. The example
> app does it this way.
<!-- end -->

## Now with a second person

You need a [MindooDB server](https://github.com/klehmann/MindooDB). It passes on encrypted entries and cannot read them. Setting one up
makes an identity file for its administrator, with a password.

**1. Anna, who founded the tenant, puts it on the server and makes a link.** She sends it as she likes, or shows it as a QR code.

```swift
try await team.publish(to: url, user: identityFile, password: identityPassword)
let link = try await team.invite()
```

```kotlin
team.publish("https://db.example.com", identityFile, identityPassword)
val link = team.invite()
```

```dart
await team.publish('https://db.example.com', user: identityFile, password: identityPassword);
final link = await team.invite();
```

```ts
await team.publish('https://db.example.com', { file: identityFile, password: identityPassword });
const link = await team.invite();
```

**2. Ben asks to join.** His app makes his keys, which never leave his phone, and shows a short code.

```swift
let code = try await Tenant.askToJoin(at: directory, link: link, name: "Ben Miller/Acme", password: password, device: "Ben's iPhone")
```

```kotlin
val code = Tenant.askToJoin(directory, link, "Ben Miller/Acme", password, "Ben's phone")
```

```dart
final code = await Tenant.askToJoin(directory, link: link, name: 'Ben Miller/Acme', password: password, device: "Ben's phone");
```

```ts
const code = await Tenant.askToJoin(directory, { link, name: 'Ben Miller/Acme', password, device: "Ben's phone" });
```

**3. Anna compares the code with Ben, by phone or across the table, and lets him in.** Then she knows that it is really him, and not
somebody who found the link.

```swift
for request in try await team.joinRequests() {
    print(request.name, request.device, request.code)
    try await team.decide(request, accept: true)
}
```

```kotlin
for (request in team.joinRequests()) {
    println("${request.name} ${request.device} ${request.code}")
    team.decide(request, accept = true)
}
```

```dart
for (final request in await team.joinRequests()) {
  print('${request.name} ${request.device} ${request.code}');
  await team.decideRequest(request, accept: true);
}
```

```ts
for (const request of await team.joinRequests()) {
  console.log(request.name, request.device, request.code);
  await team.decideRequest(request, true);
}
```

**4. Ben gets in.** `enter` returns nothing until Anna has decided, so ask again every five seconds while he waits, and when he opens the app.

```swift
if let team = try await Tenant.enter(at: directory, password: password) { try await team.sync("shopping") }
```

```kotlin
Tenant.enter(directory, password)?.sync("shopping")
```

```dart
final team = await Tenant.enter(directory, password: password);
await team?.sync(['shopping']);
```

```ts
const team = await Tenant.enter(directory, { password });
await team?.sync(['shopping']);
```

### A second device of your own

Anna's tablet joins with a link as well, under **the same name**. The administrator's yes is not enough here: her phone, which has her
keys, must approve the tablet. So nobody else, not even an administrator, can add a device in her name.

```swift
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if try await !tablet.isApproved() { show(tablet.deviceCode) }

// On the phone:
try await phone.sync()
for device in try await phone.waitingDevices() where userConfirmed(device.label, device.code) {
    try await phone.decide(device, approve: true)
}
try await phone.sync()   // and then on the tablet
```

```kotlin
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if (!tablet.isApproved()) show(tablet.deviceCode)

// On the phone:
phone.sync()
for (device in phone.waitingDevices()) if (userConfirmed(device.label, device.code)) phone.decide(device, approve = true)
phone.sync()   // and then on the tablet
```

```dart
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if (!await tablet.isApproved()) show(tablet.deviceCode);

// On the phone:
await phone.sync();
for (final device in await phone.waitingDevices()) {
  if (await userConfirmed(device.label, device.code)) await phone.decideDevice(device, approve: true);
}
await phone.sync(); // and then on the tablet
```

```ts
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if (!(await tablet.isApproved())) show(tablet.deviceCode);

// On the phone:
await phone.sync();
for (const device of await phone.waitingDevices()) {
  if (await userConfirmed(device.label, device.code)) await phone.decideDevice(device, true);
}
await phone.sync(); // and then on the tablet
```

### Sync, and how far it is

Call `sync` when the app starts, when it comes to the front, and when the server says that there is something new. The first sync of
a new device can take a while, so show it. Documents come before files, and what has arrived is on the screen at once, because `observe`
sees it.

```swift
let result = try await team.sync("shopping") { progress in          // on the main actor
    bar.progress = Float(progress.fraction)                          // of all databases, 0 to 1
    label.text = "\(progress.isFiles ? "Files" : "Documents"), \(progress.bytes / 1_000_000) MB"
}
print(result.received, result.sent)

for try await _ in team.serverChanges { try await team.sync() }
```

```kotlin
val result = team.sync("shopping") { progress -> bar = progress.fraction.toFloat() }
team.serverChanges.collect { team.sync() }
```

```dart
final result = await team.sync(['shopping'], (progress) => setState(() => bar = progress.fraction));
team.serverChanges.listen((_) => team.sync());
```

```ts
const result = await team.sync(['shopping'], (progress) => setBar(progress.fraction));
const stop = team.onServerChange(() => team.sync());
```

<!-- for swift -->
To stop it, cancel the task.
<!-- end -->
<!-- for kotlin -->
To stop it, cancel the coroutine.
<!-- end -->
<!-- for dart,react-native,web -->
To stop it, call `team.cancelSync()`.
<!-- end -->
If the connection breaks or the app is closed, nothing is lost: the next sync goes on from there.

<!-- for swift,kotlin,dart,react-native -->
### Without a server, from device to device

Devices of a tenant can also sync with each other: in the same Wi-Fi without any internet, and over the internet by a direct
connection. Nobody has to type an address. The devices have to know each other from one earlier sync with the server; after that they
do not need it any more.

```swift
try await team.startDirect(label: "Anna's iPhone")     // .network: only in the same network
for device in try await team.devices() where device.isNearby {
    try await team.sync(with: device, "shopping")
}
```

```kotlin
team.startDirect("Anna's phone")
for (device in team.devices().filter { it.isNearby }) team.sync("shopping", device = device)
```

```dart
await team.startDirect(label: "Anna's phone");
for (final device in (await team.devices()).where((d) => d.isNearby)) {
  await team.syncWith(device, ['shopping']);
}
```

```ts
await team.startDirect({ label: "Anna's phone" });
for (const device of (await team.devices()).filter((d) => d.isNearby)) await team.syncWith(device, ['shopping']);
```

The rules of the tenant hold here too: a device only hands out what the other person may read, and only takes what they may write.
By default, name servers and relays of n0 help devices to find each other over the internet; they see which ones, but no content.
With the reach `network` nothing leaves the network. The other device must have the app open: phones stop apps in the background.

<!-- for swift,dart,react-native -->
- **iOS** asks the user for access to the local network. Put `_mindoodb._udp` below `NSBonjourServices` into the Info.plist, and the
  reason into `NSLocalNetworkUsageDescription`.
<!-- end -->
<!-- for kotlin,dart,react-native -->
- **Android** needs nothing up to API level 36. An app for level 37 has to
  [ask for `ACCESS_LOCAL_NETWORK`](https://developer.android.com/privacy-and-security/local-network-permission).
<!-- end -->
<!-- end -->

## What else is in it

| I want to … | Swift | Kotlin | Dart | TypeScript |
|---|---|---|---|---|
| read one document | `document(id, as: Item.self)` | `document<Item>(id)` | `document(id)` | `document(id)` |
| delete one, and get it back | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` |
| count, add up, find the smallest | `aggregate(query)` | `aggregate(query)` | `aggregate(query)` | `aggregate(query)` |

And in the sections below: [find words](#words), [find what means the same](#near-in-meaning), [find places](#near-on-the-map),
[categories with totals](#categories-and-totals), [join documents](#documents-that-belong-together),
[the history of a document](#history), [try out changes](#drafts), [attach files](#files-that-travel-with-your-documents).

### Which documents

```swift
let films = try await db.query(where: .field("likes") > 10 && .field("title").contains("sea"),
                               sortBy: [.descending("likes"), "title"], limit: 20, as: Film.self)
```

```kotlin
val films = db.query<Film>((field("likes") gt 10) and (field("title") contains "sea"), listOf(Sort.descending("likes")), limit = 20)
```

```dart
final films = await db.query(where: (field('likes') > 10) & field('title').contains('sea'), sortBy: [Sort.descending('likes')], limit: 20);
```

```ts
const films = await db.query({
  filter: and(gt(field('likes'), 10), contains(field('title'), 'sea')),
  sortBy: [{ field: 'likes', direction: 'descending' }],
  limit: 20,
});
```

`observe` takes the same and goes on after every change.

Fields inside of others, such as `address.city`, are named once at each start, and so are indexes, which make queries fast in databases with
very many documents:

```swift
try await db.enableQueries(in: ["address.city"], indexes: [["state", "date"]])
```

```kotlin
db.enableQueries("address.city", indexes = listOf(listOf("state", "date")))
```

```dart
await db.enableQueries(['address.city'], [['state', 'date']]);
```

```ts
await db.enableQueriesIn({ fields: ['address.city'], indexes: [['state', 'date']] });
```

Whatever else [the queries of MindooDB](https://github.com/klehmann/MindooDB/blob/main/docs/adhoc-queries.md) can do, `query` takes as JSON.

### Words

A search index stays on the device and follows every change. Name the fields at each start. Beginnings of words are found too.

```swift
try await db.enableSearch(in: ["title", "text"])
let hits = try await db.search("invoice")                                   // ids, the best first
let open = try await db.query(where: .field("open") == true, sortBy: [.relevance], text: "invoice")
```

```kotlin
db.enableSearch("title", "text")
val hits = db.search("invoice")                                             // ids, the best first
val open = db.query<Item>(field("open") eq true, listOf(Sort.relevance), text = "invoice")
```

```dart
await db.enableSearch(['title', 'text']);
final hits = await db.search('invoice'); // ids, the best first
final open = await db.query(where: field('open').equals(true), sortBy: [Sort.relevance], text: 'invoice');
```

```ts
await db.enableSearch('title', 'text');
const hits = await db.search('invoice'); // ids, the best first
const open = await db.query({ filter: eq(field('open'), true), text: 'invoice', sortBy: [{ special: 'textScore' }] });
```

### Categories and totals

A view sorts documents below categories and adds up. It shows a page at a time, also of a million documents. `toggled` has the categories
somebody opened.

```swift
let byCountry = ViewDesign(["columns": [
    ["name": "country", "isCategory": true, "sorting": "ascending"],
    ["name": "name", "sorting": "ascending"],
    ["name": "age", "totalMode": "sum"],
]])
let closed = try await people.view(byCountry)                               // France, Spain, with totals["age"]
let open = try await people.view(byCountry, page: ViewPage(toggled: [closed.rows[1].entry]))
```

```kotlin
val byCountry = Json.decodeFromString<JsonObject>("""{ "columns": [
    { "name": "country", "isCategory": true, "sorting": "ascending" },
    { "name": "name", "sorting": "ascending" },
    { "name": "age", "totalMode": "sum" }
] }""")
val closed = people.view(byCountry)                                         // France, Spain, with totals["age"]
val open = people.view(byCountry, ViewPage(toggled = setOf(closed.rows[1].entry)))
```

```dart
const byCountry = {
  'columns': [
    {'name': 'country', 'isCategory': true, 'sorting': 'ascending'},
    {'name': 'name', 'sorting': 'ascending'},
    {'name': 'age', 'totalMode': 'sum'},
  ],
};
final closed = await people.view(byCountry); // France, Spain, with totals['age']
final open = await people.view(byCountry, page: ViewPage(toggled: {closed.rows[1].entry}));
```

```ts
const byCountry = {
  columns: [
    { name: 'country', isCategory: true, sorting: 'ascending' },
    { name: 'name', sorting: 'ascending' },
    { name: 'age', totalMode: 'sum' },
  ],
};
const closed = await people.view(byCountry); // France, Spain, with totals.age
const open = await people.view(byCountry, { toggled: [closed.rows[1].entry] });
```

### Lists that follow

`observe` tells about changes in every database that the query shows, also through `include` and `related`. `observeView` does the same
for a page of a view. The index of a view stays on the device, encrypted: MindooDB finds it by the design, only reads what changed
since, and removes those that no one uses any more. It does not matter whether the user, a sync or another device made the change.

```swift
for try await page in people.observeView(byCountry) { rows = page.rows }
```

```kotlin
people.observeView(byCountry).collect { rows = it.rows }
```

```dart
people.observeView(byCountry).listen((page) => setState(() => rows = page.rows));
```

```tsx
const { rows } = useView(people, byCountry, { toggled });
```

### Near in meaning

A model turns a text or a picture into a list of numbers, and similar ones into similar lists. Your app brings the model; MindooDB keeps
the numbers as a field of the document, encrypted and synced like the others, and finds the nearest. Filters and words count at the same
time.

```swift
try await db.create(["title": "Sea", "year": 2024, "meaning": .vector(numbers)])
try await db.enableSearch(vectors: ["meaning"])      // at each start
let found = try await db.query(where: .field("year") > 2020, near: Near("meaning", to: question, limit: 10))
```

```kotlin
db.create(fieldsOf("title" to "Sea", "year" to 2024, "meaning" to numbers))   // a FloatArray
db.enableSearch(vectors = listOf("meaning"))
val found = db.query<Film>(field("year") gt 2020, near = Near("meaning", question, limit = 10))
```

```dart
await db.create({'title': 'Sea', 'year': 2024, 'meaning': numbers}); // a Float32List
await db.enableSearch([], ['meaning']);
final found = await db.query(where: field('year') > 2020, near: Near('meaning', question, limit: 10));
```

```ts
await db.create({ title: 'Sea', year: 2024, meaning: numbers }); // a Float32Array
await db.enableSearchIn({ vectors: ['meaning'] });
const found = await db.query({ filter: gt(field('year'), 2020), near: { field: 'meaning', vector: question, limit: 10 } });
```

`nearness` of a result is 1 for the same direction and 0 for nothing in common. On a Mac, 60,000 sentences with 512 numbers each take
14 ms. All documents need vectors of the same model; after a change of the model, write them again.

### Near on the map

A place is two numbers in degrees, in the fields `lat` and `lng`. A query finds what is around a point or on a part of the map, tells the
`distance` in meters, and has the closest first. Filters, words and vectors count at the same time, and it works offline.

```swift
try await db.create(["title": "Tower", "lat": 52.5208, "lng": 13.4094])
let near = try await db.query(where: .field("open") == true, geo: .around(52.52, 13.405, radius: 5000), limit: 20)
let onMap = try await db.query(geo: .within(south: 52.4, west: 13.2, north: 52.6, east: 13.6))
```

```kotlin
val near = db.query<Site>(field("open") eq true, geo = Geo.around(52.52, 13.405, radius = 5000.0), limit = 20)
val onMap = db.query<Site>(geo = Geo.within(south = 52.4, west = 13.2, north = 52.6, east = 13.6))
```

```dart
final near = await db.query(where: field('open').equals(true), geo: Geo.around(52.52, 13.405, radius: 5000), limit: 20);
final onMap = await db.query(geo: Geo.within(south: 52.4, west: 13.2, north: 52.6, east: 13.6));
```

```ts
const near = await db.query({ filter: eq(field('open'), true), geo: { around: { lat: 52.52, lng: 13.405, radius: 5000 } }, limit: 20 });
const onMap = await db.query({ geo: { within: { south: 52.4, west: 13.2, north: 52.6, east: 13.6 } } });
```

For tens of thousands of places, name an index of `lat` and `lng` at each start, as [above](#which-documents). Then this stays fast.

### Documents that belong together

An invoice has the id of its customer, and its lines have the id of the invoice. One query brings all of it, also from other databases
of the tenant, and `observe` follows changes in all of them.

```swift
let found = try await team["invoices"].query(where: .field("type") == "invoice", more: ["include": [
    "customer": ["db": "customers", "cardinality": "one", "localKey": "customer"],
    "lines": ["cardinality": "many", "filter": "v.eq(v.field('invoice'), v.parentDocId())"],
]])
print(found[0].includes?["customer"]?["fields"]?["name"]?.string ?? "")
```

```kotlin
val found = team["invoices"].query<Invoice>(field("type") eq "invoice", more = fieldsOf("include" to mapOf(
    "customer" to mapOf("db" to "customers", "cardinality" to "one", "localKey" to "customer"),
    "lines" to mapOf("cardinality" to "many", "filter" to "v.eq(v.field('invoice'), v.parentDocId())"),
)))
println(found[0].includes!!["customer"])   // with docId and fields
```

```dart
final found = await team['invoices'].query(where: field('type').equals('invoice'), more: {
  'include': {
    'customer': {'db': 'customers', 'cardinality': 'one', 'localKey': 'customer'},
    'lines': {'cardinality': 'many', 'filter': "v.eq(v.field('invoice'), v.parentDocId())"},
  },
});
print(found[0].includes!['customer']['fields']['name']);
```

```ts
const found = await team.database('invoices').query({
  filter: eq(field('type'), 'invoice'),
  include: {
    customer: { db: 'customers', cardinality: 'one', localKey: 'customer' },
    lines: { cardinality: 'many', filter: "v.eq(v.field('invoice'), v.parentDocId())" },
  },
});
console.log(found[0].includes?.customer.fields.name);
```

`related` counts and adds up such documents without bringing them, and can ask for those that have none; see
[the queries of MindooDB](https://github.com/klehmann/MindooDB/blob/main/docs/adhoc-queries.md#questions-about-relations-the-related-clause).

### History

Every change is kept, with who made it and when. Going back is a new change, so nothing is lost by it.

```swift
let changes = try await db.history(of: id).changes                          // the newest first
let before = try await db.document(id, after: changes[1], as: Item.self)
try await db.restore(id, to: changes[1])
```

```kotlin
val changes = db.history(id).changes                                        // the newest first
val before = db.documentAfter<Item>(id, changes[1])
db.restore(id, changes[1])
```

```dart
final changes = (await db.history(id)).changes; // the newest first
final before = await db.documentAfter(id, changes[1]);
await db.restore(id, changes[1]);
```

```ts
const { changes } = await db.history(id); // the newest first
const before = await db.documentAfter(id, changes[1]);
await db.restore(id, changes[1]);
```

### What changed since

For a search index of the system, statistics, or a program that is a member of the tenant and passes the data on to a server of yours.
Each changed document comes once and as it is now, also deleted ones.

```swift
var place = UserDefaults.standard.string(forKey: "place")       // nil the first time: all documents
while true {
    let changed = try await db.changedDocuments(since: place, as: Film.self)
    for film in changed.docs { film.deleted ? remove(film.id) : save(film.id, film.fields) }
    place = changed.next
    UserDefaults.standard.set(place, forKey: "place")
    if !changed.more { break }
}
```

```kotlin
var place = settings.getString("place", null)                               // null the first time: all documents
do {
    val changed = db.changedDocuments<Film>(place)
    for (film in changed.docs) if (film.deleted) remove(film.docId) else save(film.docId, film.fields!!)
    place = changed.next
    settings.edit().putString("place", place).apply()
} while (changed.more)
```

```dart
var place = settings.getString('place'); // null the first time: all documents
for (var more = true; more;) {
  final changed = await db.changedDocuments(since: place);
  for (final film in changed.docs) {
    film.deleted ? remove(film.id) : save(film.id, film.fields!);
  }
  await settings.setString('place', place = changed.next);
  more = changed.more;
}
```

```ts
let place = settings.getItem('place') ?? undefined; // nothing the first time: all documents
for (let more = true; more; ) {
  const changed = await db.changedDocuments({ since: place });
  for (const film of changed.docs) film.deleted ? remove(film.id) : save(film.id, film.fields);
  settings.setItem('place', (place = changed.next));
  more = changed.more;
}
```

A place is only good for the database on this device. And there is a call that tells when it is
time to look again: `changes`, in TypeScript `onChange`.

### Drafts

Changes that stay on this device until somebody has looked at them: a form with several steps, what an assistant suggests, a large
clean-up. The databases of a draft show the live documents with these changes, also what arrives meanwhile, and take the same calls.

```swift
let draft = try await team.createDraft(label: "New prices")
try await draft["products"].update(id, ["price": 12])
let difference = try await draft.difference(of: id, in: "products")   // price: 10, then 12
try await draft.commit()                                              // or discard()
```

```kotlin
val draft = team.createDraft("New prices")
draft["products"].update(id, fieldsOf("price" to 12))
draft.changes().forEach { println("${it.name}: ${it.changed} changed") }
draft.commit()
```

```dart
final draft = await team.createDraft('New prices');
await draft['products'].update(id, {'price': 12});
await draft.commit('products', [id]); // only this document
```

```ts
const draft = await team.createDraft('New prices');
await draft.database('products').update(id, { price: 12 });
await draft.commit();
```

`drafts()` has those that are still open, also after the app was closed.

## Values that merge

Anna and Ben change the same document without a connection. What happens afterwards depends on the kind of value.

| | What several people do to it | For |
|---|---|---|
| Text, which is every string | comes together, letter by letter | titles, notes |
| Formatted text | the same, with its formatting | articles, messages |
| Atomic string | one of them wins as a whole | a status, an id, a color |
| Counter | adds up | likes, stock |
| Date, bytes, number, yes/no | one of them wins | |
| List, object | each entry for itself | |

<!-- for swift,kotlin -->
The type of the property says it:
<!-- end -->

```swift
struct Film: Codable, Sendable {
    enum State: String, Codable { case planned, seen }
    var title: String
    @Atomic var state = State.planned
    @Counter var likes = 0
    var released: Date
}
```

```kotlin
@Serializable data class Film(val title: String, val state: Atomic = "planned", val likes: Counter = 0, val released: Timestamp)
```

```dart
await films.create({'title': 'Sea', 'state': atomic('planned'), 'likes': counter(), 'released': DateTime.now()});
```

```ts
await films.create({ title: 'Sea', state: atomic('planned'), likes: counter(), released: new Date() });
```

`edit` changes several things at once, also inside of lists and texts. Either all of it is saved or nothing:

```swift
try await films.edit(id) {
    $0.add(1, to: "likes")
    $0.append("blue", to: "tags")
    $0.set(["cast", "lead"], "Eva")
}
```

```kotlin
films.edit(id) {
    add("likes")
    append("tags", "blue")
    set(at("cast", "lead"), "Eva")
}
```

```dart
await films.edit(id, (film) => film..add('likes')..append('tags', ['blue'])..set(['cast', 'lead'], 'Eva'));
```

```ts
await films.edit(id, (film) => film.add('likes').append('tags', 'blue').set(['cast', 'lead'], 'Eva'));
```

An editor reads a text, and gives back what it read along with the new text. So what others wrote in the meantime stays:

```swift
let seen = try await films.text("notes", of: id)!            // .string, or .spans with formatting
try await films.edit(id, since: seen) { $0.write(newText, to: "notes") }
```

```kotlin
val seen = films.text(id, "notes")!!                         // .text, or .spans with formatting
films.edit(id, since = seen) { write("notes", newText) }
```

```dart
final seen = (await films.text(id, 'notes'))!; // .text, or .spans with formatting
await films.edit(id, (film) => film.write('notes', newText), since: seen);
```

```ts
const seen = await films.text(id, 'notes'); // .text, or .spans with formatting
await films.edit(id, (film) => film.write('notes', newText), seen);
```

## Files that travel with your documents

A photo, a recording or a PDF belongs to a document. It is encrypted like the document, works offline, and `sync()` brings it to the
other devices, too. There is no second storage to run, and no links that expire. A file can have any size: it is written and read in
pieces, and only a few MB of it are in memory.

| | Swift | Kotlin | Dart | TypeScript |
|---|---|---|---|---|
| Add a file from disk | `addFile(to: doc, from: url, mimeType:)` | `addFile(doc, file, mimeType)` | `addFileFrom(doc, path, …)` | `addFileFrom(doc, path, …)`, `addFile(doc, blob, …)` |
| Add what comes piece by piece | `addFile(to: doc, from: pieces, …)` | `addFile(doc, pieces, …)` | `addFileStream(doc, pieces, …)` | `addFileStream(doc, pieces, …)` |
| Add more at the end | `append(to: id, of: doc, from:)` | `appendToFile(doc, id, pieces)` | `appendToFile(doc, id, pieces)` | `appendToFile(doc, id, pieces)` |
| Read all of it | `data(of: id, in: doc)` | `readFile(doc, id)` | `readFile(doc, id)` | `readFile(doc, id)` |
| Read here and there | `open(id, of: doc).read(at:count:)` | `openFile(doc, id).read(start, count)` | `openFile(doc, id).read(start, count)` | `(await openFile(doc, id)).read(start, count)` |
| Read piece by piece | `open(id, of: doc).pieces()` | `openFile(doc, id).pieces()` | `openFile(doc, id).pieces()` | `(await openFile(doc, id)).pieces()` |

Bytes in the middle of a file cannot be replaced. Add the new version and remove the old one; the history of the document still has both.

### A photo

```swift
let trips = team["trips"]
let trip = try await trips.create(["title": "Lisbon"])
let id = try await trips.addFile(to: trip, jpeg, name: "tram.jpg", mimeType: "image/jpeg")

// On every device after a sync:
for file in try await trips.files(of: trip) { print(file.fileName, file.size) }
let image = UIImage(data: try await trips.data(of: id, in: trip))
```

```kotlin
val id = trips.addFile(trip, piecesOf { contentResolver.openInputStream(uri)!! }, "image/jpeg", "tram.jpg")
val bytes = trips.readFile(trip, id)
val image = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
```

```dart
final id = await trips.addFileFrom(trip, picked.path, fileName: 'tram.jpg', mimeType: 'image/jpeg');
FutureBuilder(future: photo, // once, in initState: trips.readFile(trip, id)
  builder: (context, image) => image.hasData ? Image.memory(image.data!) : const CircularProgressIndicator());
```

<!-- for react-native -->
```ts
const id = await trips.addFileFrom(trip, picked.uri, { fileName: 'tram.jpg', mimeType: 'image/jpeg' });
await trips.saveFile(trip, id, `${cache}/tram.jpg`); // for <Image source={{ uri: `file://${cache}/tram.jpg` }} />
```
<!-- end -->
<!-- for web -->
```ts
const id = await trips.addFile(trip, input.files[0], { fileName: 'tram.jpg', mimeType: 'image/jpeg' });
const [photo] = await trips.files(trip);
img.src = URL.createObjectURL(await fileAsBlob(trips, trip, photo));
```
<!-- end -->

### A download, straight into the database

It never lies unencrypted on the disk. If the connection breaks, nothing of the file stays.

```swift
let (bytes, _) = try await URLSession.shared.bytes(from: url)
try await trips.addFile(to: trip, from: bytes.inPieces(), name: "map.pdf", mimeType: "application/pdf")
```

```kotlin
trips.addFile(trip, piecesOf { URL(address).openStream() }, "application/pdf", "map.pdf")
```

```dart
final response = await http.Client().send(http.Request('GET', url));
await trips.addFileStream(trip, response.stream, fileName: 'map.pdf', mimeType: 'application/pdf');
```

<!-- for web -->
```ts
const { body } = await fetch(url);
await trips.addFileStream(trip, body!, { fileName: 'map.pdf', mimeType: 'application/pdf' });
```
<!-- end -->
<!-- for react-native -->
React Native has no streams of its own for `fetch`. `addFileStream` takes any async iterator of `Uint8Array`s, for example of a library that
downloads in pieces.
<!-- end -->

### A video that can be wound forward

<!-- for swift,kotlin -->
The player asks for the bytes it needs, and only their pieces are decrypted. Nothing is unpacked to a temporary file.
<!-- end -->

```swift
import AVFoundation
import MindooDB
import UniformTypeIdentifiers

final class Film: NSObject, AVAssetResourceLoaderDelegate, @unchecked Sendable {
    private let file: ReadableFile, type: UTType, queue = DispatchQueue(label: "film")
    private(set) lazy var asset: AVURLAsset = {
        // A scheme that the system does not know, so it asks here. Keep the `Film` as long as the player.
        let asset = AVURLAsset(url: URL(string: "mindoodb:///film")!)
        asset.resourceLoader.setDelegate(self, queue: queue)
        return asset
    }()
    init(_ file: ReadableFile, type: UTType) { (self.file, self.type) = (file, type) }

    func resourceLoader(_: AVAssetResourceLoader, shouldWaitForLoadingOfRequestedResource request: AVAssetResourceLoadingRequest) -> Bool {
        if let info = request.contentInformationRequest {
            info.contentType = type.identifier
            info.contentLength = file.size
            info.isByteRangeAccessSupported = true
        }
        guard let wanted = request.dataRequest else { request.finishLoading(); return true }
        Task {
            do {
                var at = wanted.requestedOffset
                let end = wanted.requestsAllDataToEndOfResource ? file.size : at + Int64(wanted.requestedLength)
                while at < end, !request.isCancelled {
                    let piece = try await file.read(at: at, count: Int(min(end - at, 262_144)))
                    if piece.isEmpty { break }
                    wanted.respond(with: piece)
                    at += Int64(piece.count)
                }
                request.finishLoading()
            } catch { request.finishLoading(with: error) }
        }
        return true
    }
}

let film = Film(try await trips.open(id, of: trip), type: .mpeg4Movie)
let player = AVPlayer(playerItem: AVPlayerItem(asset: film.asset))
```

```kotlin
class Film(private val file: ReadableFile) : MediaDataSource() {
    override fun getSize() = file.size
    // The player calls this on a thread of its own.
    override fun readAt(position: Long, buffer: ByteArray, offset: Int, size: Int): Int {
        val bytes = file.core.read(position.toULong(), size.toULong())
        bytes.copyInto(buffer, offset)
        return if (bytes.isEmpty() && size > 0) -1 else bytes.size
    }
    override fun close() = file.close()
}

val player = MediaPlayer().apply { setDataSource(Film(trips.openFile(trip, id))); setOnPreparedListener { it.start() }; prepareAsync() }
```

<!-- for dart -->
Players take a path or an address. Save the file with `saveFile(trip, id, path)`, or let a small `HttpServer` on the device
answer range requests with `read(start, count)`.
<!-- end -->
<!-- for react-native -->
Players take a path or an address. Save the file with `saveFile(trip, id, path)` and delete it afterwards; it is not encrypted there.
<!-- end -->
<!-- for web -->
`fileAsBlob(trips, trip, file)` makes a `Blob`, and `URL.createObjectURL` an address for `<video>`, which can then go to any place in it.
<!-- end -->

### A recording that grows

```swift
let id = try await trips.addFile(to: trip, Data(), name: "track.gpx", mimeType: "application/gpx+xml")
try await trips.append(to: id, of: trip, from: AsyncStream { $0.yield(points); $0.finish() })   // points is a Data
```

```kotlin
val id = trips.addFile(trip, ByteArray(0), "application/gpx+xml", "track.gpx")
trips.appendToFile(trip, id, flowOf(points.encodeToByteArray()))
```

```dart
final id = await trips.addFile(trip, Uint8List(0), fileName: 'track.gpx', mimeType: 'application/gpx+xml');
await trips.appendToFile(trip, id, Stream.value(utf8.encode(points)));
```

```ts
const id = await trips.addFile(trip, new Uint8Array(), { fileName: 'track.gpx', mimeType: 'application/gpx+xml' });
await trips.appendToFile(trip, id, [new TextEncoder().encode(points)]);
```

Each `append` is a change of the document, so collect a few seconds of it and not every line.
