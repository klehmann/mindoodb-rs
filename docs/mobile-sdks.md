# Draft: the page "MindooDB for iOS, Android and Flutter"

A draft for `/get-started/mobile`, kept here until the project is public. Prices, names of packages and download addresses are
not decided; places that depend on that are marked with ⟨…⟩.

---

## An encrypted database your users share. In your native app.

MindooDB keeps your app's data on the device, encrypted, and syncs it between people and devices. It works without a connection. The
server in between never sees the content. Swift, Kotlin and Dart get the same functions, and a document written on an iPhone opens on
Android and in the browser.

- **Works offline.** Every read and write goes to the device. There is no loading spinner to design.
- **Merges by itself.** Two people change the same document on a plane; both changes are there after landing.
- **Encrypted from end to end.** On the device, on the way and on the server. Keys stay with your users.
- **A real database.** Queries with joins, full-text search, categorized views with totals, the history of each document, files of any size.
- **Small.** 1 million documents in ⟨204⟩ MB of memory at the most. No JavaScript engine inside.

## A shared list in five minutes

Three steps: add the package, create a tenant, show a query. A *tenant* is what a group of people shares, with all of its databases.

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
                for try await rows in list.observe(["sortBy": [["field": "title"]], "fields": ["title", "done"]], as: Item.self) { items = rows }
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
    : try await Tenant.create(at: directory, id: "shopping", name: "cn=anna", password: password)
Shopping(list: team["shopping"])
```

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
    else Tenant.create(directory, "shopping", "cn=anna", password)
val list = team["shopping"]

@Composable fun Shopping(list: Database) {
    val scope = rememberCoroutineScope()
    val items by remember {
        list.observe<Item>(buildJsonObject {
            putJsonArray("sortBy") { addJsonObject { put("field", "title") } }
            putJsonArray("fields") { add("title"); add("done") }
        })
    }.collectAsState(emptyList())
    LazyColumn {
        items(items, { it.docId }) { item ->
            Text(item.fields.title, Modifier.clickable {
                scope.launch { list.update(item.docId, buildJsonObject { put("done", true) }) }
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
    : await Tenant.create(directory, id: 'shopping', name: 'cn=anna', password: password);
final list = team['shopping'];

StreamBuilder(
  stream: items, // once, in initState: list.observe({'sortBy': [{'field': 'title'}], 'fields': ['title', 'done']})
  builder: (context, rows) => ListView(
    children: [
      for (final item in rows.data ?? <Doc>[])
        ListTile(title: Text('${item.fields['title']}'), onTap: () => list.update(item.id, {'done': true})),
    ],
  ),
);
```

> **Which password?** Make a random one at the first start and keep it in the keychain or keystore. Nobody has to type it. The example
> apps do it this way.

## Now with a second phone

You need a server. It passes on encrypted entries and cannot read them. On your computer, for trying it out: ⟨one command⟩. On the
internet: `install.sh`, which sets up Docker, a certificate, backups and updates.

| | Swift | Kotlin | Dart |
|---|---|---|---|
| Put the tenant on the server | `team.publish(to: url, user: file, password: p)` | `team.publish(url, file, p)` | `team.publish(url, user: file, password: p)` |
| Make an invitation | `team.invite()` | `team.invite()` | `team.invite()` |
| On the other phone | `Tenant.askToJoin(at:link:name:password:device:)` | `Tenant.askToJoin(…)` | `Tenant.askToJoin(…)` |
| See who asks, let them in | `team.joinRequests()`, `team.decide(r, accept: true)` | the same | `team.decideRequest(r, accept: true)` |
| Get in | `Tenant.enter(at:password:)` | `Tenant.enter(…)` | `Tenant.enter(…)` |
| Sync | `team.sync()` | `team.sync()` | `team.sync()` |
| Sync when something is new | `for try await _ in team.serverChanges` | `team.serverChanges.collect { }` | `team.serverChanges.listen(…)` |

The list on both screens follows by itself, because `observe` sees what a sync brings.

## What else is in it

| I want to … | |
|---|---|
| find words | `enableSearch(in: ["title", "text"])`, then `search("invoice")` |
| show documents below categories, with totals | `view(design, named:, page:)`; it also scrolls through a million rows |
| join documents | `query(["related": …])` and `include`, as in the TypeScript SDK |
| see who changed what, and go back | `history(of:)`, `document(_:after:)`, `restore(_:to:)` |
| attach photos and videos | `addFile(to:from:mimeType:)`, `data(of:in:range:)` |
| use a second device of the same person | `isApproved()`, `waitingDevices()`, `decide(_:approve:)` |

Queries, filters and views are written as in the TypeScript SDK, so its reference counts here too.

## Licence

⟨Not decided. Proposal: trying and developing is free; an app that is released needs a licence, which includes updates for 12 months.⟩

## Three complete apps

The same notes app with invitations, a second device and sync: `bindings/ios`, `bindings/android`, `bindings/dart/example`.
