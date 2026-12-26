# Draft: the page "MindooDB for iOS, Android, Flutter and React Native"

A draft for `/get-started/mobile`, kept here until the project is public. Prices, names of packages and download addresses are
not decided; places that depend on that are marked with ⟨…⟩.

---

## An encrypted database your users share. In your native app.

MindooDB keeps your app's data on the device, encrypted, and syncs it between people and devices. It works without a connection. The
server in between never sees the content. Swift, Kotlin, Dart and TypeScript get the same functions, and a document written on an iPhone opens on
Android and in the browser.

- **Works offline.** Every read and write goes to the device. There is no loading spinner to design.
- **Merges by itself.** Two people change the same document on a plane; both changes are there after landing.
- **Encrypted from end to end.** On the device, on the way and on the server. Keys stay with your users.
- **A real database.** Queries with joins, full-text search, categorized views with totals, the history of each document, files of any size.
- **Small.** 1 million documents in ⟨204⟩ MB of memory at the most. No JavaScript engine inside.

## A shared list in five minutes

Three steps: add the package, create a tenant, show a query.

> **Five words you need**
>
> - A **tenant** is what a group of people shares: a family, a team, a company. It has its own keys, and nobody outside can read it.
> - A **database** is a part of a tenant, such as `team["shopping"]`. It is there as soon as you write to it.
> - A **document** is a JSON object with an id, a history and files. Fields that two people change at the same time are merged.
> - The **administrator** founded the tenant and lets others in. The app that calls `Tenant.create` is the first one.
> - A **sync** exchanges what is new with a server. Until then everything stays on the device, and nothing waits for it.

### Swift

Xcode › File › Add Package Dependencies › ⟨address⟩. iOS 17, macOS 14.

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

The *label* is what people read; only members can. The *id* of the tenant, `team.id`, is made by the SDK and is unique, so two teams may
have the same label. The *name* is the person with their organization, short as here or as `cn=Anna Smith/o=Acme`. It cannot be left out,
because rules can apply to a whole organization, `*/o=Acme`. An app for families can put its own word there.

### Kotlin

```kotlin
// build.gradle.kts, with the repository ⟨address⟩
dependencies { implementation("de.mindoo:mindoodb:⟨version⟩") }
```

Android 8 or later, with the plugin for `kotlinx.serialization`.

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

### Flutter

```yaml
dependencies:
  mindoodb: ⟨version⟩
```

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

### React Native

```sh
npm install mindoodb-react-native @ubjs/react-native
```

React Native ⟨0.77⟩ or later (tested with 0.89), iOS 17, Android 8. It contains native code, so with Expo it needs a development build, not Expo Go.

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

`useQuery` draws the list again after every change, by whomever. All work is done on other threads, so scrolling stays smooth. What
follows is written for Swift, Kotlin and Dart; the names in TypeScript are those of Dart.

> **Which password?** Make a random one at the first start and keep it in the keychain or keystore. Nobody has to type it. The example
> apps do it this way.

## Now with a second person

You need a server. It passes on encrypted entries and cannot read them. On your computer, for trying it out: ⟨one command⟩. On the
internet: `install.sh`, which sets up Docker, a certificate, backups and updates.

**1. Anna, who founded the tenant, puts it on the server and makes a link.** She sends it as she likes, or shows it as a QR code.

```swift
try await team.publish(to: url, user: identityFile, password: identityPassword)
let link = try await team.invite()
```

**2. Ben asks to join.** His app makes his keys, which never leave his phone, and shows a short code.

```swift
let code = try await Tenant.askToJoin(at: directory, link: link, name: "Ben Miller/Acme", password: password, device: "Ben's iPhone")
```

**3. Anna compares the code with Ben, by phone or across the table, and lets him in.** Then she knows that it is really him, and not
somebody who found the link.

```swift
for request in try await team.joinRequests() {
    print(request.name, request.device, request.code)
    try await team.decide(request, accept: true)
}
```

**4. Ben gets in.** `enter` returns nothing until Anna has decided, so ask again every five seconds while he waits, and when he opens the app.

```swift
if let team = try await Tenant.enter(at: directory, password: password) { try await team.sync("shopping") }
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

### Sync, and how far it is

Call `sync` when the app starts, when it comes to the front, and when `serverChanges` says that there is something new. The first sync of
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

To stop it, cancel the task in Swift or the coroutine in Kotlin; in Dart and TypeScript call `team.cancelSync()`. If the connection breaks or the app is
closed, nothing is lost: the next sync goes on from there.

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
With `network` nothing leaves the network. The other device must have the app open: phones stop apps in the background.

- **iOS** asks the user for access to the local network. Put `_mindoodb._udp` below `NSBonjourServices` into the Info.plist, and the
  reason into `NSLocalNetworkUsageDescription`.
- **Android** needs nothing up to API level 36. An app for level 37 has to
  [ask for `ACCESS_LOCAL_NETWORK`](https://developer.android.com/privacy-and-security/local-network-permission).

### The same calls in all three

| | Swift | Kotlin | Dart |
|---|---|---|---|
| Put the tenant on the server | `publish(to: url, user: file, password: p)` | `publish(url, file, p)` | `publish(url, user: file, password: p)` |
| Make an invitation | `invite()` | `invite()` | `invite()` |
| Ask to join | `Tenant.askToJoin(at:link:name:password:device:)` | `Tenant.askToJoin(…)` | `Tenant.askToJoin(…)` |
| Let people in | `joinRequests()`, `decide(r, accept: true)` | the same | `joinRequests()`, `decideRequest(r, accept: true)` |
| Get in | `Tenant.enter(at:password:)` | `Tenant.enter(…)` | `Tenant.enter(…)` |
| Approve an own device | `waitingDevices()`, `decide(d, approve: true)` | the same | `waitingDevices()`, `decideDevice(d, approve: true)` |

## What else is in it

| I want to … | |
|---|---|
| find words | `enableSearch(in: ["title", "text"])`, then `search("invoice")` |
| find what means the same | see [Near in meaning](#near-in-meaning) |
| try out changes before anybody sees them | see [Drafts](#drafts) |
| show documents below categories, with totals | `view(design, page:)`; it also scrolls through a million rows |
| join documents | `related` and `include` in a query, as in the TypeScript SDK |
| keep something else up to date, such as Spotlight or a server of yours | `changedDocuments(since:)`, see [What changed since](#what-changed-since) |
| see who changed what, and go back | `history(of:)`, `document(_:after:)`, `restore(_:to:)` |
| attach photos and videos | see the next section |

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

Fields inside of others, such as `address.city`, are named once at each start, and so are indexes, which make queries fast in databases with
very many documents: `enableQueries(in: ["address.city"], indexes: [["state", "date"]])`.

`observe` takes the same and goes on after every change. For everything else, `query` also takes the JSON of the TypeScript SDK, so its
reference counts here too.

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

For tens of thousands of places, `enableQueries(indexes: [["lat", "lng"]])` at each start keeps this fast.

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

The other languages have `changedDocuments` as well. A place is only good for the database on this device. `changes` tells when it is
time to look again.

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

In Swift and Kotlin the type of the property says it:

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

TypeScript has the same `atomic` and `counter`, and takes a `Date`.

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

## Files that travel with your documents

A photo, a recording or a PDF belongs to a document. It is encrypted like the document, works offline, and `sync()` brings it to the
other devices, too. There is no second storage to run, and no links that expire. A file can have any size: it is written and read in
pieces, and only a few MB of it are in memory.

| | Swift | Kotlin | Dart |
|---|---|---|---|
| Add a file from disk | `addFile(to: doc, from: url, mimeType:)` | `addFile(doc, file, mimeType)` | `addFileFrom(doc, path, …)` |
| Add what comes piece by piece | `addFile(to: doc, from: pieces, …)` | `addFile(doc, pieces, …)` | `addFileStream(doc, pieces, …)` |
| Add more at the end | `append(to: id, of: doc, from:)` | `appendToFile(doc, id, pieces)` | `appendToFile(doc, id, pieces)` |
| Read all of it | `data(of: id, in: doc)` | `readFile(doc, id)` | `readFile(doc, id)` |
| Read here and there | `open(id, of: doc).read(at:count:)` | `openFile(doc, id).read(start, count)` | `openFile(doc, id).read(start, count)` |
| Read piece by piece | `open(id, of: doc).pieces()` | `openFile(doc, id).pieces()` | `openFile(doc, id).pieces()` |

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

### A video that can be wound forward

The player asks for the bytes it needs, and only their pieces are decrypted. Nothing is unpacked to a temporary file.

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

In Flutter, players take a path or an address. Save the file with `saveFile(trip, id, path)`, or let a small `HttpServer` on the device
answer range requests with `read(start, count)`.

### A recording that grows

```dart
final id = await trips.addFile(trip, Uint8List(0), fileName: 'track.gpx', mimeType: 'application/gpx+xml');
await trips.appendToFile(trip, id, Stream.value(utf8.encode(points)));
```

Each `append` is a change of the document, so collect a few seconds of it and not every line.

## Licence

⟨Not decided. Proposal: trying and developing is free; an app that is released needs a licence, which includes updates for 12 months.⟩

## Four complete apps

The same notes app with invitations, a second device and sync: `bindings/ios`, `bindings/android`, `bindings/dart/example`,
`bindings/react-native/example`.
