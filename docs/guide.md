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
        items(items, { it.id }) { item ->
            Text(item.fields.title, Modifier.clickable {
                scope.launch { list.update(item.id, fieldsOf("done" to true)) }
            })
        }
    }
}
```

<!-- end -->
<!-- for jvm -->
### Compose, or a server

```kotlin
@Serializable data class Item(val title: String, val done: Boolean = false)

val directory = File(System.getProperty("user.home"), ".my-app/team")
val team = if (Tenant.exists(directory)) Tenant.open(directory, password)
    else Tenant.create(directory, "Our shopping", "Anna Smith/Acme", password)
val list = team["shopping"]

@Composable fun Shopping(list: Database) {
    val scope = rememberCoroutineScope()
    val items by remember {
        list.observe<Item>(sortBy = listOf(Sort.ascending("title")))
    }.collectAsState(emptyList())
    LazyColumn {
        items(items, { it.id }) { item ->
            Text(item.fields.title, Modifier.clickable {
                scope.launch { list.update(item.id, fieldsOf("done" to true)) }
            })
        }
    }
}
```

A server has the same `Tenant`, only without a screen. It keeps one object for each person it works for and uses it from all its threads:

```kotlin
val open = list.query<Item>(where = field("done") eq false)          // in a request
scope.launch { list.changes.collect { reindex() } }                 // as long as the server runs
scope.launch { team.serverChanges.collect { team.sync("shopping") } }
```
<!-- end -->
<!-- for rust -->
### A program, a service, an app

```rust
use mindoodb::{field, json, Atomic, Query, Result, Sort, Tenant};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Item {
    title: String,
    done: bool,
}

fn shopping(password: &str) -> Result<()> {
    let directory = "data/team";
    let team = if Tenant::exists(directory) {
        Tenant::open(directory, password)?
    } else {
        Tenant::create(directory, "Our shopping", "Anna Smith/Acme", password)?
    };
    let list = team.database("shopping");
    let id = list.create(&Item { title: "Milk".into(), done: false })?;
    list.update(&id, &json!({ "done": true }))?;

    // The result now, and again after every change, by whomever. The loop waits for the next one.
    for items in list.observe::<Item>(Query::new().sort(Sort::ascending("title")))? {
        for item in items? {
            println!("{} {}", item.fields.title, item.fields.done);
        }
    }
    Ok(())
}
```

Fields are anything that `serde` can write as an object: a type of your own, or `json!({ … })`. `Object` reads a document whatever is in it.

**Calls wait** for the disk or the network, and none needs an async runtime. `Tenant` and `Database` are handles that are cheap to clone and
work on all threads. In an async program, or one with a window, do the work on another thread, and let a closure tell you about changes. It
is called on the thread that writes, so it must not use the database itself:

```rust
let changed = Arc::new(tokio::sync::Notify::new());
let wake = changed.clone();
let subscription = list.on_query_change(field("done").eq(false), move || wake.notify_one())?;   // as long as this exists
loop {
    let list = list.clone();
    let open = tokio::task::spawn_blocking(move || list.query::<Item>(field("done").eq(false))).await.unwrap()?;
    show_items(open);
    changed.notified().await;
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

Any framework works; `useQuery` is a hook for React.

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

- **Several tabs** can have the same data open. It is in one of them, and the others use it there, also after that one was closed. You need
  not do anything for it. Only a change that is under way when that tab is closed fails: nobody knows then whether it was stored.
- **The password.** A browser has no keychain. Ask for it, or let a passkey protect it. [What it does](#the-password).
- **Browsers clean up.** They may delete the data of pages that were not used for long. `keepData()` asks to keep it; what was synced
  comes back in any case.
- **Files** are `Blob`s: `addFile(id, input.files[0], …)` takes one of any size, `fileAsBlob()` gives you one for a picture or a video.
- **The server** has to allow the address of your page (`MINDOODB_CORS_ORIGIN`).
<!-- end -->
<!-- for node -->
### A program, or a server

```ts
import { eq, field, Tenant } from 'mindoodb-node';

interface Item {
  title: string;
  done: boolean;
}

const directory = 'data/team';
const team = (await Tenant.exists(directory))
  ? await Tenant.open(directory, { password })
  : await Tenant.create(directory, { label: 'Our shopping', name: 'Anna Smith/Acme', password });
const list = team.database<Item>('shopping');

const id = await list.create({ title: 'Milk', done: false });
await list.update(id, { done: true });
const open = await list.query({ filter: eq(field('done'), false), sortBy: [{ field: 'title' }] });

// As long as the program runs
list.onChange(() => reindex());
team.onServerChange(() => team.sync(['shopping']));
```

All work is done on other threads, so your program goes on answering meanwhile. A server keeps one `Tenant` for each person it works for.
With TypeScript, `Item` gives results a type; what is in a document is not checked.
<!-- end -->
<!-- for react-native,web -->

`useQuery` draws the list again after every change, by whomever. All work is done on other threads, so scrolling stays smooth.
<!-- end -->

The *label* is what people read; only members can. The *id* of the tenant, `team.id`, is made by the SDK and is unique, so two teams may
have the same label. The *name* is the person with their organization, short as here or as `cn=Anna Smith/o=Acme`. It cannot be left out,
because rules can apply to a whole organization, `*/o=Acme`. An app for families can put its own word there. You can pass both forms, and get
the long one back.

<!-- for swift,kotlin,dart,react-native -->
> **Which password?** Make a random one at the first start and keep it in the keychain or keystore. Nobody has to type it. The example
> app does it this way. [What the password does](#the-password), and how to change it, is at the end.
<!-- end -->
<!-- for jvm,rust,node -->
> **Which password?** In a program for people, ask for it at the start, as the example does, or keep a random one in the keychain of the
> system. A server gets it from wherever it has its other secrets. [What the password does](#the-password), and how to change it, is at the end.
<!-- end -->

## Now with a second person

You need a MindooDB server. It passes on encrypted entries and cannot read them. There are two ways to one:

- **To test, take ours:** `https://demo-server1.mindoodb.com` is open for developers. Everybody may put a tenant on it, without an account. Use it
  for test data only, which may be deleted.
- **Your own:** [Install a MindooDB server](https://github.com/klehmann/mindoodb-rs/blob/main/README-server.md) tells how, on your computer or on the
  internet. Setting one up makes an identity file for its administrator, with a password: [where it is and what it is
  for](https://github.com/klehmann/mindoodb-rs/blob/main/README-server.md#put-a-tenant-on-the-server). `publish` takes the content of that file as text, not its path. Keep both out of the apps that you give to others: whoever has them can put tenants on your server.

**1. Anna, who founded the tenant, puts it on the server and makes a link.** She sends it as she likes, or shows it as a QR code. This one
is for everybody. With `person`, such as `Ben Miller/Acme`, a link is only for that person.

```swift
try await team.publish(to: url, user: identityFile, password: identityPassword)
let link = try await team.invite()
```

```kotlin
team.publish("https://db.example.com", identityFile, identityPassword)
val link = team.invite()
```

```rust
team.publish("https://db.example.com", Some((&identity_file, &identity_password)))?;
let link = team.invite(None, 7, None)?;                                       // good for 7 days
```

```dart
await team.publish('https://db.example.com', user: identityFile, password: identityPassword);
final link = await team.invite();
```

```ts
await team.publish('https://db.example.com', { file: identityFile, password: identityPassword });
const link = await team.invite();
```

On the demo server, `publish` needs only the address:

```swift
try await team.publish(to: URL(string: "https://demo-server1.mindoodb.com")!)
```

```kotlin
team.publish("https://demo-server1.mindoodb.com")
```

```rust
team.publish("https://demo-server1.mindoodb.com", None)?;
```

```dart
await team.publish('https://demo-server1.mindoodb.com');
```

```ts
await team.publish('https://demo-server1.mindoodb.com');
```

`invite` returns the part of the link that belongs behind the `#`. Put the address of your app or website in front of it, for example
`https://example.com/join#` and then the text: browsers do not send what is behind the `#` to the website. A QR code can hold the text alone.
`askToJoin` takes both.

**2. Ben asks to join.** His app makes his keys, which never leave his phone, and shows a short code.

```swift
let code = try await Tenant.askToJoin(at: directory, link: link, name: "Ben Miller/Acme", password: password, device: "Ben's iPhone")
```

```kotlin
val code = Tenant.askToJoin(directory, link, "Ben Miller/Acme", password, "Ben's phone")
```

```rust
let code = Tenant::ask_to_join(&directory, &link, "Ben Miller/Acme", &password, "Ben's phone")?;
```

```dart
final code = await Tenant.askToJoin(directory, link: link, name: 'Ben Miller/Acme', password: password, device: "Ben's phone");
```

```ts
const code = await Tenant.askToJoin(directory, { link, name: 'Ben Miller/Acme', password, device: "Ben's phone" });
```

**3. Anna compares the code with Ben, by phone or across the table, and lets him in.** Then she knows that it is really him, and not
somebody who found the link. A request that came through a link for one person has `isProven`, and there is nothing to compare.

```swift
for request in try await team.joinRequests() {
    print(request.name, request.device, request.code)
    try await team.decideRequest(request, accept: true)
}
```

```kotlin
for (request in team.joinRequests()) {
    println("${request.name} ${request.device} ${request.code}")
    team.decideRequest(request, accept = true)
}
```

```rust
for request in team.join_requests()? {
    println!("{} {} {}", request.name, request.device, request.code);
    team.decide_request(&request, true)?;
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

**4. Ben gets in.** `enter` returns nothing until Anna has let him in, so ask again every 15 seconds while he waits, and when he opens the
app. More often is of no use: a server answers an address only a few times in a minute, and devices behind one address on the internet share
that. `Tenant.secondsToWait` says how long it wants to be left alone, if it does: until then `enter` returns nothing even if Ben is in.

```swift
if let team = try await Tenant.enter(at: directory, password: password) { try await team.sync("shopping") }
```

```kotlin
Tenant.enter(directory, password)?.sync("shopping")
```

```rust
if let Some(team) = Tenant::enter(&directory, &password, None)? {
    team.sync(&["shopping"])?;
}
```

```dart
final team = await Tenant.enter(directory, password: password);
await team?.sync(['shopping']);
```

```ts
const team = await Tenant.enter(directory, { password });
await team?.sync(['shopping']);
```

While he waits, `Tenant.exists` is false and `Tenant.waitingCode` returns his code, also after the app was closed. So look at both when the
app starts, before it offers to found a tenant or to join one. If Anna says no, Ben's app does not learn of it: `enter` goes on returning
nothing. Tell him to ask her, and let him ask to join again.

### Another device of your own

Anna adds her tablet herself. No administrator is needed and no link: the tablet makes its own keys and shows a text, and her phone, which
is in already, vouches for it. The phone also gives it her personal key, encrypted for the tablet, so it can read everything at once.

**1. The tablet asks**, under **the same name**. The text has only public keys in it. Show it as a QR code, or let her send it to herself.

```swift
let request = try await Tenant.requestToJoin(at: directory, name: "Anna Smith/Acme", password: password, device: "Anna's iPad")
```

```kotlin
val request = Tenant.requestToJoin(directory, "Anna Smith/Acme", password, "Anna's tablet")
```

```rust
let request = Tenant::request_to_join(&directory, "Anna Smith/Acme", &password, "Anna's tablet")?;
```

```dart
final request = await Tenant.requestToJoin(directory, name: 'Anna Smith/Acme', password: password, device: "Anna's tablet");
```

```ts
const request = await Tenant.requestToJoin(directory, { name: 'Anna Smith/Acme', password, device: "Anna's tablet" });
```

**2. The phone takes it**, best with its camera from the screen of the tablet. If the text came another way, compare the code first: whoever
has the device that is added can read all that Anna can.

```swift
let device = try await phone.readRequest(request)
if userConfirmed(device.device, device.code) { try await phone.addOwnDevice(request) }   // the tablet shows Tenant.waitingCode(at:)
```

```kotlin
val device = phone.readRequest(request)
if (userConfirmed(device.device, device.code)) phone.addOwnDevice(request)   // the tablet shows Tenant.waitingCode(directory)
```

```rust
let device = phone.read_request(&request)?;
if user_confirmed(&device.device, &device.code) {
    phone.add_own_device(&request)?;                                    // the tablet shows Tenant::waiting_code(&directory)
}
```

```dart
final device = await phone.readRequest(request);
if (await userConfirmed(device.device, device.code)) await phone.addOwnDevice(request); // the tablet shows Tenant.waitingCode(directory)
```

```ts
const device = await phone.readRequest(request);
if (await userConfirmed(device.device, device.code)) await phone.addOwnDevice(request); // the tablet shows Tenant.waitingCode(directory)
```

**3. The tablet gets in**, with nothing but the address of the server, which knows by now which tenant the tablet belongs to.

```swift
let tablet = try await Tenant.enter(at: directory, password: password, server: "https://db.example.com")
```

```kotlin
val tablet = Tenant.enter(directory, password, "https://db.example.com")
```

```rust
let tablet = Tenant::enter(&directory, &password, Some("https://db.example.com"))?;
```

```dart
final tablet = await Tenant.enter(directory, password: password, server: 'https://db.example.com');
```

```ts
const tablet = await Tenant.enter(directory, { password, server: 'https://db.example.com' });
```

The tablet can add the next device in turn. `ownDevices` lists those that were added like this, and one can be removed: from the next sync
on it gets nothing any more, and what it has it keeps. **If it was stolen, the administrator has to remove it**, because it can add devices
itself, and can have the tenant deleted from it. Then have the person look at the devices that are left: a thief may have added some, which
stay until they are removed as well. For an administrator it says at each one in `administration.members` who added it.
The [contacts and the sheet for recovery](#when-all-devices-are-lost) are in the list too, as "Rescue device" and "Paper rescue device": if one
of these is removed, that way back is gone.

```swift
for device in try await phone.ownDevices() where device.label == "Anna's iPad" { try await phone.removeOwnDevice(device) }
try await phone.sync()
```

```kotlin
phone.ownDevices().find { it.label == "Anna's tablet" }?.let { phone.removeOwnDevice(it) }
phone.sync()
```

```rust
if let Some(tablet) = phone.own_devices()?.iter().find(|d| d.label == "Anna's tablet") {
    phone.remove_own_device(tablet)?;
}
phone.sync(&[])?;
```

```dart
for (final device in await phone.ownDevices()) {
  if (device.label == "Anna's tablet") await phone.removeOwnDevice(device);
}
await phone.sync();
```

```ts
for (const device of await phone.ownDevices()) if (device.label === "Anna's tablet") await phone.removeOwnDevice(device);
await phone.sync();
```

**When the administrator has a tenant deleted from a device**, for example in Haven with *Wipe tenant data on next connect*, the next `sync`
there deletes it, with everything that was not sent yet, and fails. From then on `Tenant.exists` is false: close the tenant and start as on
a new device. A device that never connects again keeps what it has.

Everybody who was let in with one of these packages may do that, and so may whoever founded the tenant. An administrator with another
program can let somebody in without this right. Then `canAddDevices` is false, and the device needs the administrator, as follows.

### An administrator with more than one device

Whoever founds the tenant has the administrator's key, and only on that device. If it is lost, nobody can let people in any more, and if it
is stolen, the thief is administrator. With a second device you can do better: `share` splits the key, so that each device has a part and
**any two of them open it together**. It also returns a sheet to print, which stands in for the second device.

**This never happens by itself.** Your app has to call `share`, and the best moment is right after the founder's second device was added.
With only one device it fails: add one first.

```swift
let sheet = try await phone.adminKey.share()
printPage(sheet.code)   // best as a QR code. Nobody can show it again
```

```kotlin
val sheet = phone.adminKey.share()
printPage(sheet.code)   // best as a QR code. Nobody can show it again
```

```rust
let sheet = phone.admin_key().share()?;
print_page(&sheet.code);   // best as a QR code. Nobody can show it again
```

```dart
final sheet = await phone.adminKey.share();
printPage(sheet.code); // best as a QR code. Nobody can show it again
```

```ts
const sheet = await phone.adminKey.share();
printPage(sheet.code); // best as a QR code. Nobody can show it again
```

From then on, whatever only an administrator can do fails until the key is open. The app asks for it, with a reason, and it is open for
five minutes once the person has agreed on another device:

```swift
if try await tablet.adminKey.askAndWait("Let Ben in").access == .open {   // while the other device does what follows
    try await tablet.administration.addToGroup("Editors", ["Ben Miller/Acme"])
}

// On the phone, after a sync. Show the reason, and let the person decide:
for request in try await phone.adminKey.requests() {
    try await phone.adminKey.answer(request, allow: userConfirmed(request.device, request.reason))
}
```

```kotlin
if (tablet.adminKey.askAndWait("Let Ben in").access == AdminAccess.OPEN) {   // while the other device does what follows
    tablet.administration.addToGroup("Editors", listOf("Ben Miller/Acme"))
}

// On the phone, after a sync. Show the reason, and let the person decide:
for (request in phone.adminKey.requests()) {
    phone.adminKey.answer(request, allow = userConfirmed(request.device, request.reason))
}
```

```rust
// Waits while the other device does what follows, for at most ten minutes.
if tablet.admin_key().ask_and_wait("Let Ben in", Duration::from_secs(600))?.access == AdminAccess::Open {
    tablet.administration().add_to_group("Editors", &["Ben Miller/Acme"])?;
}

// On the phone, after a sync. Show the reason, and let the person decide:
for request in phone.admin_key().requests()? {
    phone.admin_key().answer(&request, user_confirmed(&request.device, &request.reason))?;
}
```

```dart
// Waits while the other device does what follows.
if ((await tablet.adminKey.askAndWait('Let Ben in')).access == AdminAccess.open) {
  await tablet.administration.addToGroup('Editors', ['Ben Miller/Acme']);
}

// On the phone, after a sync. Show the reason, and let the person decide:
for (final request in await phone.adminKey.requests()) {
  await phone.adminKey.answer(request, allow: await userConfirmed(request.device, request.reason));
}
```

```ts
// Waits while the other device does what follows.
if ((await tablet.adminKey.askAndWait('Let Ben in')).access === 'open') {
  await tablet.administration.addToGroup('Editors', ['Ben Miller/Acme']);
}

// On the phone, after a sync. Show the reason, and let the person decide:
for (const request of await phone.adminKey.requests()) {
  await phone.adminKey.answer(request, await userConfirmed(request.device, request.reason));
}
```

- **The other device has to look for requests.** Let your app do that after each `sync`, and `sync` whenever
  [the server has something new](#sync-and-how-far-it-is). While both apps are open, the answer is there within about a second after the person has agreed.
- **`askAndWait` syncs by itself** and ends with `open`, with `refused` if the person said no, or with `asked` if nobody answered in time. A request
  is good for ten minutes, and so long it waits, unless you name a shorter time. If the key is open or whole already, it returns at once. `ask` does not wait: then look at `state` after each `sync`.
- `isAdmin` stays true while the key is locked.
- **Without the other device**, `adminKey.open` takes the code of the sheet. Alone it opens nothing: it needs a device of the person.
- **A device that is added while the key is open** gets a part too. One that is added while it is locked gets none: open the key and call
  `share` again, with a new sheet. `adminKey.state` lists the `devices` with a part, so your app can remind the person.
- **Keep the sheet away from the devices**, not in the same bag. Whoever has one of the devices with its password, and the sheet, is
  administrator.
- **An administrator needs two sheets.** This one opens the administrator's key, but it does not bring back the data. The one of
  `recovery.createSheet` brings back the data, but not the administrator's key. After all devices were lost, the person first enters a new
  device with the recovery sheet, and then opens the administrator's key there with the other one.

**After a device was lost**, the person does this on one that is left. Let your app lead through it:

1. Open the administrator's key, with another device or the sheet.
2. Look at the person's own `devices` in `administration.members`. `addedBy` names the device that added one. Remove the lost device with
   `administration.removeMember` and its `device`, and so every device that the person does not know: a thief may have added some.
3. Call `share` again, and print the new sheet. If a device that was removed had added some of those that are left, `share` fails and wants
   to be told: pass the `devices` that shall have a part. That can also concern a device that came back by a recovery.
4. Destroy the earlier sheet, and print a new one with `recovery.createSheet` as well. The earlier recovery sheet is worthless from then on.

It is still the same key: somebody who has the lost device, its password and an earlier sheet of `share`, or two lost devices, can open it.

### When all devices are lost

What a person has is encrypted with keys that only their devices have, so nobody can bring them back afterwards, not even the
administrator. A second device is the best protection. These two work without one, and the person has to choose them in time.

**People they trust.** Any two of them together bring the person back. They could also act as the person if they agreed to, so it should be
people who would not:

```swift
try await anna.recovery.setContacts(["Ben Miller/Acme", "Cleo Jones/Acme", "Dora Lee/Acme"])
```

```kotlin
anna.recovery.setContacts(listOf("Ben Miller/Acme", "Cleo Jones/Acme", "Dora Lee/Acme"))
```

```rust
anna.recovery().set_contacts(&["Ben Miller/Acme", "Cleo Jones/Acme", "Dora Lee/Acme"])?;
```

```dart
await anna.recovery.setContacts(['Ben Miller/Acme', 'Cleo Jones/Acme', 'Dora Lee/Acme']);
```

```ts
await anna.recovery.setContacts(['Ben Miller/Acme', 'Cleo Jones/Acme', 'Dora Lee/Acme']);
```

When Anna has lost her phone, she calls two of them. Each makes a text to send her and a password to tell her on the phone, and her new
device takes both:

```swift
// Ben, and Cleo the same way:
let help = try await ben.recovery.help("Anna Smith/Acme")

// Anna:
let back = try await Tenant.recover(at: directory, password: password, device: "Anna's new iPhone",
    help: [Help(text: textOfBen, password: passwordOfBen), Help(text: textOfCleo, password: passwordOfCleo)])
```

```kotlin
// Ben, and Cleo the same way:
val help = ben.recovery.help("Anna Smith/Acme")

// Anna:
val back = Tenant.recover(directory, password, "Anna's new phone",
    help = listOf(Help(textOfBen, passwordOfBen), Help(textOfCleo, passwordOfCleo)))
```

```rust
// Ben, and Cleo the same way:
let help = ben.recovery().help("Anna Smith/Acme")?;

// Anna:
let help = [Help { text: text_of_ben, password: password_of_ben }, Help { text: text_of_cleo, password: password_of_cleo }];
let back = Tenant::recover(&directory, &password, "Anna's new phone", &help, None)?;
```

```dart
// Ben, and Cleo the same way:
final help = await ben.recovery.help('Anna Smith/Acme');

// Anna:
final back = await Tenant.recover(directory, password: password, device: "Anna's new phone", help: [
  Help(text: textOfBen, password: passwordOfBen),
  Help(text: textOfCleo, password: passwordOfCleo),
]);
```

```ts
// Ben, and Cleo the same way:
const help = await ben.recovery.help('Anna Smith/Acme');

// Anna:
const back = await Tenant.recover(directory, {
  password,
  device: "Anna's new phone",
  help: [{ text: textOfBen, password: passwordOfBen }, { text: textOfCleo, password: passwordOfCleo }],
});
```

She has all her data again, and what the two gave her is worthless from then on. If `recover` returns nothing, the server wants to be left
alone for a moment: call it again with the same values, a minute later.

**A sheet of paper** with a password that only the person knows. `recovery.createSheet` takes the password and returns the text to print, and
`Tenant.recover` takes it as the only `help`. It works more than once, and a new sheet makes the earlier one worthless.

`recovery.protection()` says what a person has of all this, which is a good reason to remind them: `isProtected` is false as long as losing
this device would lose everything. **An administrator needs a second sheet**: the administrator's key is not part of this one. That is what
`adminKey.share` is for.

### Without a link, or with the administrator's help

The text of `requestToJoin` works for other people too: the administrator reads it with `readRequest` and decides about it as in step 3
above, and the device enters with the address of the server. If a request names the administrator's own person, `isOwnName` is true, and
`addOwnDevice` is the better answer.

```swift
// Ben: makes his keys. The text has only public keys in it, and goes to Anna.
let text = try await Tenant.requestToJoin(at: directory, name: "Ben Miller/Acme", password: password, device: "Ben's iPhone")

// Anna, who founded the tenant:
let request = try await team.readRequest(text)
if userConfirmed(request.device, request.code) { try await team.decideRequest(request, accept: true) }

// Ben, once she did:
let bens = try await Tenant.enter(at: directory, password: password, server: "https://db.example.com")
```

```kotlin
// Ben: makes his keys. The text has only public keys in it, and goes to Anna.
val text = Tenant.requestToJoin(directory, "Ben Miller/Acme", password, "Ben's phone")

// Anna, who founded the tenant:
val request = team.readRequest(text)
if (userConfirmed(request.device, request.code)) team.decideRequest(request, accept = true)

// Ben, once she did:
val bens = Tenant.enter(directory, password, "https://db.example.com")
```

```rust
// Ben: makes his keys. The text has only public keys in it, and goes to Anna.
let text = Tenant::request_to_join(&directory, "Ben Miller/Acme", &password, "Ben's phone")?;

// Anna, who founded the tenant:
let request = team.read_request(&text)?;
if user_confirmed(&request.device, &request.code) {
    team.decide_request(&request, true)?;
}

// Ben, once she did:
let bens = Tenant::enter(&directory, &password, Some("https://db.example.com"))?;
```

```dart
// Ben: makes his keys. The text has only public keys in it, and goes to Anna.
final text = await Tenant.requestToJoin(directory, name: 'Ben Miller/Acme', password: password, device: "Ben's phone");

// Anna, who founded the tenant:
final request = await team.readRequest(text);
if (await userConfirmed(request.device, request.code)) await team.decideRequest(request, accept: true);

// Ben, once she did:
final bens = await Tenant.enter(directory, password: password, server: 'https://db.example.com');
```

```ts
// Ben: makes his keys. The text has only public keys in it, and goes to Anna.
const text = await Tenant.requestToJoin(directory, { name: 'Ben Miller/Acme', password, device: "Ben's phone" });

// Anna, who founded the tenant:
const request = await team.readRequest(text);
if (await userConfirmed(request.device, request.code)) await team.decideRequest(request, true);

// Ben, once she did:
const bens = await Tenant.enter(directory, { password, server: 'https://db.example.com' });
```

An administrator can let a second device of Anna in like this, or by a link that she follows under the same name. But nobody other than
Anna can give it her personal key, not even the administrator. So one of her other devices has to approve it.

```swift
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if try await !tablet.isApproved() { show(tablet.deviceCode) }

// On the phone:
try await phone.sync()
for device in try await phone.waitingDevices() where userConfirmed(device.label, device.code) {
    try await phone.decideDevice(device, approve: true)
}
try await phone.sync()   // and then on the tablet
```

```kotlin
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if (!tablet.isApproved()) show(tablet.deviceCode)

// On the phone:
phone.sync()
for (device in phone.waitingDevices()) if (userConfirmed(device.label, device.code)) phone.decideDevice(device, approve = true)
phone.sync()   // and then on the tablet
```

```rust
// On the tablet, after `enter`: what was encrypted for Anna cannot be read yet.
if !tablet.is_approved()? {
    show(&tablet.device_code());
}

// On the phone:
phone.sync(&[])?;
for device in phone.waiting_devices()? {
    if user_confirmed(&device.label, &device.code) {
        phone.decide_device(&device, true)?;
    }
}
phone.sync(&[])?;                                                       // and then on the tablet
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

### Groups, rights, and people who leave

`administration` has who is in the tenant and what they may do. Everybody in it can read that, only an administrator can change it. As with
all other changes, others get it with the next `sync` on both sides, so it also works without a connection.

A new tenant has no limits: everybody may do everything. With `setAccess` you say what people may do where no rule says otherwise, and only
from then on rules count. In this example everybody can read and write notes, but only editors, and whoever wrote a note, can change it:

```swift
let administration = team.administration
try await administration.addToGroup("Editors", ["Ben Miller/Acme"])
try await administration.setAccess(Access(change: false, delete: false))
try await administration.setRule(AccessRule(.change, in: "notes", groups: ["Editors"], author: true))
try await team.sync()

// On every device: is the button there?
if try await team["notes"].can(.change, note.id) { showEditButton() }
```

```kotlin
val administration = team.administration
administration.addToGroup("Editors", listOf("Ben Miller/Acme"))
administration.setAccess(Access(change = false, delete = false))
administration.setRule(AccessRule(AccessOperation.CHANGE, "notes", groups = listOf("Editors"), author = true))
team.sync()

// On every device: is the button there?
if (team["notes"].can(AccessOperation.CHANGE, note.id)) showEditButton()
```

```rust
let administration = team.administration();
administration.add_to_group("Editors", &["Ben Miller/Acme"])?;
administration.set_access(&Access { change: false, delete: false, ..Access::ALL }, None)?;
administration.set_rule(&AccessRule {
    groups: vec!["Editors".into()],
    author: true,
    ..AccessRule::allow(AccessOperation::Change, "notes")
})?;
team.sync(&[])?;

// On every device: is the button there?
if team.database("notes").can(AccessOperation::Change, Some(&note.id), None::<&Object>)? {
    show_edit_button();
}
```

```dart
final administration = team.administration;
await administration.addToGroup('Editors', ['Ben Miller/Acme']);
await administration.setAccess(const Access(change: false, delete: false));
await administration.setRule(const AccessRule(AccessOperation.change, database: 'notes', groups: ['Editors'], author: true));
await team.sync();

// On every device: is the button there?
if (await team['notes'].can(AccessOperation.change, id: note.id)) showEditButton();
```

```ts
const { administration } = team;
await administration.addToGroup('Editors', ['Ben Miller/Acme']);
await administration.setAccess({ create: true, change: false, delete: false, undelete: true, read: true, readOthers: true });
await administration.setRule({ operation: 'change', database: 'notes', allow: true, groups: ['Editors'], author: true });
await team.sync();

// On every device: is the button there?
if (await team.database('notes').can('change', { id: note.id })) showEditButton();
```

- A rule can name people, groups, everybody, administrators and the author of a document. `*/Acme` means all whose name ends like that. Groups
  can have other groups as members.
- If a rule that allows and one that forbids both fit, the one that forbids wins.
- `setAccess` for one database replaces what counts for all others. `clearAccess` takes that back, and without a database it ends all limits.
- With `readOthers: false` people only see the documents that they created. The server does not give out the others then.
- With `conditions` a rule is only about some documents, such as `{ "key": "status", "op": "equals", "value": "open" }`. The server cannot read
  documents, so it lets such a change pass, and the devices of the others ignore it if the rule does not allow it.

When somebody leaves, or a device is lost:

```swift
try await administration.removeMember("Ben Miller/Acme", wipe: true)   // or only one: device: member.devices[0]
try await team.sync()
```

```kotlin
administration.removeMember("Ben Miller/Acme", wipe = true)   // or only one: device = member.devices[0]
team.sync()
```

```rust
administration.remove_member("Ben Miller/Acme", None, true)?;           // or only one: Some(&member.devices[0].id)
team.sync(&[])?;
```

```dart
await administration.removeMember('Ben Miller/Acme', wipe: true); // or only one: device: member.devices[0]
await team.sync();
```

```ts
await administration.removeMember('Ben Miller/Acme', { wipe: true }); // or only one: device: member.devices[0]
await team.sync();
```

From then on the device gets nothing any more, and nothing new from it counts. What Ben wrote before stays. With `wipe` the device deletes the
tenant when it connects next, and its `sync` fails with a message that says so. A device that never connects again keeps what it has.
`members()` shows both for each device, also for those that people took back themselves, and `cancelWipe` changes your mind.

### Several administrators

Whoever founded the tenant can make other people administrators, each at one device with a key of its own. They can do all that the founder
can, but not make others administrators or decide which servers are trusted. Ben asks, and Anna gives it to him:

```swift
let request = try await ben.administration.requestToBeAdmin(device: "Ben's Mac", password: password)

let asked = try await anna.administration.readAdminRequest(request)      // asked.code: the same as on Ben's screen?
try await anna.administration.addAdmin(request)
try await anna.sync()                                                    // and then Ben

if let admin = try await anna.administration.admins().first {
    try await anna.administration.endAdmin(admin, date: lastDay)         // without a date: at once
}
```

```kotlin
val request = ben.administration.requestToBeAdmin("Ben's laptop", password)

val asked = anna.administration.readAdminRequest(request)                // asked.code: the same as on Ben's screen?
anna.administration.addAdmin(request)
anna.sync()                                                              // and then Ben

val admin = anna.administration.admins().first()
anna.administration.endAdmin(admin, lastDay)                             // without a date: at once
```

```rust
let request = ben.administration().request_to_be_admin("Ben's laptop", &password)?;

let asked = anna.administration().read_admin_request(&request)?;         // asked.code: the same as on Ben's screen?
anna.administration().add_admin(&request, None)?;
anna.sync(&[])?;                                                        // and then Ben

if let Some(admin) = anna.administration().admins()?.first() {
    anna.administration().end_admin(admin, Some(last_day))?;             // None: at once
}
```

```dart
final request = await ben.administration.requestToBeAdmin(device: "Ben's laptop", password: password);

final asked = await anna.administration.readAdminRequest(request); // asked.code: the same as on Ben's screen?
await anna.administration.addAdmin(request);
await anna.sync(); // and then Ben

final admin = (await anna.administration.admins()).first;
await anna.administration.endAdmin(admin, date: lastDay); // without a date: at once
```

```ts
const request = await ben.administration.requestToBeAdmin({ device: "Ben's laptop", password });

const asked = await anna.administration.readAdminRequest(request); // asked.code: the same as on Ben's screen?
await anna.administration.addAdmin(request);
await anna.sync(); // and then Ben

const [admin] = await anna.administration.admins();
if (admin) await anna.administration.endAdmin(admin, lastDay); // without a date: at once
```

What somebody did as administrator stays when their time is over. `resumeAdmin` gives it back. This is not
[the same key at several devices](#an-administrator-with-more-than-one-device), which is for the founder alone.

### What administrators can do besides

| I want to … | Swift | Kotlin | Dart | TypeScript | Rust |
|---|---|---|---|---|---|
| erase documents everywhere | `purge("notes", documents: ids)` | `purge("notes", ids)` | `purge('notes', ids)` | `purge('notes', ids)` | `purge("notes", &ids, None)` |
| allow only some databases | `setAllowedDatabases(["notes"])` | `setAllowedDatabases(listOf("notes"))` | `setAllowedDatabases(['notes'])` | `setAllowedDatabases(['notes'])` | `set_allowed_databases(Some(&["notes"]))` |
| trust another server | `trustServer(url)` | `trustServer(url)` | `trustServer(url)` | `trustServer(url)` | `trust_server(url)` |

- **`purge` is for good.** `delete` leaves the history, so that `undelete` works. `purge` erases documents with their history and files, here
  at once, and on the server and all other devices with their next sync. Nothing brings them back. `purges` has what was erased.
- **Allowed databases.** Without a list, everybody can start a database by writing to it. With one, everybody, also administrators, can only
  open and sync those.
- **Trusted servers** are those whose word counts for when something was written, see
  [`confirmed`](#as-it-was-and-at-the-same-time). `publish` adds the server of the tenant.

### Apps, databases and services for people

`provisioning` has what administrators decide for the programs of the others. MindooDB Haven follows it, and your program can, too. Here all
in the group Sales get a database without looking for it:

```swift
let sales = Audience(groups: ["Sales"])
try await team.provisioning.publishSyncSetup(SyncSetup(id: "sales", databases: ["customers"], audience: sales))

// At the start, on every device:
let mine = try await team.provisioning.myDatabases()
try await team.sync(mine.map(\.database))
```

```kotlin
val sales = Audience(groups = listOf("Sales"))
team.provisioning.publishSyncSetup(SyncSetup("sales", databases = listOf("customers"), audience = sales))

// At the start, on every device:
val mine = team.provisioning.myDatabases()
team.sync(*mine.map { it.database }.toTypedArray())
```

```rust
let sales = Audience { groups: vec!["Sales".into()], ..Audience::default() };
let setup = SyncSetup { databases: vec!["customers".into()], audience: sales, ..SyncSetup::new("sales") };
team.provisioning().publish_sync_setup(&setup)?;

// At the start, on every device:
let mine = team.provisioning().my_databases()?;
team.sync(&mine.iter().map(|d| d.database.as_str()).collect::<Vec<_>>())?;
```

```dart
const sales = Audience(groups: ['Sales']);
await team.provisioning.publishSyncSetup(const SyncSetup('sales', databases: ['customers'], audience: sales));

// At the start, on every device:
final mine = await team.provisioning.myDatabases();
await team.sync([for (final d in mine) d.database]);
```

```ts
const sales = { groups: ['Sales'] };
await team.provisioning.publishSyncSetup({ id: 'sales', databases: ['customers'], audience: sales });

// At the start, on every device:
const mine = await team.provisioning.myDatabases();
await team.sync(mine.map((d) => d.database));
```

`publishApp` and `myApps` do the same for apps, `setService` and `service` for language models, calls and event pages. No server enforces
any of this: use [rights](#groups-rights-and-people-who-leave) for what people must not see or do.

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

```rust
let result = team.sync_with_progress(&["shopping"], |progress| show_progress(progress.fraction))?;

// As long as `news` exists. The closure runs on a thread of its own, where it may wait.
let own = team.clone();
let news = team.on_server_change(move || {
    if let Err(e) = own.sync(&[]) {
        eprintln!("{e}");
    }
})?;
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
<!-- for kotlin,jvm -->
To stop it, cancel the coroutine.
<!-- end -->
<!-- for dart,react-native,web,node -->
To stop it, call `team.cancelSync()`.
<!-- end -->
<!-- for rust -->
To stop it, call `team.cancelSync()` on another thread, or in the closure for the progress.
<!-- end -->
If the connection breaks or the app is closed, nothing is lost: the next sync goes on from there.

- **Changes stay on the device until you call `sync`.** MindooDB does not do that by itself.
<!-- for web -->
- **Nothing is fetched while no page is open.** Browsers would have to let a service worker read the files of the tenant, and they do not.
<!-- end -->
- **Name a database on a new device.** `sync` without names takes the databases that this device has already.
- **Before `publish` there is no server:** `server` returns nothing, `sync` fails, and listening to the server ends with an error. So begin to
  listen when the tenant is on a server. `publish` also sends the documents that are there already.
- **`refused`** in the result says how many changes the server did not take, because the person may not make them.

<!-- for swift,kotlin,jvm,dart,react-native,node,rust -->
### While the app is closed

<!-- for swift,kotlin,dart,react-native -->
The system can start an app for a moment, so that what is new is there before anybody looks. But then there is nobody to enter the
password, or to hold a finger on the sensor. For this there is a key that only fetches. Keep it where the system keeps secrets, in a
place that can be read after the phone was unlocked once.
<!-- end -->
<!-- for jvm,node,rust -->
A task of the system can get what is new before anybody starts the program. But then there is nobody to enter the password. For this
there is a key that only fetches. Keep it where the system keeps secrets.
<!-- end -->
Whoever finds it sees which documents there are and when they change, but
can neither read nor write them, and after 30 days it is worth nothing.

```swift
// After each `open`, so that it is good for another 30 days.
let key = try await team.fetchKey(old: savedKey)
save(key)

// Later, in a BGAppRefreshTask, without the password:
let new = try await Tenant.fetchInBackground(at: directory, key: key, atMost: .seconds(25))
print(new.databases.map(\.name), new.complete)
```

```kotlin
// After each `open`, so that it is good for another 30 days.
val key = team.fetchKey(old = savedKey)
save(key)

// Later, without the password:
val new = Tenant.fetchInBackground(directory, key, atMost = 9.minutes)
println("${new.databases.map { it.name }} ${new.complete}")
```

```rust
// After each `open`, so that it is good for another 30 days.
let key = team.fetch_key(saved_key.as_deref())?;
save_key(&key);

// Later, without the password:
let options = FetchOptions { at_most: Some(Duration::from_secs(25)), ..Default::default() };
let new = Tenant::fetch_in_background(&directory, &key, &options)?;
println!("{} {}", new.databases.len(), new.complete);
```

```dart
// After each `open`, so that it is good for another 30 days.
final key = await team.fetchKey(old: savedKey);
await save(key);

// Later, without the password:
final news = await Tenant.fetchInBackground(directory, key: key, atMost: const Duration(seconds: 25));
print('${news.databases.map((d) => d.name)} ${news.complete}');
```

```ts
// After each `open`, so that it is good for another 30 days.
const key = await team.fetchKey(savedKey);
await save(key);

// Later, without the password:
const news = await Tenant.fetchInBackground(directory, { key, seconds: 25 });
console.log(news.databases.map((d) => d.name), news.complete);
```

- **What arrives stays encrypted** beside the tenant. The next `open` takes it in, also without a network, and so does `sync`.
- **Nothing is sent.** What was changed on this device waits for the next `sync`.
- **Only a tenant that was synced before** has something to go on from: it fetches the databases that are on this device.
- **It may end at any time.** Then `complete` is false, and the next one goes on from there. Documents come before files. Without
  `files` only documents come, for example to save mobile data.
- **The kind `notMember`** means that the key is too old, or that this device was removed. Delete the key, and wait until somebody opens the app.
- **`stopFetching`** deletes what was fetched and not taken in yet. Delete the key as well.
- **The server has to know such keys.** An older one refuses them, and `sync` works as before.

<!-- for swift -->
iOS decides when it starts an app: often for one that is used every day, rarely for others, and never for one that was swiped away.
It takes `BGTaskSchedulerPermittedIdentifiers` and the background mode `fetch` in Info.plist, and in SwiftUI
`.backgroundTask(.appRefresh(…))`. Open the tenant only when the scene becomes active, for iOS also starts the app without showing it.
In the keychain, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` is right for this key.
<!-- end -->
<!-- for kotlin -->
On Android use WorkManager: a `CoroutineWorker` with a periodic request, every 15 minutes at most, which needs a network. Encrypt the
key with one from the Android Keystore that asks for no finger.
<!-- end -->
<!-- for dart -->
Starting the app at times is the task of a package such as `workmanager`, whose callback can call this directly. `flutter_secure_storage` can keep the key, on iOS with `KeychainAccessibility.first_unlock_this_device`.
<!-- end -->
<!-- for react-native -->
Starting the app at times is the task of a package such as `expo-background-task` or `react-native-background-fetch`.
`react-native-keychain` can keep the key, on iOS with `ACCESSIBLE.AFTER_FIRST_UNLOCK_THIS_DEVICE_ONLY`.
<!-- end -->
<!-- end -->

### When something goes wrong

Everything that fails has a text for people and a **kind** for your program: ask for the password again, wait, or say that there is no
connection. Do not compare the text; it can change.

```swift
do {
    try await team.sync()
} catch {
    switch ErrorKind(error) {
    case .network, .server: offline = true                           // try again later
    case .rateLimited: wait = (error as? MindooError)?.retryAfter    // if the server said how long
    case .notMember, .revoked: showNoAccess()
    default: show(error.localizedDescription)
    }
}
```

```kotlin
try {
    team.sync()
} catch (e: MindooException) {
    when (e.kind) {
        ErrorKind.Network, ErrorKind.Server -> offline = true        // try again later
        ErrorKind.RateLimited -> wait = e.retryAfter                 // if the server said how long
        ErrorKind.NotMember, ErrorKind.Revoked -> showNoAccess()
        else -> show(e.message)
    }
}
```

```rust
use mindoodb::ErrorKind;

let (mut offline, mut wait) = (false, None);
if let Err(e) = team.sync(&[]) {
    match e.kind() {
        ErrorKind::Network | ErrorKind::Server => offline = true, // try again later
        ErrorKind::RateLimited => wait = e.retry_after(),         // if the server said how long
        ErrorKind::NotMember | ErrorKind::Revoked => show_no_access(),
        _ => eprintln!("{e}"),
    }
}
```

```dart
try {
  await team.sync();
} on MindooException catch (e) {
  switch (e.kind) {
    case ErrorKind.network || ErrorKind.server: offline = true;      // try again later
    case ErrorKind.rateLimited: wait = e.retryAfter;                 // if the server said how long
    case ErrorKind.notMember || ErrorKind.revoked: showNoAccess();
    default: show('$e');
  }
}
```

```ts
try {
  await team.sync();
} catch (e) {
  switch (errorKind(e)) {
    case 'network': case 'server': offline = true; break;            // try again later
    case 'rateLimited': wait = (e as MindooError).retryAfter; break; // seconds, if the server said how long
    case 'notMember': case 'revoked': showNoAccess(); break;
    default: show(String(e));
  }
}
```

| Kind | What happened | What a program can do |
|---|---|---|
| `wrongPassword` | It does not open this tenant, the administrator's key or the sheet. | Ask again. |
| `noServer` | No server is set or named. | `publish` first, or go on without. |
| `network` | The server or the other device cannot be reached, or the connection broke. | Try again later. |
| `server` | The server failed or answered something unexpected. | Try again later. |
| `rateLimited` | The server wants to be left alone for a while. | Wait, as long as it says. |
| `accessDenied` | The rules of the tenant do not allow it. | Say so. |
| `notMember` | The server does not know this device, or not any more. | Treat it like `revoked`. |
| `revoked` | An administrator took the access away. | Say so, and offer to delete the tenant here. |
| `wiped` | An administrator had the tenant deleted from this device. | Go back to the start. |
| `onlyHere` | Deleting would lose changes that are only on this device. | Sync first, or ask. |
| `notFound`, `deleted` | There is no such document, or not any more. | Leave the page. |
| `notHereYet` | Something it needs has not been synced yet. | Sync, then try again. |
| `tooLarge` | Too large for this device or for the server. | Say so. |
| `updateNeeded` | A newer version of the app wrote the data. | Ask for an update. |
| `damaged`, `storage` | A file is damaged, or cannot be read or written: the disk may be full. | Say so. |
| `linkRefused` | An invitation or a link is not good any more, or the PIN is wrong. | Ask for the PIN again, or for a new link. |
| `recoveryRefused` | Coming back does not work with what is there. | Show the text. |
| `invalid` | The call is wrong, such as a query or a formula. | Correct your program. |
| `bug` | A mistake in MindooDB. The text names the place. | Please report it. |
| `other` | Anything else. | Show the text. |

<!-- for kotlin,jvm,rust -->
In code these names begin with a capital letter: `ErrorKind.WrongPassword`.
<!-- end -->
- **There may be more kinds in later versions**, so always have a branch for the rest.
- **A wrong PIN** of a guest's link says how many more may be wrong, and whether the link is locked now: `attemptsLeft`, `isLocked`.
<!-- for swift -->
- `ErrorKind(error)` takes any error: what does not come from MindooDB is `.other`. A task that was cancelled throws `CancellationError`, as
  everywhere in Swift.
<!-- end -->
<!-- for kotlin,jvm -->
- `ErrorKind.of(e)` takes any exception: what does not come from MindooDB is `Other`. A mistake in MindooDB is no `MindooException`, but has
  the kind `Bug` there. A coroutine that was cancelled throws `CancellationException`, as everywhere in Kotlin.
<!-- end -->
<!-- for dart -->
- `ErrorKind.of(e)` takes anything that was thrown: what does not come from MindooDB is `other`. A mistake in MindooDB is no
  `MindooException`, but has the kind `bug` there.
<!-- end -->
<!-- for react-native,web,node -->
- `errorKind(e)` takes anything that was thrown: what does not come from MindooDB is `other`.
<!-- end -->

<!-- for swift,kotlin,jvm,dart,react-native,rust,node -->
### Without a server, from device to device

Devices of a tenant can also sync with each other: in the same Wi-Fi without any internet, and over the internet by a direct
connection. A browser can only do the second. Nobody has to type an address. The devices have to know each other from one earlier sync with the server; after that they
do not need it any more.

```swift
try await team.startDirect(label: "Anna's iPhone")     // .network: only in the same network
for device in try await team.devices() where device.isNearby {
    try await team.syncWith(device, "shopping")
}
```

```kotlin
team.startDirect("Anna's phone")
for (device in team.devices().filter { it.isNearby }) team.syncWith(device, "shopping")
```

```rust
team.start_direct("Anna's laptop", Reach::Everywhere)?;
for device in team.devices()?.iter().filter(|d| d.is_nearby) {
    team.sync_with(device, &["shopping"], |_| ())?;
}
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
<!-- for jvm,rust,node -->
The firewall of the computer may ask whether the program may accept connections.
<!-- end -->

<!-- for swift,dart,react-native -->
- **iOS** asks the user for access to the local network. Put `_mindoodb._udp` below `NSBonjourServices` into the Info.plist, and the
  reason into `NSLocalNetworkUsageDescription`.
<!-- end -->
<!-- for kotlin,dart,react-native -->
- **Android** needs nothing up to API level 36. An app for level 37 has to
  [ask for `ACCESS_LOCAL_NETWORK`](https://developer.android.com/privacy-and-security/local-network-permission).
<!-- end -->
<!-- end -->
<!-- for web -->
### Without a server, from device to device

A page can also sync with other devices of the tenant over the internet: browsers, phones and computers. Nobody has to type an address. The
devices have to know each other from one earlier sync with the server; after that they do not need it any more.

```ts
await team.startDirect({ label: "Anna's laptop" });
for (const device of await team.devices()) await team.syncWith(device, ['shopping']);
```

The rules of the tenant hold here too: a device only hands out what the other person may read, and only takes what they may write.
Everything goes through a relay, because browsers cannot reach each other without one: by default through those of n0. They see who talks to
whom, but no content. Those of n0 are for trying things out: they limit each connection, to about 50 KB per second when we measured it. Run your own for real use.
After `useRelay('https://relay.example.com')` it is your own; all devices have to use the same one. The other device
must have the page or the app open. Devices in the same network do not find a browser there.
<!-- end -->

### Messages that nobody keeps

"Anna is typing", who looks at which document, where somebody's cursor is: this matters now and not in a minute. As a document it would stay
in the history for good. So every database has a channel for it. The server passes a message on to whoever listens right now, encrypted like
the documents, and no device keeps it.

```swift
let live = team["chat"].live()
try await live.send("typing", ["room": "lobby"])

for try await message in live.messages where message.kind == "typing" {
    print("\(message.from) is typing in \(message.data["room"]?.string ?? "")")
}
```

```kotlin
val live = team["chat"].live()
live.send("typing", mapOf("room" to "lobby"))

live.messages.filter { it.kind == "typing" }.collect { message ->
    println("${message.from} is typing: ${message.data}")
}
```

```rust
let live = team.database("chat").live();
live.send("typing", json!({ "room": "lobby" }))?;

// As long as `listening` exists. The closure runs on a thread of its own.
let listening = live.on_message(|message| {
    if message.kind == "typing" {
        println!("{} is typing in {}", message.from, message.data["room"]);
    }
})?;
```

```dart
final live = team['chat'].live();
await live.send('typing', {'room': 'lobby'});

final listening = live.messages.where((m) => m.kind == 'typing').listen((message) {
  print('${message.from} is typing in ${message.data['room']}');
});
```

```ts
const live = team.database('chat').live();
await live.send('typing', { room: 'lobby' });

const stop = live.onMessage(({ from, kind, data }) => {
  if (kind === 'typing') console.log(`${from} is typing in ${data.room}`);
});
```

- **`kind` is a word of yours**, up to 64 characters. `data` is anything that JSON can have, up to about 8000 bytes, or nothing.
- **`from` can be trusted.** The device of the sender signs each message, and those that do not fit are left out.
- **Only who is there gets it.** Nothing is sent again after the connection broke, and a message that is older than a minute is dropped. What must
  arrive belongs in a document. If somebody just came, let the others say again what they need to know.
- **It goes to all who use the database**, also to other devices of the same person, but not back to the app that sent it.
- **Send seldom.** The server takes 40 messages in ten seconds from each device, and `send` fails after that, as it does without a connection. For "is typing"
  every three seconds is enough: the others hide it when nothing came for five.
- **It needs the server.** Devices that are connected directly do not pass on these messages.
<!-- for swift,kotlin,jvm,dart,react-native,web,node -->
- **For some people only,** name [a key](#a-key-for-a-group-of-documents) in `live`, or [a chat](#the-members-of-a-chat). Whoever listens without it hears nothing of these messages.
<!-- end -->
<!-- for rust -->
- **For some people only,** name [a key](#a-key-for-a-group-of-documents) by `with_key`, or [a chat](#the-members-of-a-chat) by `among_readers_of`. Whoever listens without it hears
  nothing of these messages.
<!-- end -->
<!-- for web -->
- **Tabs of one browser are one app.** They share a connection to the data, so a tab does not hear what another one sent.
<!-- end -->

## What else is in it

| I want to … | Swift | Kotlin | Dart | TypeScript | Rust |
|---|---|---|---|---|---|
| read one document | `document(id, as: Item.self)` | `document<Item>(id)` | `document(id)` | `document(id)` | `document::<Item>(id)` |
| delete one, and get it back | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` | `delete(id)`, `undelete(id)` |
| count, add up, find the smallest | `aggregate(query)` | `aggregate(query)` | `aggregate(query)` | `aggregate(query)` | `aggregate(query)` |

And in the sections below: [find words](#words), [find what means the same](#near-in-meaning), [find places](#near-on-the-map),
[categories with totals](#categories-and-totals), also
[across tenants](#across-tenants), [join documents](#documents-that-belong-together),
[the history of a document](#history), [try out changes](#drafts),
[documents only for some people](#only-for-some-people), [links for guests](#links-for-guests),
[copies](#copies-and-documents-in-a-file),
[earlier states and conflicts](#as-it-was-and-at-the-same-time), [attach files](#files-that-travel-with-your-documents),
[where the data is, and in which format](#your-data-on-the-device), [another password](#the-password).

### Write, read, change, delete

A database is there as soon as something is written to it. `update` sets the fields it names and leaves the others alone. Something inside
of an object, a list or a text is better changed with [`edit`](#values-that-merge). `document` returns the fields themselves, while the rows
of a query have an `id` and the `fields`. `changeAll` changes many documents in one go. It writes them in parts of up to 200, in the given
order; if one fails, nothing of its part is written. It returns which documents it changed, and which it skipped because they are missing,
deleted or not readable here. `undeleteAll` brings many deleted documents back in the same way; there it skips what is not deleted.

```swift
let notes = team["notes"]
let id = try await notes.create(["title": "Milk", "done": false])

let note = try await notes.document(id)            // nil if there is no such document
print(note?["title"]?.string ?? "")

try await notes.update(id, ["done": true])
try await notes.changeAll([(id, ["set": ["done": false]])])    // many at once, much faster
try await notes.delete(id)
try await notes.undelete(id)                       // it was only marked as deleted
try await notes.undeleteAll([id])                 // many at once
```

```kotlin
val notes = team["notes"]
val id = notes.create(fieldsOf("title" to "Milk", "done" to false))

val note = notes.document<JsonObject>(id)          // null if there is no such document
println(note?.get("title"))

notes.update(id, fieldsOf("done" to true))
notes.changeAll(listOf(id to fieldsOf("set" to mapOf("done" to false))))  // many at once, much faster
notes.delete(id)
notes.undelete(id)                                 // it was only marked as deleted
notes.undeleteAll(listOf(id))                     // many at once
```

```rust
let notes = team.database("notes");
let id = notes.create(&json!({ "title": "Milk", "done": false }))?;

let note = notes.document::<Object>(&id)?;                              // None if there is no such document
println!("{:?}", note.and_then(|n| n.get("title").cloned()));

notes.update(&id, &json!({ "done": true }))?;
notes.change_all(&[(&id, json!({ "set": { "done": false } }))])?;        // many at once, much faster
notes.delete(&id)?;
notes.undelete(&id)?;                                                   // it was only marked as deleted
notes.undelete_all(&[&id])?;                                            // many at once
```

```dart
final notes = team['notes'];
final id = await notes.create({'title': 'Milk', 'done': false});

final note = await notes.document(id); // null if there is no such document
print(note?['title']);

await notes.update(id, {'done': true});
await notes.changeAll([(id, {'set': {'done': false}})]); // many at once, much faster
await notes.delete(id);
await notes.undelete(id); // it was only marked as deleted
await notes.undeleteAll([id]); // many at once
```

```ts
const notes = team.database('notes');
const id = await notes.create({ title: 'Milk', done: false });

const note = await notes.document(id); // undefined if there is no such document
console.log(note?.title);

await notes.update(id, { done: true });
await notes.changeAll([{ id, update: { set: { done: false } } }]); // many at once, much faster
await notes.delete(id);
await notes.undelete(id); // it was only marked as deleted
await notes.undeleteAll([id]); // many at once
```

### Which documents

```swift
let films = try await db.query(where: .field("likes") > 10 && .field("title").contains("sea"),
                               sortBy: [.descending("likes"), "title"], limit: 20, as: Film.self)
```

```kotlin
val films = db.query<Film>((field("likes") gt 10) and (field("title") contains "sea"), listOf(Sort.descending("likes")), limit = 20)
```

```rust
let query = Query::from(field("likes").gt(10) & field("title").contains("sea")).sort(Sort::descending("likes")).limit(20);
let films = db.query::<Film>(&query)?;
let all = db.query::<Film>(())?;                                        // `()` is no condition, a filter alone is fine too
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

```rust
db.enable_queries(&["address.city"], &[&["state", "date"]])?;
```

```dart
await db.enableQueries(['address.city'], [['state', 'date']]);
```

```ts
await db.enableQueries(['address.city'], { indexes: [['state', 'date']] });
```

Whatever else [the queries of MindooDB](https://github.com/klehmann/MindooDB/blob/main/docs/adhoc-queries.md) can do, `query` takes as JSON.

#### Several kinds in one database

Many apps keep all kinds of documents in one database and have a field that says which kind it is. If the id says it as well, a query for
one kind does not look at the others at all:

```swift
let id = try await db.create(["name": "Ada"], idPrefix: "person")       // person_01J…
let people = try await db.query(where: .field("country") == "DE", idPrefix: "person")
```

```kotlin
val id = db.create(fieldsOf("name" to "Ada"), idPrefix = "person")         // person_01J…
val people = db.query<JsonObject>(field("country") eq "DE", idPrefix = "person")
```

```rust
let person = Creating { id_prefix: Some("person"), ..Default::default() };
let id = db.create_with(&json!({ "name": "Ada" }), &person)?;           // person_01J…
let people = db.query::<Object>(Query::from(field("country").eq("DE")).id_prefix("person"))?;
```

```dart
final id = await db.create({'name': 'Ada'}, idPrefix: 'person'); // person_01J…
final people = await db.query(where: field('country').eq('DE'), idPrefix: 'person');
```

```ts
const id = await db.create({ name: 'Ada' }, { idPrefix: 'person' }); // person_01J…
const people = await db.query({ filter: eq(field('country'), 'DE'), idPrefix: 'person' });
```

It has small letters and digits, a letter first, and at most ten of them. A document keeps its id, so this is a decision for when it is
created.

### Count and add up

Without a list: how many there are of each kind, with the sum, average, smallest or largest of a field.

```swift
let sales = try await team["orders"].aggregate([
    "groupBy": ["region"],
    "totals": ["revenue": ["op": "sum", "field": "amount"], "average": ["op": "avg", "field": "amount"]],
])
for group in sales["groups"]?.array ?? [] {
    print(group["key"]?[0]?.string ?? "", group["count"]?.number ?? 0, group["totals"]?["revenue"]?.number ?? 0)
}
```

```kotlin
val sales = team["orders"].aggregate(Json.decodeFromString<JsonObject>("""{
    "groupBy": ["region"],
    "totals": { "revenue": { "op": "sum", "field": "amount" }, "average": { "op": "avg", "field": "amount" } }
}"""))
for (group in sales["groups"]!!.jsonArray.map { it.jsonObject }) println("${group["key"]} ${group["count"]} ${group["totals"]}")
```

```rust
let sales = team.database("orders").aggregate(&json!({
    "groupBy": ["region"],
    "totals": { "revenue": { "op": "sum", "field": "amount" }, "average": { "op": "avg", "field": "amount" } },
}))?;
for group in sales["groups"].as_array().into_iter().flatten() {
    println!("{} {} {}", group["key"], group["count"], group["totals"]);
}
```

```dart
final sales = await team['orders'].aggregate({
  'groupBy': ['region'],
  'totals': {
    'revenue': {'op': 'sum', 'field': 'amount'},
    'average': {'op': 'avg', 'field': 'amount'},
  },
});
for (final group in sales['groups'] as List) {
  print('${group['key']} ${group['count']} ${group['totals']['revenue']}');
}
```

```ts
const { groups } = await team.database('orders').aggregate({
  groupBy: ['region'],
  totals: { revenue: { op: 'sum', field: 'amount' }, average: { op: 'avg', field: 'amount' } },
});
for (const { key, count, totals } of groups) console.log(key[0], count, totals.revenue);
```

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

```rust
db.enable_search(&["title", "text"])?;
let hits = db.search("invoice", 50)?;                                   // ids, the best first
let open = db.query::<Item>(Query::from(field("open").eq(true)).text("invoice").sort(Sort::relevance()))?;
```

```dart
await db.enableSearch(['title', 'text']);
final hits = await db.search('invoice'); // ids, the best first
final open = await db.query(where: field('open').eq(true), sortBy: [Sort.relevance], text: 'invoice');
```

```ts
await db.enableSearch(['title', 'text']);
const hits = await db.search('invoice'); // ids, the best first
const open = await db.query({ filter: eq(field('open'), true), text: 'invoice', sortBy: [{ special: 'textScore' }] });
```

#### Words in files

A PDF or a scan can be found by its words, too. MindooDB does not read such files itself: the app does, once for each file, and the words stay
in the index of the device.

```swift
try await db.enableSearch(in: ["title"], files: true)
try await db.readFiles { file in
    guard file.mimeType == "application/pdf" else { return nil }
    return PDFDocument(data: try await db.readFile(file.id, of: file.docId))?.string
}
let hits = try await db.search("invoice")
```

```kotlin
db.enableSearch("title", files = true)
db.readFiles { file ->
    if (file.mimeType == "application/pdf") wordsOfPdf(db.readFile(file.docId, file.id)) else null
}
val hits = db.search("invoice")
```

```rust
db.enable_search_with(&["title"], &[], true)?;
db.read_files(|file| match file.mime_type.as_str() {
    "application/pdf" => words_of_pdf(&db.read_file(&file.doc_id, &file.id)?).map(Some),
    _ => Ok(None),
})?;
let hits = db.search("invoice", 50)?;
```

```dart
await db.enableSearch(['title'], files: true);
await db.readFiles((file) async => file.mimeType == 'application/pdf'
    ? wordsOfPdf(await db.readFile(file.docId, file.id))
    : null);
final hits = await db.search('invoice');
```

```ts
await db.enableSearch(['title'], { files: true });
await db.readFiles(async (file) =>
  file.mimeType === 'application/pdf' ? wordsOfPdf(await db.readFile(file.docId, file.id)) : undefined);
const hits = await db.search('invoice');
```

<!-- for kotlin,jvm,dart,react-native,web,rust,node -->
`wordsOfPdf` stands for a library of your choice.

<!-- end -->
Call it before searching or after a sync; without new files it does nothing. If reading a file fails, it comes again the next time.

### Categories and totals

A view sorts documents below categories and adds up: those of one database, of [several](#across-databases-and-after-a-change), or even
of [several tenants](#across-tenants). It shows a page at a time, also of a million documents. `toggled` has the categories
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

```rust
let by_country = json!({ "columns": [
    { "name": "country", "isCategory": true, "sorting": "ascending" },
    { "name": "name", "sorting": "ascending" },
    { "name": "age", "totalMode": "sum" },
] });
let closed = people.view(&by_country, &ViewPage::default())?;           // France, Spain, with totals["age"]
let open = people.view(&by_country, &ViewPage { toggled: [closed.rows[1].entry()].into(), ..Default::default() })?;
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

#### What is in a row

A page has rows in the order of the screen. Each is a category or a document:

| | Category | Document |
|---|---|---|
| `isCategory` | true | false |
| `value` | what it is called; none for documents without one | |
| `values` | its value and the totals, by the name of the column: sums, or averages with `totalMode: average` | the value of each column, by its name |
| `totals` | sums of everything below it, open or not | |
| `isOpen`, `children`, `descendants` | whether it is open, what is directly below it, everything below it | |
| `level` | 0 at the top, for the indent | the same |
| `place` | such as `2.1`: the first below the second | the same |
| `id`, `origin` | for `toggled`, as `entry` | the id of the document and its database |

```swift
let page = try await people.view(byCountry, page: ViewPage(openLevels: 1))
for row in page.rows {
    let indent = String(repeating: "  ", count: row.level)
    if row.isCategory {
        print(indent, row.isOpen ? "v" : ">", row.value?.string ?? "(none)", row.children, row.totals?["age"] ?? 0)
    } else {
        print(indent, row.values["name"]?.string ?? "", row.values["age"]?.number ?? 0)
    }
}
```

```kotlin
val page = people.view(byCountry, ViewPage(openLevels = 1))
for (row in page.rows) {
    val indent = "  ".repeat(row.level)
    if (row.isCategory) {
        println("$indent ${if (row.isOpen) "v" else ">"} ${row.value?.jsonPrimitive?.content ?: "(none)"} ${row.children} ${row.totals["age"]}")
    } else {
        println("$indent ${row.values["name"]?.jsonPrimitive?.content} ${row.values["age"]?.jsonPrimitive?.intOrNull}")
    }
}
```

```rust
let page = people.view(&by_country, &ViewPage { open_levels: 1, ..Default::default() })?;
for row in &page.rows {
    let indent = "  ".repeat(row.level);
    if row.is_category {
        let sign = if row.is_open { "v" } else { ">" };
        println!("{indent} {sign} {} {} {}", row.value.as_str().unwrap_or("(none)"), row.children, row.totals["age"]);
    } else {
        println!("{indent} {} {}", row.values["name"], row.values["age"]);
    }
}
```

```dart
final page = await people.view(byCountry, page: const ViewPage(openLevels: 1));
for (final row in page.rows) {
  final indent = '  ' * row.level;
  if (row.isCategory) {
    print('$indent ${row.isOpen ? 'v' : '>'} ${row.value ?? '(none)'} ${row.children} ${row.totals['age']}');
  } else {
    print('$indent ${row.values['name']} ${row.values['age']}');
  }
}
```

```ts
const page = await people.view(byCountry, { openLevels: 1 });
for (const row of page.rows) {
  const indent = '  '.repeat(row.level);
  if (row.isCategory) console.log(indent, row.isOpen ? 'v' : '>', row.value ?? '(none)', row.children, row.totals.age);
  else console.log(indent, row.values.name, row.values.age);
}
```

A date is a text such as `2026-01-31T00:00:00.000Z`. A field with several values files the document below each of them, so its `id` can
come more than once, while `place` cannot.

#### Open, close, and the next page

Keep the `entry` of each category that somebody opens in a set, and give it as `toggled`. Categories keep theirs when other documents
come and go. `allOpen` turns it around: everything is open but those in the set. `openLevels: 1` opens the first level, whatever is in it.

```swift
var toggled: Set<EntryId> = []
func tap(_ row: ViewRow) { toggled.formSymmetricDifference([row.entry]) }                // opens it, or closes it

let first = try await people.view(byCountry, page: ViewPage(toggled: toggled, count: 100))
if let next = first.next {
    let second = try await people.view(byCountry, page: ViewPage(toggled: toggled, after: next, count: 100))
    print(second.rows.count)
}
```

```kotlin
var toggled = setOf<EntryId>()
fun tap(row: ViewRow) { toggled = if (row.entry in toggled) toggled - row.entry else toggled + row.entry }

val first = people.view(byCountry, ViewPage(toggled = toggled, count = 100))
val second = first.next?.let { people.view(byCountry, ViewPage(toggled = toggled, after = it, count = 100)) }
```

```rust
let mut toggled = HashSet::<EntryId>::new();
let mut tap = |row: &ViewRow| {
    if !toggled.remove(&row.entry()) {
        toggled.insert(row.entry());
    }
};
tap(&row);

let mut page = ViewPage { toggled, count: 100, ..Default::default() };
let first = people.view(&by_country, &page)?;
if first.next.is_some() {
    page.after = first.next;
    let second = people.view(&by_country, &page)?;
}
```

```dart
final toggled = <EntryId>{};
void tap(ViewRow row) => toggled.remove(row.entry) || toggled.add(row.entry); // closes it, or opens it

final first = await people.view(byCountry, page: ViewPage(toggled: toggled, count: 100));
if (first.next != null) {
  final second = await people.view(byCountry, page: ViewPage(toggled: toggled, after: first.next, count: 100));
  print(second.rows.length);
}
```

```ts
let toggled: EntryId[] = [];
const isOpened = (row: ViewRow) => toggled.some((e) => e.id === row.id);
const tap = (row: ViewRow) => (toggled = isOpened(row) ? toggled.filter((e) => e.id !== row.id) : [...toggled, row.entry]);

const first = await people.view(byCountry, { toggled, count: 100 });
const second = first.next && (await people.view(byCountry, { toggled, after: first.next, count: 100 }));
```

A page has at most 1,000 rows. `next` is a place, so rows can move over the edge of a page if something changes between two calls. For a
list on the screen it is easier to observe one page and make its `count` larger as somebody scrolls.

#### Fill a large view in steps

`view` brings the view up to date before it answers. The first time that reads every document, which takes a while in a large database.
`updateView` works for about 50 milliseconds, or as long as you say, and tells how far it is; the next call goes on from there, also after
a restart. So an app can show progress, do other things in between, and stop at any time without losing anything.

```swift
for try await step in people.viewUpdates(byCountry) {                       // until it is complete, or the task is cancelled
    print("\(step.phase): \(step.processed) of \(step.total)")
    let soFar = try await people.view(byCountry, page: ViewPage(asIs: true)).rows   // what is there already
    print(soFar.count)
}
```

```kotlin
people.viewUpdates(byCountry).collect { step ->                             // until it is complete, or nobody collects it
    println("${step.phase}: ${step.processed} of ${step.total}")
    val soFar = people.view(byCountry, ViewPage(asIs = true)).rows          // what is there already
    println(soFar.size)
}
```

```rust
for step in people.view_updates(&by_country) {                          // until it is complete, or you stop asking
    let step = step?;
    println!("{:?}: {} of {}", step.phase, step.processed, step.total);
    let so_far = people.view(&by_country, &ViewPage { as_is: true, ..Default::default() })?.rows; // what is there already
    println!("{}", so_far.len());
}
```

```dart
await for (final step in people.viewUpdates(byCountry)) {
  print('${step.phase.name}: ${step.processed} of ${step.total}'); // until it is complete, or nobody listens
  final soFar = (await people.view(byCountry, page: const ViewPage(asIs: true))).rows; // what is there already
  print(soFar.length);
}
```

```ts
const stop = new AbortController(); // stop.abort() ends it; the next time goes on
await people.fillView(byCountry, {
  signal: stop.signal,
  onProgress: (step) => console.log(`${step.phase}: ${step.processed} of ${step.total}`),
});
const soFar = (await people.view(byCountry, { asIs: true })).rows; // what is there already
```

`phase` is `summary` while it reads the fields of documents, `fulltext` while it reads their words for a view with a search, and `view`
while it makes the rows. `processed` and `total` belong to the phase and its `source`, and go on over all calls until the view is complete.
If documents change meanwhile, `total` grows, and the view is `done` when they are in it, too.

It looks at the clock after every 8 documents, so a call can take a little longer, and each does something, even with no time at all. It
cannot stop while it scores the hits of a search, reads the folders, copies the rows for a draft or writes down what it did. A `view`
without `asIs` completes the view, whatever is left.

#### Find a category, a key, a part

These choose among what is directly below `category`, or at the top: categories by their value, documents by the first sorted column.
Texts compare without case and accents.

```swift
let spain = try await people.view(byCountry, page: ViewPage(category: "Spain"))                    // only what is below Spain
let row = try await people.view(byCountry, page: ViewPage(keys: .exactly("Spain"))).rows.first     // the category, with its totals
let ada = try await people.view(byCountry, page: ViewPage(category: "Spain", keys: .exactly("Ada"))).rows
let a = try await people.view(byCountry, page: ViewPage(category: "Spain", keys: .startingWith("A"))).rows
let part = try await people.view(byCountry, page: ViewPage(allOpen: true, keys: .between("F", "J"))).rows   // nil is an open end
```

```kotlin
val spain = people.view(byCountry, ViewPage(category = "Spain"))                                   // only what is below Spain
val row = people.view(byCountry, ViewPage(key = JsonPrimitive("Spain"))).rows.firstOrNull()        // the category, with its totals
val ada = people.view(byCountry, ViewPage(category = "Spain", key = JsonPrimitive("Ada"))).rows
val a = people.view(byCountry, ViewPage(category = "Spain", startsWith = "A")).rows
val part = people.view(byCountry, ViewPage(allOpen = true, from = JsonPrimitive("F"), to = JsonPrimitive("J"))).rows
```

```rust
let spain = Some("Spain".to_string());
// Only what is below Spain, and the category itself, with its totals:
let below = people.view(&by_country, &ViewPage { category: spain.clone(), ..Default::default() })?;
let row = people.view(&by_country, &ViewPage { key: Some("Spain".into()), ..Default::default() })?.rows.into_iter().next();

let ada = people.view(&by_country, &ViewPage { category: spain.clone(), key: Some("Ada".into()), ..Default::default() })?.rows;
let a = people.view(&by_country, &ViewPage { category: spain, starts_with: Some("A".into()), ..Default::default() })?.rows;
let part = ViewPage { all_open: true, from: Some("F".into()), to: Some("J".into()), ..Default::default() };
let part = people.view(&by_country, &part)?.rows;
```

```dart
final spain = await people.view(byCountry, page: const ViewPage(category: 'Spain')); // only what is below Spain
final row = (await people.view(byCountry, page: const ViewPage(key: 'Spain'))).rows.firstOrNull; // the category, with its totals
final ada = (await people.view(byCountry, page: const ViewPage(category: 'Spain', key: 'Ada'))).rows;
final a = (await people.view(byCountry, page: const ViewPage(category: 'Spain', startsWith: 'A'))).rows;
final part = (await people.view(byCountry, page: const ViewPage(allOpen: true, from: 'F', to: 'J'))).rows;
```

```ts
const spain = await people.view(byCountry, { category: 'Spain' }); // only what is below Spain
const [row] = (await people.view(byCountry, { key: 'Spain' })).rows; // the category, with its totals
const ada = (await people.view(byCountry, { category: 'Spain', key: 'Ada' })).rows;
const a = (await people.view(byCountry, { category: 'Spain', startsWith: 'A' })).rows;
const part = (await people.view(byCountry, { allOpen: true, from: 'F', to: 'J' })).rows;
```

- Several category columns, or a value such as `Spain\Madrid`, make categories inside of others. `category` takes the whole way:
  `Spain\Madrid`. Numbers and dates are written as text there.
- Keys have the type of the column: a number for numbers, the text above for dates. A range has both ends in it, and one of them can be
  left out. Text that only starts like the end is behind it: a range to `J` leaves out `Japan`.
- If there is no such category or key, there are no rows, and no error. So a list on the screen may wait for one.
- Pages, open categories and `observeView` work in a part as in the whole view.

#### Only some documents

`ids` shows these documents and the categories they are in, in the order of the view: what a search found, or what somebody marked.
Finding them does not read the rest of the view.

```swift
let found = try await people.search("tea", limit: 200).map(\.id)
let page = try await people.view(byCountry, page: ViewPage(allOpen: true, ids: found))
```

```kotlin
val found = people.search("tea", 200).map { it.id }
val page = people.view(byCountry, ViewPage(allOpen = true, ids = found))
```

```rust
let found = people.search("tea", 200)?.into_iter().map(|hit| hit.id).collect();
let page = people.view(&by_country, &ViewPage { all_open: true, ids: Some(found), ..Default::default() })?;
```

```dart
final found = [for (final hit in await people.search('tea', limit: 200)) hit.id];
final page = await people.view(byCountry, page: ViewPage(allOpen: true, ids: found));
```

```ts
const found = (await people.search('tea', 200)).map((hit) => hit.id);
const page = await people.view(byCountry, { allOpen: true, ids: found });
```

Totals and `children` of the categories stay those of the whole view. If they should follow, put a `filter` or `text` into the design;
that makes a view of its own, so it is for conditions that stay and not for every list of ids.

#### Step by step through a view

`view` gives a page. A navigator goes through the view and remembers its place, what is open and what is selected: for the keys of a
keyboard, "previous" and "next" in an open document, reports, exports, or a selection over many pages.

```swift
let nav = try await people.navigate(byCountry)
_ = try await nav.first()                                   // France
_ = try await nav.next()                                    // the next row that somebody would see: Spain, as France is closed
_ = try await nav.firstChild()                              // into Spain, although it is closed
_ = try await nav.nextSibling()                             // on the same level
if let row = try await nav.parent() { print(row.place, row.children) }
if try await nav.next() == nil { print("the end") }         // it stays where it is

try await nav.expandAll()
for try await row in nav.rows(backwards: true) { print(row.place) }   // from the last row up
let more = try await nav.read(20)                           // the next 20 from where it is
```

```kotlin
people.navigate(byCountry).use { nav ->
    nav.first()                                             // France
    nav.next()                                              // the next row that somebody would see: Spain, as France is closed
    nav.firstChild()                                        // into Spain, although it is closed
    nav.nextSibling()                                       // on the same level
    val row = nav.parent()
    if (nav.next() == null) println("the end, still at ${row?.place}")

    nav.expandAll()
    nav.rows(backwards = true).collect { println(it.place) }   // from the last row up
    val more = nav.read(20)                                 // the next 20 from where it is
}
```

```rust
let nav = people.navigate(&by_country, &Navigate::default())?;
nav.first()?;                                                           // France
nav.next()?;                                                            // the next row that somebody would see: Spain, as France is closed
nav.first_child()?;                                                     // into Spain, although it is closed
nav.next_sibling()?;                                                    // on the same level
let row = nav.parent()?;
if nav.next()?.is_none() {
    println!("the end, still at {:?}", row.map(|r| r.place));
}

nav.expand_all()?;
for row in nav.rows_backwards() {                                       // from the last row up
    println!("{}", row?.place);
}
let more = nav.read(20)?;                                               // the next 20 from where it is
```

```dart
final nav = await people.navigate(byCountry);
await nav.first(); // France
await nav.next(); // the next row that somebody would see: Spain, as France is closed
await nav.firstChild(); // into Spain, although it is closed
await nav.nextSibling(); // on the same level
final row = await nav.parent();
if (await nav.next() == null) print('the end, still at ${row?.place}');

await nav.expandAll();
await for (final row in nav.rows(backwards: true)) {
  print(row.place); // from the last row up
}
final more = await nav.read(20); // the next 20 from where it is
nav.close();
```

```ts
const nav = await people.navigate(byCountry);
await nav.first(); // France
await nav.next(); // the next row that somebody would see: Spain, as France is closed
await nav.firstChild(); // into Spain, although it is closed
await nav.nextSibling(); // on the same level
const row = await nav.parent();
if (!(await nav.next())) console.log('the end, still at', row?.place);

await nav.expandAll();
for await (const row of nav.rows({ backwards: true })) console.log(row.place); // from the last row up
const more = await nav.read(20); // the next 20 from where it is
nav.close();
```

Each step answers with the row it is at then, or with nothing if there is none. All that there is:

| | Swift | Kotlin | Dart | TypeScript | Rust |
|---|---|---|---|---|---|
| Rows that are open, up and down | `first`, `last`, `next`, `previous`, `read`, `rows` | `first`, `last`, `next`, `previous`, `read`, `rows` | `first`, `last`, `next`, `previous`, `read`, `rows` | `first`, `last`, `next`, `previous`, `read`, `rows` | `first`, `last`, `next`, `previous`, `read`, `rows`, `rows_backwards` |
| By the tree, open or not | `parent`, `firstChild`, `lastChild`, `nextSibling`, `previousSibling` | `parent`, `firstChild`, `lastChild`, `nextSibling`, `previousSibling` | `parent`, `firstChild`, `lastChild`, `nextSibling`, `previousSibling` | `parent`, `firstChild`, `lastChild`, `nextSibling`, `previousSibling` | `parent`, `first_child`, `last_child`, `next_sibling`, `previous_sibling` |
| To a `place`, or only look | `goTo`; `current`, `rowAt` | `goTo`; `current`, `rowAt` | `goTo`; `current`, `rowAt` | `goTo`; `current`, `rowAt` | `go_to`; `current`, `row_at` |
| Without moving | `category`, `children`, `categories`, `documents`, `root` | `category`, `children`, `categories`, `documents`, `root` | `category`, `children`, `categories`, `documents`, `root` | `category`, `children`, `categories`, `documents`, `root` | `category`, `children`, `categories`, `documents`, `root` |
| Of documents: everywhere it is, in order, ids | `rowsOf`, `sorted`, `documentIds`, `origins` | `rowsOf`, `sorted`, `documentIds`, `origins` | `rowsOf`, `sorted`, `documentIds`, `origins` | `rowsOf`, `sorted`, `documentIds`, `origins` | `rows_of`, `sorted`, `document_ids`, `origins` |
| What is open | `expand`, `collapse`, `expandAll`, `collapseAll`, `expandLevels`, `expansion`, `setExpansion` | `expand`, `collapse`, `expandAll`, `collapseAll`, `expandLevels`, `expansion`, `setExpansion` | `expand`, `collapse`, `expandAll`, `collapseAll`, `expandLevels`, `expansion`, `setExpansion` | `expand`, `collapse`, `expandAll`, `collapseAll`, `expandLevels`, `expansion`, `setExpansion` | `expand`, `collapse`, `expand_all`, `collapse_all`, `expand_levels`, `expansion`, `set_expansion` |
| What is selected | `select`, `deselect`, `selectAll`, `deselectAll`, `selection`, `setSelection`, `nextSelected`, `previousSelected` | `select`, `deselect`, `selectAll`, `deselectAll`, `selection`, `setSelection`, `nextSelected`, `previousSelected` | `select`, `deselect`, `selectAll`, `deselectAll`, `selection`, `setSelection`, `nextSelected`, `previousSelected` | `select`, `deselect`, `selectAll`, `deselectAll`, `selection`, `setSelection`, `nextSelected`, `previousSelected` | `select`, `deselect`, `select_all`, `deselect_all`, `selection`, `set_selection`, `selected_rows`, `next_selected`, `previous_selected` |

`navigate` can be told to see less: `category` for what is below one, `only` for categories or for documents, `ids` for some documents
with their categories. For any other condition, put a `filter` into the design.

**Look up.** `path` is the way to a category, with a value for each level. Categories and documents are found by key, range or beginning,
as [above](#find-a-category-a-key-a-part), and only these rows are read:

```swift
if let spain = try await nav.category(["Spain"]) {
    let all = try await nav.children(of: spain)
    let a = try await nav.documents(of: spain, .startingWith("A"))
    print(spain.path, all.count, a.first?.values ?? [:])
}
let some = try await nav.categories(.between("F", "J"))
let ids = try await nav.documentIds(origin: "people")       // of all documents in the view
```

```kotlin
val spain = nav.category("Spain")
if (spain != null) {
    val all = nav.children(spain)
    val a = nav.documents(spain, startsWith = "A")
    println("${spain.path} ${all.size} ${a.firstOrNull()?.values}")
}
val some = nav.categories(from = "F", to = "J")
val ids = nav.documentIds("people")                         // of all documents in the view
```

```rust
if let Some(spain) = nav.category(&["Spain"])? {
    let all = nav.children(Some(&spain))?;
    let a = nav.documents(Some(&spain), &Children::Starting("A".into()))?;
    println!("{:?} {} {:?}", spain.path, all.len(), a.first().map(|row| &row.values));
}
let some = nav.categories(None, &Children::Between(Some("F".into()), Some("J".into())))?;
let ids = nav.document_ids("people")?;                                  // of all documents in the view
```

```dart
final spain = await nav.category(['Spain']);
if (spain != null) {
  final all = await nav.children(spain);
  final a = await nav.documents(of: spain, startsWith: 'A');
  print('${spain.path} ${all.length} ${a.firstOrNull?.values}');
}
final some = await nav.categories(from: 'F', to: 'J');
final ids = await nav.documentIds('people'); // of all documents in the view
```

```ts
const spain = await nav.category(['Spain']);
if (spain) {
  const all = await nav.children(spain);
  const a = await nav.documents({ startsWith: 'A' }, spain);
  console.log(spain.path, all.length, a[0]?.values);
}
const some = await nav.categories({ from: 'F', to: 'J' });
const ids = await nav.documentIds('people'); // of all documents in the view
```

**Select.** What is selected stays so, whether it is open or not. "All but these three" is as small as "these three":

```swift
if let row = try await nav.current() { try await nav.select(row.entry, withCategories: true) }
for try await row in nav.rows(selectedOnly: true) where !row.isCategory { print(row.id) }
let selection = try await nav.selection()                   // Codable: keep it, and give it to setSelection
print(selection.all, selection.others.count)
```

```kotlin
nav.current()?.let { nav.select(it.entry, withCategories = true) }
nav.rows(selectedOnly = true).collect { if (!it.isCategory) println(it.id) }
val selection = nav.selection()                             // serializable: keep it, and give it to setSelection
println("${selection.all} ${selection.others.size}")
```

```rust
if let Some(row) = nav.current()? {
    nav.select_with_categories(&[row.entry()])?;
}
for row in nav.selected_rows() {
    let row = row?;
    if !row.is_category {
        println!("{}", row.id);
    }
}
let selection = nav.selection()?;                                       // for serde: keep it, and give it to set_selection
println!("{} {}", selection.all, selection.others.len());
```

```dart
final here = await nav.current();
if (here != null) await nav.select([here.entry], withCategories: true);
await for (final row in nav.rows(selectedOnly: true)) {
  if (!row.isCategory) print(row.id);
}
final selection = await nav.selection(); // keep it, and give it to setSelection
print('${selection.all} ${selection.others.length}');
```

```ts
const here = await nav.current();
if (here) await nav.select([here.entry], { withCategories: true });
for await (const row of nav.rows({ selectedOnly: true })) if (!row.isCategory) console.log(row.id);
const selection = await nav.selection(); // JSON: keep it, and give it to setSelection
console.log(selection.all, selection.others.length);
```

**After a change** the navigator is the one thing that has an `update`: it shows new data when you say so, and stays at its row, even if
others came before it. If that row is gone, the next step goes on from there. `observeView` or `observe` tells you when it is time.

```swift
let changed = try await nav.update()
print(changed.added, changed.removed, try await nav.current()?.place ?? "gone")
```

```kotlin
val changed = nav.update()
println("${changed.added} ${changed.removed} ${nav.current()?.place}")
```

```rust
let changed = nav.update()?;
println!("{} {} {:?}", changed.added, changed.removed, nav.current()?.map(|row| row.place));
```

```dart
final changed = await nav.update();
print('${changed.added} ${changed.removed} ${(await nav.current())?.place}');
```

```ts
const changed = await nav.update();
console.log(changed.added, changed.removed, (await nav.current())?.place);
```

**Several categories as one list.** `merge` puts the documents of some categories together, sorted by the columns as if they were in one.
A document that is in more than one of them comes once:

```swift
let both = try await people.merge(byCountry, categories: [["Spain"], ["France"]])
let top = try await both.page(count: 50)
let rest = try await both.page(after: top.next, count: 50)
print(rest.rows.count, try await both.count())
```

```kotlin
people.merge(byCountry, listOf(listOf("Spain"), listOf("France"))).use { both ->
    val top = both.page(count = 50)
    val rest = both.page(after = top.next, count = 50)
    println("${rest.rows.size} of ${both.count()}")
}
```

```rust
let both = people.merge(&by_country, &[vec!["Spain".into()], vec!["France".into()]], None)?;
let top = both.page(None, 50)?;
let rest = both.page(top.next.as_deref(), 50)?;
println!("{} of {}", rest.rows.len(), both.count()?);
```

```dart
final both = await people.merge(byCountry, [['Spain'], ['France']]);
final top = await both.page(count: 50);
final rest = await both.page(after: top.next, count: 50);
print('${rest.rows.length} of ${await both.count()}');
both.close();
```

```ts
const both = await people.merge(byCountry, [['Spain'], ['France']]);
const top = await both.page({ count: 50 });
const rest = await both.page({ after: top.next, count: 50 });
console.log(rest.rows.length, 'of', await both.count());
both.close();
```

All of this also works across databases and tenants, which come next.

#### Across databases, and after a change

`sources` names the databases, each with a `filter` of its own if need be. Without it, it is the database you ask. `origin` of a
row says which one it comes from.

```swift
let sales = ViewDesign([
    "columns": [
        ["name": "customer", "isCategory": true, "sorting": "ascending"],
        ["name": "date", "sorting": "descending"],
        ["name": "total", "totalMode": "sum"],
    ],
    "sources": [["db": "orders"], ["db": "offers", "filter": "v.eq(v.field('state'), 'open')"]],
])
let page = try await team["orders"].view(sales, page: ViewPage(allOpen: true))
if let row = page.rows.first(where: { !$0.isCategory }) {
    let document = try await team[row.origin].document(row.id)
    try await team["offers"].create(["customer": "Acme", "state": "open", "total": 90])
    let now = try await team["orders"].view(sales, page: ViewPage(allOpen: true))          // has the new offer
    print(document ?? [:], now.rows.count)
}
```

```kotlin
val sales = Json.decodeFromString<JsonObject>("""{
    "columns": [
        { "name": "customer", "isCategory": true, "sorting": "ascending" },
        { "name": "date", "sorting": "descending" },
        { "name": "total", "totalMode": "sum" }
    ],
    "sources": [{ "db": "orders" }, { "db": "offers", "filter": "v.eq(v.field('state'), 'open')" }]
}""")
val page = team["orders"].view(sales, ViewPage(allOpen = true))
val row = page.rows.first { !it.isCategory }
val document = team[row.origin].document<JsonObject>(row.id)

team["offers"].create(fieldsOf("customer" to "Acme", "state" to "open", "total" to 90))
val now = team["orders"].view(sales, ViewPage(allOpen = true))                             // has the new offer
```

```rust
let sales = json!({
    "columns": [
        { "name": "customer", "isCategory": true, "sorting": "ascending" },
        { "name": "date", "sorting": "descending" },
        { "name": "total", "totalMode": "sum" },
    ],
    "sources": [{ "db": "orders" }, { "db": "offers", "filter": "v.eq(v.field('state'), 'open')" }],
});
let all = ViewPage { all_open: true, ..Default::default() };
let page = team.database("orders").view(&sales, &all)?;
if let Some(row) = page.rows.iter().find(|row| !row.is_category) {
    let document = team.database(&row.origin).document::<Object>(&row.id)?;
}

team.database("offers").create(&json!({ "customer": "Acme", "state": "open", "total": 90 }))?;
let now = team.database("orders").view(&sales, &all)?;                  // has the new offer
```

```dart
const sales = {
  'columns': [
    {'name': 'customer', 'isCategory': true, 'sorting': 'ascending'},
    {'name': 'date', 'sorting': 'descending'},
    {'name': 'total', 'totalMode': 'sum'},
  ],
  'sources': [
    {'db': 'orders'},
    {'db': 'offers', 'filter': "v.eq(v.field('state'), 'open')"},
  ],
};
final page = await team['orders'].view(sales, page: const ViewPage(allOpen: true));
final row = page.rows.firstWhere((r) => !r.isCategory);
final document = await team[row.origin].document(row.id);

await team['offers'].create({'customer': 'Acme', 'state': 'open', 'total': 90});
final now = await team['orders'].view(sales, page: const ViewPage(allOpen: true)); // has the new offer
```

```ts
const sales = {
  columns: [
    { name: 'customer', isCategory: true, sorting: 'ascending' },
    { name: 'date', sorting: 'descending' },
    { name: 'total', totalMode: 'sum' },
  ],
  sources: [{ db: 'orders' }, { db: 'offers', filter: "v.eq(v.field('state'), 'open')" }],
};
const page = await team.database('orders').view(sales, { allOpen: true });
const row = page.rows.find((r) => !r.isCategory)!;
const document = await team.database(row.origin).document(row.id);

await team.database('offers').create({ customer: 'Acme', state: 'open', total: 90 });
const now = await team.database('orders').view(sales, { allOpen: true }); // has the new offer
```

**`view` needs no call to update it** (only a [navigator](#step-by-step-through-a-view) does). Every `view` first looks what changed in its databases since the last time, reads only these
documents, and then gives you the page. Who made the change does not matter: this app, a sync, or another device. The first call with a
new design reads all documents once. If nobody looks at a view, it costs nothing.

If the list is on the screen, let it follow by itself, as in the next section; that works for changes in any of the `sources`.

#### Across tenants

A source can also be in another tenant, such as another company of a group or a project with partners: one list with common categories
and totals, although each tenant has its own members, keys and server. No server puts it together, because none could read it. It happens
here, on a device whose user is in all of them.

Open the tenants in your app, and name them by their `id`. `origin` is a name of your choice for the rows:

```swift
let north = try await Tenant.open(at: northDirectory, password: password)
let south = try await Tenant.open(at: southDirectory, password: password)
let turnover = ViewDesign([
    "columns": [
        ["name": "customer", "isCategory": true, "sorting": "ascending"],
        ["name": "total", "totalMode": "sum"],
    ],
    "sources": [
        ["db": "orders", "origin": "north"],
        ["db": "orders", "tenant": .string(south.id), "origin": "south"],
    ],
])
for row in try await north["orders"].view(turnover, page: ViewPage(allOpen: true)).rows where !row.isCategory {
    let from = row.origin == "south" ? south : north
    print(row.origin, try await from["orders"].document(row.id) ?? [:])
}
```

```kotlin
val north = Tenant.open(northDirectory, password)
val south = Tenant.open(southDirectory, password)
val turnover = Json.decodeFromString<JsonObject>("""{
    "columns": [
        { "name": "customer", "isCategory": true, "sorting": "ascending" },
        { "name": "total", "totalMode": "sum" }
    ],
    "sources": [
        { "db": "orders", "origin": "north" },
        { "db": "orders", "tenant": "${south.id}", "origin": "south" }
    ]
}""")
for (row in north["orders"].view(turnover, ViewPage(allOpen = true)).rows.filter { !it.isCategory }) {
    val from = if (row.origin == "south") south else north
    println("${row.origin} ${from["orders"].document<JsonObject>(row.id)}")
}
```

```rust
let north = Tenant::open(&north_directory, &password)?;
let south = Tenant::open(&south_directory, &password)?;
let turnover = json!({
    "columns": [
        { "name": "customer", "isCategory": true, "sorting": "ascending" },
        { "name": "total", "totalMode": "sum" },
    ],
    "sources": [
        { "db": "orders", "origin": "north" },
        { "db": "orders", "tenant": south.id(), "origin": "south" },
    ],
});
let page = north.database("orders").view(&turnover, &ViewPage { all_open: true, ..Default::default() })?;
for row in page.rows.iter().filter(|row| !row.is_category) {
    let from = if row.origin == "south" { &south } else { &north };
    println!("{} {:?}", row.origin, from.database("orders").document::<Object>(&row.id)?);
}
```

```dart
final north = await Tenant.open(northDirectory, password: password);
final south = await Tenant.open(southDirectory, password: password);
final turnover = {
  'columns': [
    {'name': 'customer', 'isCategory': true, 'sorting': 'ascending'},
    {'name': 'total', 'totalMode': 'sum'},
  ],
  'sources': [
    {'db': 'orders', 'origin': 'north'},
    {'db': 'orders', 'tenant': south.id, 'origin': 'south'},
  ],
};
final page = await north['orders'].view(turnover, page: const ViewPage(allOpen: true));
for (final row in page.rows.where((r) => !r.isCategory)) {
  final from = row.origin == 'south' ? south : north;
  print('${row.origin} ${await from['orders'].document(row.id)}');
}
```

```ts
const north = await Tenant.open(northDirectory, { password });
const south = await Tenant.open(southDirectory, { password });
const turnover = {
  columns: [
    { name: 'customer', isCategory: true, sorting: 'ascending' },
    { name: 'total', totalMode: 'sum' },
  ],
  sources: [
    { db: 'orders', origin: 'north' },
    { db: 'orders', tenant: south.id, origin: 'south' },
  ],
};
const { rows } = await north.database('orders').view(turnover, { allOpen: true });
for (const row of rows.filter((r) => !r.isCategory)) {
  const from = row.origin === 'south' ? south : north;
  console.log(row.origin, await from.database('orders').document(row.id));
}
```

- It is up to date like any view, and `observeView` follows changes in all of the tenants. Each of them syncs by itself.
- Without `origin` it is `<id of the tenant>/<database>` for another tenant.
- If one of the tenants is not open, `view` says so with an error, and does not show a part as if it were everything.
- The index of the view is on the device with the data of the tenant that you ask, encrypted with its keys. It also has the columns
  of rows from the others. No other tenant and no server gets them.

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

```rust
for page in people.observe_view(&by_country, ViewPage::default())? {    // on a thread of its own: it waits for the next change
    show_rows(page?.rows);
}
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

```rust
db.create(&json!({ "title": "Sea", "year": 2024, "meaning": Vector(numbers) }))?;       // numbers: Vec<f32>
db.enable_search_with(&[], &["meaning"], false)?;
let found = db.query::<Film>(Query::from(field("year").gt(2020)).near(Near::new("meaning", &question, 10)))?;
```

```dart
await db.create({'title': 'Sea', 'year': 2024, 'meaning': numbers}); // a Float32List
await db.enableSearch([], vectors: ['meaning']);
final found = await db.query(where: field('year') > 2020, near: Near('meaning', question, limit: 10));
```

```ts
await db.create({ title: 'Sea', year: 2024, meaning: numbers }); // a Float32Array
await db.enableSearch([], { vectors: ['meaning'] });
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

```rust
let near = db.query::<Site>(Query::from(field("open").eq(true)).geo(Geo::around(52.52, 13.405, 5000.)).limit(20))?;
let on_map = db.query::<Site>(Query::new().geo(Geo::within(52.4, 13.2, 52.6, 13.6)))?;   // south, west, north, east
```

```dart
final near = await db.query(where: field('open').eq(true), geo: Geo.around(52.52, 13.405, radius: 5000), limit: 20);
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

```rust
let query = Query::from(field("type").eq("invoice")).with("include", json!({
    "customer": { "db": "customers", "cardinality": "one", "localKey": "customer" },
    "lines": { "cardinality": "many", "filter": "v.eq(v.field('invoice'), v.parentDocId())" },
}));
let found = team.database("invoices").query::<Invoice>(query)?;
println!("{}", found[0].includes["customer"]);                          // with docId and fields
```

```dart
final found = await team['invoices'].query(where: field('type').eq('invoice'), more: {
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

A document is the sum of its changes, and each is kept with who made it and when. That is what the history lists, and the next two
sections use the same changes: a document as it was after one of them, and a whole database as it was at a time.

```swift
// 50 at a time, the oldest first
let history = try await db.history(of: id)
for change in history.changes { print(change.date, change.by, change.kind) }
// nil at the end, or for the next page: history(of: id, from: more)
let more = history.next
```

```kotlin
// 50 at a time, the oldest first
val history = db.history(id)
for (change in history.changes) println("${change.date} ${change.by} ${change.kind}")
// null at the end, or for the next page: history(id, from = more)
val more = history.next
```

```rust
// 50 at a time, the oldest first
let history = db.history(&id, 0, 50)?;
for change in &history.changes {
    println!("{} {} {}", change.date, change.by, change.kind);
}
if let Some(more) = history.next {
    let next = db.history(&id, more, 50)?;
}
```

```dart
// 50 at a time, the oldest first
final history = await db.history(id);
for (final change in history.changes) {
  print('${change.date} ${change.by} ${change.kind}');
}
// null at the end, or for the next page: history(id, from: more)
final more = history.next;
```

```ts
// 50 at a time, the oldest first
const { changes, next } = await db.history(id);
for (const change of changes) console.log(change.date, change.by, change.kind);
// next: null at the end, or for the next page: history(id, next)
```

The document as it was after a change, only to look at:

```swift
// change: the one somebody picked in the history
let before = try await db.documentAfter(id, change, as: Item.self)
print(before?.title ?? "")
```

```kotlin
// change: the one somebody picked in the history
val before = db.documentAfter<Item>(id, change)
println(before?.title)
```

```rust
// change: the one somebody picked in the history
if let Some(before) = db.document_after::<Item>(&id, &change.id)? {
    println!("{}", before.title);
}
```

```dart
// change: the one somebody picked in the history
final before = await db.documentAfter(id, change);
print(before?['title']);
```

```ts
// change: the one somebody picked in the history
const before = await db.documentAfter(id, change);
console.log(before?.title);
```

And back to it. That is one more change on top: fields and files read as they did then, what came in between stays in the history, and
the step back can be taken back the same way. A deleted document is there again.

```swift
try await db.restore(id, to: change)
```

```kotlin
db.restore(id, change)
```

```rust
db.restore(&id, &change.id)?;
```

```dart
await db.restore(id, change);
```

```ts
await db.restore(id, change);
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
    for (film in changed.docs) if (film.deleted) remove(film.id) else save(film.id, film.fields!!)
    place = changed.next
    settings.edit().putString("place", place).apply()
} while (changed.more)
```

```rust
let mut place = std::fs::read_to_string("place").ok();                  // None the first time: all documents
loop {
    let changed = db.changed_documents::<Film>(place.as_deref(), 200)?;
    for film in changed.docs {
        match film.fields {
            Some(fields) => save(&film.id, fields),
            None => remove(&film.id),
        }
    }
    std::fs::write("place", &changed.next)?;
    place = Some(changed.next);
    if !changed.more {
        break;
    }
}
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

<!-- for swift,kotlin,jvm,dart -->
A place is only good for the database on this device. `changes` tells when it is time to look again.
<!-- end -->
<!-- for react-native,web,node,rust -->
A place is only good for the database on this device. `onChange` tells when it is time to look again.
<!-- end -->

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

```rust
let draft = team.create_draft(Some("New prices"))?;
draft.database("products").update(&id, &json!({ "price": 12 }))?;
for database in draft.changes(None)? {
    println!("{}: {} changed", database.name, database.changed);
}
draft.commit(None, None)?;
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

### Only for some people

Who can read a database can read its documents. A document can have readers of its own instead. Everybody else, the administrator and the
server included, only sees that there is one:

```swift
let id = try await notes.create(["title": "Salaries"], readers: ["Ben Miller/Acme"])
try await notes.addReaders(["Carla Jones/Acme"], to: id)
let people = try await notes.readers(of: id)     // nil for a document without readers of its own
```

```kotlin
val id = notes.create(fieldsOf("title" to "Salaries"), readers = listOf("Ben Miller/Acme"))
notes.addReaders(id, "Carla Jones/Acme")
val people = notes.readers(id)                   // null for a document without readers of its own
```

```rust
let id = notes.create_for(&["Ben Miller/Acme"], &json!({ "title": "Salaries" }))?;
notes.add_readers(&id, &["Carla Jones/Acme"])?;
let people = notes.readers(&id)?;                                       // None for a document without readers of its own
```

```dart
final id = await notes.create({'title': 'Salaries'}, readers: ['Ben Miller/Acme']);
await notes.addReaders(id, ['Carla Jones/Acme']);
final people = await notes.readers(id); // null for a document without readers of its own
```

```ts
const id = await notes.create({ title: 'Salaries' }, { readers: ['Ben Miller/Acme'] });
await notes.addReaders(id, 'Carla Jones/Acme');
const people = await notes.readers(id); // undefined for a document without readers of its own
```

Whoever creates it is always one of them, so `readers: []` is for this person alone. `removeReaders` keeps what comes from now on from
somebody; what they have, they keep. If all readers lose their keys for good, nobody can open the document again.

#### A key for a group of documents

With readers, each document has its own list. If the same people read many documents, give them a key, which has one list for all of them.
Only administrators can make one, but it stays closed even to them if they are not among the people:

```swift
try await team.keys.create("board", title: "The board", people: ["Ben Miller/Acme"])
try await notes.create(["title": "New office"], key: "board")
try await team.keys.setForDatabase("minutes", "board")           // for all new documents there
```

```kotlin
team.keys.create("board", "The board", people = listOf("Ben Miller/Acme"))
notes.create(fieldsOf("title" to "New office"), key = "board")
team.keys.setForDatabase("minutes", "board")                     // for all new documents there
```

```rust
team.keys().create("board", Some("The board"), None, &["Ben Miller/Acme"])?;
notes.create_with_key("board", &json!({ "title": "New office" }))?;
team.keys().set_for_database("minutes", Some("board"))?;                // for all new documents there
```

```dart
await team.keys.create('board', title: 'The board', people: ['Ben Miller/Acme']);
await notes.create({'title': 'New office'}, key: 'board');
await team.keys.setForDatabase('minutes', 'board'); // for all new documents there
```

```ts
await team.keys.create('board', { title: 'The board', people: ['Ben Miller/Acme'] });
await notes.create({ title: 'New office' }, { key: 'board' });
await team.keys.setForDatabase('minutes', 'board'); // for all new documents there
```

The person at this device always has it, too. `share` gives it to somebody else, who can then also read what was written before. `unshare`
takes it back: their devices delete it, and what the others write from then on has a new one. `setForDatabase` needs limits, see
[`setAccess`](#groups-rights-and-people-who-leave).

#### Keys of your own

Nobody has to be an administrator to have a key. One that was made with `createLocal` is only on this device until you pass it on, in a
file that a password protects:

```swift
try await team.keys.createLocal("diary")
try await notes.create(["title": "Dear diary"], key: "diary")
let file = try await team.keys.exportKeys(["diary"], password: password)    // a text, to save or to send

// On another device of the same tenant:
try await team.keys.importKeys(file, password: password)
```

```kotlin
team.keys.createLocal("diary")
notes.create(fieldsOf("title" to "Dear diary"), key = "diary")
val file = team.keys.exportKeys(listOf("diary"), password)       // a text, to save or to send

// On another device of the same tenant:
team.keys.importKeys(file, password)
```

```rust
team.keys().create_local("diary")?;
notes.create_with_key("diary", &json!({ "title": "Dear diary" }))?;
let file = team.keys().export_keys(&["diary"], &password)?;             // a text, to save or to send

// On another device of the same tenant:
team.keys().import_keys(&file, &password)?;
```

```dart
await team.keys.createLocal('diary');
await notes.create({'title': 'Dear diary'}, key: 'diary');
final file = await team.keys.exportKeys(['diary'], password: password); // a text, to save or to send

// On another device of the same tenant:
await team.keys.importKeys(file, password: password);
```

```ts
await team.keys.createLocal('diary');
await notes.create({ title: 'Dear diary' }, { key: 'diary' });
const file = await team.keys.exportKeys(['diary'], password); // a text, to save or to send

// On another device of the same tenant:
await team.keys.importKeys(file, password);
```

- The keys stay in the tenant on this device, so importing them once is enough. An app that gets its keys with its configuration can also do
  it at every start: what is there already stays as it is.
- Whoever has the file and the password can read what was written with the keys, so send them separately. Keep a copy: without the key,
  nobody can open the documents again. MindooDB Haven reads and writes the same files.
- `renew` makes a new version for what is written from now on. The others need a new file then, which also has the older versions.
- A key can have several versions under its name, also because somebody else made one with the same name and you imported it: nothing is
  replaced then. Each version opens what was written with it, and new documents get the newest. `keys.all()` lists the `versions` with their
  dates, `exportVersion` writes a single one to a file, and `removeVersion` takes a single one from this device.
- An administrator who has the key can hand it out with `share` from then on. `isShared` tells which ones are.

#### The members of a chat

In a chat, people come and go, and nobody should need an administrator for it. Make one document for the chat, whose readers are its members,
and let every message have its readers from there:

```swift
let chat = team["chat"]
let lunch = try await chat.create(["name": "Lunch"], readers: ["Ben Miller/Acme"])
try await chat.create(["text": "Pizza?"], readersOf: lunch)

try await chat.addReadersWithoutHistory(["Carla Jones/Acme"], to: lunch)    // only what comes from now on
try await chat.revealHistory(of: lunch, to: ["Carla Jones/Acme"])           // what was there before, too
try await chat.removeReaders(["Ben Miller/Acme"], from: lunch)              // nothing of what comes

let live = chat.live(readersOf: lunch)
try await live.send("typing")                                               // only the members get it
```

```kotlin
val chat = team["chat"]
val lunch = chat.create(fieldsOf("name" to "Lunch"), readers = listOf("Ben Miller/Acme"))
chat.createWithReadersOf(lunch, fieldsOf("text" to "Pizza?"))

chat.addReadersWithoutHistory(lunch, "Carla Jones/Acme")         // only what comes from now on
chat.revealHistory(lunch, "Carla Jones/Acme")                    // what was there before, too
chat.removeReaders(lunch, "Ben Miller/Acme")                     // nothing of what comes

val live = chat.liveAmongReadersOf(lunch)
live.send("typing")                                              // only the members get it
```

```rust
let chat = team.database("chat");
let lunch = chat.create_for(&["Ben Miller/Acme"], &json!({ "name": "Lunch" }))?;
chat.create_with_readers_of(&lunch, &json!({ "text": "Pizza?" }))?;

chat.add_readers_without_history(&lunch, &["Carla Jones/Acme"])?;       // only what comes from now on
chat.reveal_history(&lunch, &["Carla Jones/Acme"])?;                    // what was there before, too
chat.remove_readers(&lunch, &["Ben Miller/Acme"])?;                     // nothing of what comes

let live = chat.live().among_readers_of(&lunch);
live.send("typing", json!({}))?;                                        // only the members get it
```

```dart
final chat = team['chat'];
final lunch = await chat.create({'name': 'Lunch'}, readers: ['Ben Miller/Acme']);
await chat.create({'text': 'Pizza?'}, readersOf: lunch);

await chat.addReadersWithoutHistory(lunch, ['Carla Jones/Acme']); // only what comes from now on
await chat.revealHistory(lunch, ['Carla Jones/Acme']); // what was there before, too
await chat.removeReaders(lunch, ['Ben Miller/Acme']); // nothing of what comes

final live = chat.live(readersOf: lunch);
await live.send('typing'); // only the members get it
```

```ts
const chat = team.database('chat');
const lunch = await chat.create({ name: 'Lunch' }, { readers: ['Ben Miller/Acme'] });
await chat.create({ text: 'Pizza?' }, { readersOf: lunch });

await chat.addReadersWithoutHistory(lunch, 'Carla Jones/Acme'); // only what comes from now on
await chat.revealHistory(lunch, 'Carla Jones/Acme'); // what was there before, too
await chat.removeReaders(lunch, 'Ben Miller/Acme'); // nothing of what comes

const live = chat.live({ readersOf: lunch });
await live.send('typing'); // only the members get it
```

- Searches, files and [lists that follow](#lists-that-follow) only ever have the messages that somebody can read. `addReaders` lets somebody
  in with all earlier messages. `readers` tells for everybody whether they see them, as `seesHistory`, and `readersOf` to which chat a message
  belongs.
- Every member can add and remove others. `removeReaders` also makes a new key, and so does `renewReadersKey` without removing anybody, for
  example after a phone was lost.
- Whoever is removed keeps the messages they had. The document of the chat leaves their list, because it goes on without them.
- If your tenant has limits, see [`setAccess`](#groups-rights-and-people-who-leave), a member needs the right to make a snapshot of the chat for
  `addReadersWithoutHistory`. An administrator allows it for the database once: a rule for `snapshot` that is for everyone.
- If two people change the members at the same time, `repairReaders` makes sure that exactly those on the list can read what comes. Call it
  when the document of the chat has changed.
- What `addReadersWithoutHistory` hides are the older messages, each of which is a document of its own. Of the document of the chat itself, a
  new member can find out everything, such as earlier names and members. The same holds for any single document: it comes with its past. Put
  nothing in it that new members should not learn, or give them a [copy](#copies-and-documents-in-a-file) instead. An older message that is
  changed very often after they came, about a hundred times, they can read at some point, too.

### Links for guests

Somebody who is not in the tenant can read one document, or hand some in, with a link and a PIN. An administrator allows it once:

```swift
try await team.guests.setAccess(GuestAccess())                   // at most 90 days and 25 MB for a link
let made = try await team.guests.createReadLink("reports", id, name: "Anna Smith", pin: pin, days: 14, limit: 5)

// The guest, without a tenant:
let content = try await Guests.open(made.link, pin: pin)
print(content.fields["title"]?.string ?? "", content.files.count)
```

```kotlin
team.guests.setAccess(GuestAccess())                             // at most 90 days and 25 MB for a link
val made = team.guests.createReadLink("reports", id, name = "Anna Smith", pin = pin, days = 14, limit = 5)

// The guest, without a tenant:
val content = Guests.open(made.link, pin)
println("${content.fields["title"]} ${content.files.size}")
```

```rust
team.guests().set_access(Some(&GuestAccess { max_days: 90, max_bytes: 25_000_000 }))?;
let options = GuestLinkOptions { name: "Anna Smith", pin: &pin, days: 14, limit: 5 };
let made = team.guests().create_read_link("reports", &id, &options)?;

// The guest, without a tenant:
let content = Guests::open(&made.link, &pin)?;
println!("{} {}", content.fields["title"], content.files.len());
```

```dart
await team.guests.setAccess(const GuestAccess()); // at most 90 days and 25 MB for a link
final made = await team.guests.createReadLink('reports', id, name: 'Anna Smith', pin: pin, days: 14, limit: 5);

// The guest, without a tenant:
final content = await Guests.open(made.link, pin: pin);
print('${content.fields['title']} ${content.files.length}');
```

```ts
await team.guests.setAccess({ maxDays: 90, maxBytes: 25_000_000 });
const made = await team.guests.createReadLink('reports', id, { name: 'Anna Smith', pin, days: 14, limit: 5 });

// The guest, without a tenant:
const content = await Guests.open(made.link, { pin });
console.log(content.fields.title, content.files.length);
```

- **The link has the key**, so the server cannot read what it hands out. Put it after the `#` of an address of yours: browsers do not send
  that part. Send the PIN another way.
- **A read link shows a copy** of the document and its files as they are now. Later changes do not get into it.
- **`createUploadLink`** is for the other direction. What guests hand in with `Guests.send` gets into a database whose name starts with
  `gfolders_`, readable only for you and the readers you name.
- **`usage`** asks the server how often a link was used, `revoke` ends it at once. After too many wrong PINs a link is locked until
  `setPin`. The guest gets `GuestRefused` then, with the attempts that are left.

### Copies, and documents in a file

`copy` takes a document to another database, also to one of another tenant that is open in the app:

```swift
let copy = try await notes.copy(id, to: team["archive"])
try await notes.copy(id, to: team["archive"], keepingId: true, history: true)
```

```kotlin
val copy = notes.copy(id, team["archive"])
notes.copy(id, team["archive"], keepId = true, history = true)
```

```rust
let archive = team.database("archive");
let copy = notes.copy(&id, &archive, &Copying::default())?;
notes.copy(&id, &archive, &Copying { keep_id: true, history: true, ..Default::default() })?;
```

```dart
final copy = await notes.copy(id, team['archive']);
await notes.copy(id, team['archive'], keepId: true, history: true);
```

```ts
const copy = await notes.copy(id, team.database('archive'));
await notes.copy(id, team.database('archive'), { keepId: true, history: true });
```

Without options the copy is a new document as it is now. With its id and history it is the same document in another place: copying again
brings what is new. `exportDocuments` puts documents with their history and files into bytes to keep, and `importDocuments` takes them in
again. They are not encrypted.

### As it was, and at the same time

`asOf` is the database at an earlier time, for all calls that read:

```swift
let yesterday = db.asOf(Date.now.addingTimeInterval(-86_400))
let then = try await yesterday.query(where: .field("open") == true)
```

```kotlin
val yesterday = db.asOf(Instant.now().minus(Duration.ofDays(1)))
val then = yesterday.query<Item>(field("open") eq true)
```

```rust
let yesterday = db.as_of(SystemTime::now() - Duration::from_secs(24 * 3600), false);
let then = yesterday.query::<Item>(field("open").eq(true))?;
```

```dart
final yesterday = db.asOf(DateTime.now().subtract(const Duration(days: 1)));
final then = await yesterday.query(where: field('open').eq(true));
```

```ts
const yesterday = db.asOf(new Date(Date.now() - 86_400_000));
const then = await yesterday.query({ filter: eq(field('open'), true) });
```

Nothing can be written there. To bring something back, read it there and write it to the database of today:

```swift
if let old = try await yesterday.document(id) {
    try await db.update(id, ["title": old["title"] ?? .null])
}
```

```kotlin
yesterday.document<JsonObject>(id)?.let { old ->
    db.update(id, fieldsOf("title" to old["title"]))
}
```

```rust
if let Some(old) = yesterday.document::<Object>(&id)? {
    db.update(&id, &json!({ "title": old["title"] }))?;
}
```

```dart
final old = await yesterday.document(id);
if (old != null) await db.update(id, {'title': old['title']});
```

```ts
const old = await yesterday.document(id);
if (old) await db.update(id, { title: old.title });
```

It goes by the clocks of the devices. If somebody could gain from a wrong clock, say `confirmed`: then only what a server had received by
that time counts.

Texts and counters merge when two people change them at the same time. Of other values the document shows one, the same on all devices, and
`conflicts` has the rest:

```swift
for conflict in try await db.conflicts(in: id) { print(conflict.field, conflict.values) }   // the one shown comes first
```

```kotlin
for (conflict in db.conflicts(id)) println("${conflict.field} ${conflict.values}")   // the one shown comes first
```

```rust
for conflict in db.conflicts(&id)? {
    println!("{} {:?}", conflict.field, conflict.values);               // the one shown comes first
}
```

```dart
for (final conflict in await db.conflicts(id)) {
  print('${conflict.field} ${conflict.values}'); // the one shown comes first
}
```

```ts
for (const { field, values } of await db.conflicts(id)) console.log(field, values); // the one shown comes first
```

Setting the field again decides, and the conflict is gone.

### What agents did

A program that acts for somebody, such as an assistant with a language model, signs with the key of that person's device. `asAgent` is the
same database for it: everything written there says that an agent did it, also in a draft, and all members can see that.

```swift
let agent = Agent(via: "mcp", tool: "close_deal", model: "large-1", runId: run)    // run: the same for one request
try await team["deals"].asAgent(agent).update(id, ["state": "won"])

for change in try await team["deals"].history(of: id).changes {
    print(change.date, change.by, change.agent.map { "with \($0.model ?? $0.via)" } ?? "")
}
```

```kotlin
val agent = Agent("mcp", tool = "close_deal", model = "large-1", runId = run)      // run: the same for one request
team["deals"].asAgent(agent).update(id, fieldsOf("state" to "won"))

for (change in team["deals"].history(id).changes) {
    println("${change.date} ${change.by} ${change.agent?.let { "with ${it.model ?: it.via}" } ?: ""}")
}
```

```rust
// run_id: the same for one request
let agent = Agent { tool: Some("close_deal".into()), model: Some("large-1".into()), run_id: Some("7f3a".into()), ..Agent::new("mcp") };
let deals = team.database("deals");
deals.as_agent(&agent).update(&id, &json!({ "state": "won" }))?;

for change in deals.history(&id, 0, 50)?.changes {
    println!("{} {} {:?}", change.date, change.by, change.agent.and_then(|a| a.model));
}
```

```dart
final agent = Agent('mcp', tool: 'close_deal', model: 'large-1', runId: run); // run: the same for one request
await team['deals'].asAgent(agent).update(id, {'state': 'won'});

for (final change in (await team['deals'].history(id)).changes) {
  print('${change.date} ${change.by} ${change.agent?.model ?? ''}');
}
```

```ts
const agent = { via: 'mcp', tool: 'close_deal', model: 'large-1', runId: run }; // run: the same for one request
await team.database('deals').asAgent(agent).update(id, { state: 'won' });

const { changes } = await team.database('deals').history(id);
for (const change of changes) console.log(change.date, change.by, change.agent?.model ?? '');
```

These are short labels, never what somebody asked or what was written. They are what your program says about itself: the signature proves the
device, not the agent. `confirmed` says that the person agreed to this step before.

With a [history of fields](#what-fields-had-and-for-how-long), `agentRuns` lists what agents did in the whole database, one entry for each
request, with the documents and fields it changed:

```swift
let page = try await team["deals"].agentRuns(from: Date.now.addingTimeInterval(-7 * 86_400))
for run in page.runs { print(run.from, run.by, run.model ?? run.via, run.docs.map(\.docId)) }     // the last one first
```

```kotlin
val page = team["deals"].agentRuns(from = Instant.now().minus(Duration.ofDays(7)))
for (run in page.runs) println("${run.from} ${run.by} ${run.model ?: run.via} ${run.docs.map { it.docId }}")   // the last one first
```

```rust
let week = Timestamp::from(SystemTime::now() - Duration::from_secs(7 * 24 * 3600));
let page = team.database("deals").agent_runs(&AgentRunsQuery { range: Some((week, Timestamp::now())), ..Default::default() })?;
for run in page.runs {
    println!("{} {} {:?} {}", run.from, run.by, run.model, run.docs.len());                       // the last one first
}
```

```dart
final page = await team['deals'].agentRuns(from: DateTime.now().subtract(const Duration(days: 7)));
for (final run in page.runs) {
  print('${run.from} ${run.by} ${run.model ?? run.via} ${[for (final d in run.docs) d.docId]}'); // the last one first
}
```

```ts
const { runs, next } = await team.database('deals').agentRuns({ from: new Date(Date.now() - 7 * 86_400_000) });
for (const run of runs) console.log(run.from, run.by, run.model ?? run.via, run.docs.map((d) => d.docId)); // the last one first
```

### What fields had, and for how long

How long was a request open? Who set the price, and what was it in March? For such questions a database has a history index. It is set up
once, for all devices, and also knows what was written before:

```swift
try await team["deals"].setHistorySetup(HistorySetup(fields: ["state", "amount"]))
```

```kotlin
team["deals"].setHistorySetup(HistorySetup(listOf("state", "amount")))
```

```rust
team.database("deals").set_history_setup(Some(&HistorySetup::of(&["state", "amount"])))?;
```

```dart
await team['deals'].setHistorySetup(const HistorySetup(['state', 'amount']));
```

```ts
await team.database('deals').setHistorySetup({ fields: ['state', 'amount'] });
```

`queryHistory` has the values, each with when it came and went and who set it. A time says which ones: all, those of a moment, or those of
a span.

```swift
let deals = team["deals"]
let march = Date.now.addingTimeInterval(-90 * 86_400)
let then = try await deals.queryHistory(.asOf(march), fields: ["state"], where: .field("amount") > 1000)
for row in then.rows { print(row.docId, row.value, row.validFrom, row.by) }

let times = try await deals.durations(of: "state", from: march, to: .now)          // totalMs, avgMs, medianMs … for each state
let ways = try await deals.transitions(of: "state", from: march, to: .now)         // from "open" to "won": 12
let weeks = try await deals.trend(.week, from: march, to: .now, groupBy: "state", totals: ["sum": ["op": "sum", "field": "amount"]])
let people = try await deals.changeStats(by: .author, from: march, to: .now)       // who changed how much
```

```kotlin
val deals = team["deals"]
val march = Instant.now().minus(Duration.ofDays(90))
val then = deals.queryHistory(HistoryTime.asOf(march), fields = listOf("state"), where = field("amount") gt 1000)
for (row in then.rows) println("${row.docId} ${row.value} ${row.validFrom} ${row.by}")

val times = deals.durations("state", march, Instant.now())                         // totalMs, avgMs, medianMs … for each state
val ways = deals.transitions("state", march, Instant.now())                        // from "open" to "won": 12
val sum = fieldsOf("sum" to fieldsOf("op" to "sum", "field" to "amount"))
val weeks = deals.trend(Bucket.week, march, Instant.now(), groupBy = "state", totals = sum)
val people = deals.changeStats(ChangesBy.AUTHOR, march, Instant.now())             // who changed how much
```

```rust
let deals = team.database("deals");
let march = Timestamp::from(SystemTime::now() - Duration::from_secs(90 * 24 * 3600));
let query = HistoryQuery { time: HistoryTime::AsOf(march), filter: Some(field("amount").gt(1000)), ..Default::default() };
for row in deals.query_history(&query)?.rows {
    println!("{} {} {} {}", row.doc_id, row.value, row.valid_from, row.by);
}

let range = HistoryRange::new(march, Timestamp::now());
let times = deals.durations("state", &range)?;                          // total_ms, avg_ms, median_ms … for each state
let ways = deals.transitions("state", &range)?;                         // from "open" to "won": 12
let people = deals.change_stats(ChangesBy::Author, &range, None, None)?;            // who changed how much
let weeks = deals.trend(&TrendQuery { group_by: Some("state".into()), ..TrendQuery::new(range, Bucket::Week) })?;
```

```dart
final deals = team['deals'];
final march = DateTime.now().subtract(const Duration(days: 90));
final then = await deals.queryHistory(time: HistoryTime.asOf(march), fields: ['state'], where: field('amount') > 1000);
for (final row in then.rows) {
  print('${row.docId} ${row.value} ${row.validFrom} ${row.by}');
}

final to = DateTime.now();
final times = await deals.durations('state', from: march, to: to); // totalMs, avgMs, medianMs … for each state
final ways = await deals.transitions('state', from: march, to: to); // from 'open' to 'won': 12
final weeks = await deals.trend(Bucket.week, from: march, to: to, groupBy: 'state');
final people = await deals.changeStats(ChangesBy.author, from: march, to: to); // who changed how much
```

```ts
const deals = team.database('deals');
const march = new Date(Date.now() - 90 * 86_400_000);
const { rows } = await deals.queryHistory({ time: { asOf: march }, fields: ['state'], filter: gt(field('amount'), 1000) });
for (const row of rows) console.log(row.docId, row.value, row.validFrom, row.by);

const range = { from: march, to: new Date() };
const { values } = await deals.durations('state', range); // totalMs, avgMs, medianMs … for each state
const { transitions } = await deals.transitions('state', range); // from 'open' to 'won': 12
const totals = { sum: { op: 'sum', field: 'amount' } };
const { points } = await deals.trend({ ...range, bucket: 'week', groupBy: 'state', totals });
const { stats } = await deals.changeStats('author', range); // who changed how much
```

Filters know only the fields of the setup, and count for the document at that time. The first question reads the whole database once, later
ones only what is new. Times are those of the devices; with `confirmed` in the setup they are those of the server, and what it has not received
yet is missing. Each answer has a `coverage`: `partial` says that there is something the index does not know, such as a time before it
begins.

### Every signed change, for a log

`scanEntries` gives what was written in the order it came to this device, without contents: who signed it, when, and when a server received
it. It is for a program that keeps a log or checks what happens. Keep `next`, and go on there the next time:

```swift
var place = UserDefaults.standard.string(forKey: "log")
while true {
    let page = try await db.scanEntries(since: place)
    for entry in page.entries { print(entry.date, entry.kind, entry.docId, entry.by, entry.receivedAt as Any) }
    place = page.next
    UserDefaults.standard.set(place, forKey: "log")
    if !page.more { break }
}
```

```kotlin
var place = settings.getString("log", null)
do {
    val page = db.scanEntries(place)
    for (entry in page.entries) println("${entry.date} ${entry.kind} ${entry.docId} ${entry.by} ${entry.receivedAt}")
    place = page.next
    settings.edit().putString("log", place).apply()
} while (page.more)
```

```rust
let mut place = std::fs::read_to_string("log-place").ok();
loop {
    let page = db.scan_entries(place.as_deref(), 200)?;
    for entry in &page.entries {
        println!("{} {} {} {} {:?}", entry.date, entry.kind, entry.doc_id, entry.by, entry.received_at);
    }
    std::fs::write("log-place", &page.next)?;
    place = Some(page.next);
    if !page.more {
        break;
    }
}
```

```dart
var place = settings.getString('log');
for (var more = true; more;) {
  final page = await db.scanEntries(since: place);
  for (final entry in page.entries) {
    print('${entry.date} ${entry.kind} ${entry.docId} ${entry.by} ${entry.receivedAt}');
  }
  await settings.setString('log', place = page.next);
  more = page.more;
}
```

```ts
let place = settings.getItem('log') ?? undefined;
for (let more = true; more; ) {
  const page = await db.scanEntries({ since: place });
  for (const entry of page.entries) console.log(entry.date, entry.kind, entry.docId, entry.by, entry.receivedAt);
  settings.setItem('log', (place = page.next));
  more = page.more;
}
```

An entry without the time of a server comes again when it has one. To pass on the documents themselves, take
[what changed](#what-changed-since).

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

**Use `edit` to change something inside of an object, a list or a text.** The table is about that. `update` replaces whole fields: if Anna and
Ben both give a new `cast`, a new list of `tags` or a new short title, one of the two versions is gone, without a word. It is right for a
date, a number, yes or no, and for a value that belongs together.

<!-- for swift,kotlin,jvm,rust -->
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

```rust
#[derive(Serialize, Deserialize)]
struct Film {
    title: String,
    state: Atomic,                                                      // also Atomic<State> for an enum
    likes: Counter,
    released: Timestamp,
}
```

```dart
await films.create({'title': 'Sea', 'state': atomic('planned'), 'likes': counter(), 'released': DateTime.now()});
```

```ts
await films.create({ title: 'Sea', state: atomic('planned'), likes: counter(), released: new Date() });
```

`edit` says what changed, not how the result looks. It takes several changes at once, and either all of them are saved or none:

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

```rust
films.edit(&id, |film| {
    film.add("likes", 1);
    film.append("tags", ["blue"]);
    film.set(json!(["cast", "lead"]), "Eva");
})?;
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

```rust
if let Some(seen) = films.text(&id, "notes")? {                         // .text, or .spans with formatting
    let new_text = editor(&seen.text);
    films.edit_since(&id, &seen, |film| _ = film.write("notes", &new_text))?;
}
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

| | Swift | Kotlin | Dart | TypeScript | Rust |
|---|---|---|---|---|---|
| Add a file from disk | `addFileFrom(url, to: doc, mimeType:)` | `addFileFrom(doc, file, mimeType)` | `addFileFrom(doc, path, …)` | `addFileFrom(doc, path, …)` | `add_file_from(doc, path, mime_type)` |
| Add what is in memory | `addFile(data, to: doc, …)` | `addFile(doc, bytes, …)` | `addFile(doc, bytes, …)` | `addFile(doc, blob, …)` | `add_file(doc, name, mime_type, bytes)` |
| Add what comes piece by piece | `addFileStream(pieces, to: doc, …)` | `addFileStream(doc, pieces, …)` | `addFileStream(doc, pieces, …)` | `addFileStream(doc, pieces, …)` | `add_file_stream(doc, name, mime_type, reader)`, `write_file(…)` |
| Add more at the end | `appendToFile(id, of: doc, pieces)` | `appendToFile(doc, id, pieces)` | `appendToFile(doc, id, pieces)` | `appendToFile(doc, id, pieces)` | `append_to_file(doc, id, reader)` |
| Read all of it | `readFile(id, of: doc)` | `readFile(doc, id)` | `readFile(doc, id)` | `readFile(doc, id)` | `read_file(doc, id)` |
| Read here and there | `openFile(id, of: doc).read(at:count:)` | `openFile(doc, id).read(start, count)` | `openFile(doc, id).read(start, count)` | `(await openFile(doc, id)).read(start, count)` | `open_file(doc, id)?.read_at(start, count)` |
| Read piece by piece | `openFile(id, of: doc).pieces()` | `openFile(doc, id).pieces()` | `openFile(doc, id).pieces()` | `(await openFile(doc, id)).pieces()` | `open_file(doc, id)?`, which has `Read` and `Seek` |

Bytes in the middle of a file cannot be replaced. Add the new version and remove the old one; the history of the document still has both.

### A photo

```swift
let trips = team["trips"]
let trip = try await trips.create(["title": "Lisbon"])
let id = try await trips.addFile(jpeg, to: trip, name: "tram.jpg", mimeType: "image/jpeg")

// On every device after a sync:
for file in try await trips.files(of: trip) { print(file.fileName, file.size) }
let image = UIImage(data: try await trips.readFile(id, of: trip))
```

<!-- for kotlin -->
```kotlin
val id = trips.addFileStream(trip, piecesOf { contentResolver.openInputStream(uri)!! }, "image/jpeg", "tram.jpg")
val bytes = trips.readFile(trip, id)
val image = BitmapFactory.decodeByteArray(bytes, 0, bytes.size)
```
<!-- end -->
<!-- for jvm -->
```kotlin
val id = trips.addFileFrom(trip, File("tram.jpg"), "image/jpeg")
val bytes = trips.readFile(trip, id)
val image = ImageIO.read(bytes.inputStream())
```
<!-- end -->

```rust
let id = trips.add_file_from(&trip, "tram.jpg", "image/jpeg")?;
let bytes = trips.read_file(&trip, &id)?;
trips.save_file(&trip, &id, "copy.jpg")?;                               // to the disk, not encrypted there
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
<!-- for node -->
```ts
const id = await trips.addFileFrom(trip, 'tram.jpg', { fileName: 'tram.jpg', mimeType: 'image/jpeg' });
const bytes = await trips.readFile(trip, id);
await trips.saveFile(trip, id, 'copy.jpg'); // to the disk, not encrypted there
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
try await trips.addFileStream(bytes.inPieces(), to: trip, name: "map.pdf", mimeType: "application/pdf")
```

```kotlin
trips.addFileStream(trip, piecesOf { URL(address).openStream() }, "application/pdf", "map.pdf")
```

```rust
// `answer`: anything that can be read, here from a library for HTTP such as `ureq` or `reqwest::blocking`
trips.add_file_stream(&trip, "map.pdf", "application/pdf", answer)?;

// In an async program, piece by piece:
let file = trips.write_file(&trip, "map.pdf", "application/pdf")?;
while let Some(piece) = next_piece() {
    file.write(piece)?;                                                 // waits for the disk, so nothing piles up
}
let id = file.finish()?;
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
<!-- for node -->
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

<!-- for swift,kotlin,jvm,rust -->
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

let film = Film(try await trips.openFile(id, of: trip), type: .mpeg4Movie)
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

```rust
let mut film = trips.open_file(&trip, &id)?;
film.seek(SeekFrom::Start(1_000_000))?;                                 // it has `Read` and `Seek`, for decoders and parsers
let mut buffer = [0; 4096];
let n = film.read(&mut buffer)?;

let part = film.read_at(range.start, range.end - range.start)?;         // for a request for a range, from several threads at once
```

<!-- for dart -->
Players take a path or an address. Save the file with `saveFile(trip, id, path)`, or let a small `HttpServer` on the device
answer range requests with `read(start, count)`.
<!-- end -->
<!-- for react-native -->
Players take a path or an address. Save the file with `saveFile(trip, id, path)` and delete it afterwards; it is not encrypted there.
<!-- end -->
<!-- for node -->
A server answers a request for a range with only those bytes. `pieces()` can go straight into a response:

```ts
const film = await trips.openFile(trip, id);
const part = await film.read(start, end - start);
await pipeline(Readable.from(film.pieces()), response); // of node:stream and node:stream/promises
```
<!-- end -->
<!-- for web -->
`fileAsBlob(trips, trip, file)` makes a `Blob`, and `URL.createObjectURL` an address for `<video>`, which can then go to any place in it.
<!-- end -->

### A recording that grows

```swift
let id = try await trips.addFile(Data(), to: trip, name: "track.gpx", mimeType: "application/gpx+xml")
try await trips.appendToFile(id, of: trip, AsyncStream { $0.yield(points); $0.finish() })   // points is a Data
```

```kotlin
val id = trips.addFile(trip, ByteArray(0), "application/gpx+xml", "track.gpx")
trips.appendToFile(trip, id, flowOf(points.encodeToByteArray()))
```

```rust
let id = trips.add_file_stream(&trip, "track.gpx", "application/gpx+xml", std::io::empty())?;
trips.append_to_file(&trip, &id, points.as_bytes())?;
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

## Your data on the device

In short: SQLite files with SQLCipher, in a directory of your choice, with keys that the password opens.

### Where it is

<!-- for swift,kotlin,jvm,dart,react-native,rust,node -->
Everything of a tenant is in the directory that you name in `create`, `open` or `askToJoin`, and nowhere else. MindooDB has no place of its
own. Take one that belongs to your app and that the system does not clean up:
<!-- end -->
<!-- for swift -->
`URL.applicationSupportDirectory`. On an iPhone that is `Library/Application Support` in the container of the app, on a Mac the same in
`~/Library/Containers/<app>/Data` for an app with a sandbox, otherwise in your home directory. Not `cachesDirectory`, which the system
empties, and not `documentsDirectory`, which people may see in Files.
<!-- end -->
<!-- for kotlin -->
`filesDir`, which is `/data/data/<package>/files`. Not `cacheDir`, which the system empties, and not external storage.
<!-- end -->
<!-- for jvm,rust,node -->
`~/Library/Application Support/<app>` on a Mac, `%APPDATA%\<app>` on Windows, `~/.local/share/<app>` or for a service `/var/lib/<app>` on
Linux. A disk of this computer, not one in the network. Only one process may use the directory at a time, with one `Tenant` object.
<!-- end -->
<!-- for dart -->
`getApplicationSupportDirectory()`. That is `Library/Application Support` in the container of the app on iOS and macOS, and
`/data/data/<package>/files` on Android. Not a temporary directory, which the system empties.
<!-- end -->
<!-- for react-native -->
the directory for documents or support files of your library for files. That is in the container of the app on iOS, and
`/data/data/<package>/files` on Android. Not the one for caches, which the system empties.
<!-- end -->
<!-- for web -->
Everything is in the *origin private file system* of the browser, in a directory `mindoodb` that only pages of your address can read.
People do not see it among their files. The names of the files in it are not those below, because the browser keeps a fixed set of them open; the name you
give in `create` and `open` tells tenants apart in there. "Clear site data" deletes it.
<!-- end -->

```text
team/
  account.json            the person's name and private keys, the address of the server
  keys.bag                the keys with which documents are encrypted
  data/<database>/
    docs/store.db         the documents, as a chain of changes
    attachments/store.db  files, in pieces; large ones beside it in blobs/
    *.cache               made from the documents: rows for queries, words, history
  data/views.cache        rows of views
```

A few smaller files come and go. A `.cache` can always be made again from the store.

### In which format

The files are [SQLite](https://sqlite.org), and encrypted with [SQLCipher](https://www.zetetic.net/sqlcipher/) (format 4, AES with 256
bits). Both are in the library; your app needs neither. What is in them is encrypted a second time: each document and file with AES-256-GCM
and a key of the tenant, as it goes to the server and to other people. So the server never gets a document it could read.

| File | Encrypted with |
|---|---|
| private keys in `account.json`, `keys.bag` | a key made from the password (PBKDF2 with SHA-256, 310,000 rounds, then AES-256-GCM) |
| `store.db`, `*.cache` | SQLCipher, with a key made from the person's private signing key on this device (HKDF) |
| `documents.cache` | plain SQLite, but each value in it with AES-256-GCM and a key made in the same way |
| documents and files in a store | the keys in `keys.bag` |

So the password opens the private keys, and these open everything else. Every device of a person has a signing key of its own, therefore
the files of one device are of no use on another.

Without the password somebody with the files still sees: the names of the databases, how large they are, ids of documents, the person's
name and the address of the server.

Leave the files to MindooDB. Another program that writes to them would break the chain of signed changes, and their layout may change with
a version.

<!-- for rust -->
`Tenant::choose_storage`, called before `create` or `askToJoin`, can also keep the store without SQLCipher, as `Storage::Plain` or
`Storage::Files`, so that programs with the npm package
`mindoodb` can open it too. Documents and files are encrypted then as well, but their ids, times and
authors can be read.
<!-- end -->
<!-- for swift,kotlin,jvm,dart,react-native,node -->
`create` and `askToJoin` can also keep the store without SQLCipher (`storage`, *plain* or *files*), so that programs with the npm package
`mindoodb` can open it too. Documents and files are encrypted then as well, but their ids, times and authors can be read.
<!-- end -->

### The password

```swift
try await team.changePassword(from: old, to: another)
```

```kotlin
team.changePassword(old, another)
```

```rust
team.change_password(&old, &another)?;
```

```dart
await team.changePassword(from: old, to: another);
```

```ts
await team.changePassword({ from: old, to: another });
```

This takes a moment, however much data there is, because only `account.json` and `keys.bag` are written again. The tenant stays open. If the
app is ended in the middle of it, either the old or the new password is right, never neither.

- **It is only for this device.** Each device has its own password; the others and the server do not learn of the change.
- **It protects from now on.** The keys behind the password stay the same. Who has a copy of the files from before and the old password can
  still open that copy. It does not lock out a lost device either; an administrator has to
  [remove that device](#groups-rights-and-people-who-leave).
- **Nobody can reset it.** Without the password the data on this device is lost. If others have the tenant too, delete the directory and
  join again; another device of yours can [let this one in](#another-device-of-your-own). If this was the only device,
  everything is lost, also what is on a server, because nobody else has the keys.
<!-- for swift,kotlin,jvm,dart,react-native,rust,node -->
- **When your app makes the password itself**, save the new one next to the old one first, then change it, then delete the old one. After a
  crash try both.
- **If you want people to type one**, ask for it at the start and give it to `open`, which fails if it is wrong. Better still, keep a random
  one in the keychain or keystore behind Face ID or a fingerprint.
<!-- end -->

### Backups, and deleting it

<!-- for swift -->
The system puts Application Support into backups, but a password in the keychain with `…ThisDeviceOnly` stays on the device. On a new
iPhone the files would be there and could not be opened. Leave them out, as the example does; the new iPhone joins as
[another device](#another-device-of-your-own):

```swift
var values = URLResourceValues()
values.isExcludedFromBackup = true
var place = directory   // after `create` or `askToJoin`
try place.setResourceValues(values)
```
<!-- end -->
<!-- for kotlin,dart,react-native -->
Android puts the files of an app into its backup, but the key in the keystore stays on the device. On a new phone the files would be there
and could not be opened. So set `android:allowBackup="false"` in the manifest, as the example does, or leave the directory out with
[backup rules](https://developer.android.com/identity/data/autobackup). The new phone joins as
[another device](#another-device-of-your-own).

<!-- end -->
<!-- for jvm,rust,node -->
Copy the directory while no program uses it, so that all files are of the same moment. The copy needs the password. Do not go on with it
on a second computer at the same time: that one joins as [another device](#another-device-of-your-own).
<!-- end -->
<!-- for dart,react-native -->
On iOS the same happens with Application Support and an entry of the keychain that is only for this device. There the attribute
`isExcludedFromBackup` leaves the directory out.
<!-- end -->
<!-- for web -->
Browsers have no backup of this data. What was synced comes back from the server after joining again.
<!-- end -->

What nobody synced is only here. If it matters, sync.

### Which databases are here, and deleting them

`databases` names the databases that this device has something of, each with the number of changes that are not on the server yet. The server
may have more. `deleteDatabase` takes one off the device, to make room or because somebody no longer needs it here:

```swift
for database in try await team.databases() { print(database.name, database.unsent) }
try await team.deleteDatabase("films")
```

```kotlin
for (database in team.databases()) println("${database.name} ${database.unsent}")
team.deleteDatabase("films")
```

```rust
for database in team.databases()? {
    println!("{} {}", database.name, database.unsent);
}
team.delete_database("films", false)?;                                  // true: also what was not sent
```

```dart
for (final database in await team.databases()) {
  print('${database.name} ${database.unsent}');
}
await team.deleteDatabase('films');
```

```ts
for (const { name, unsent } of await team.databases()) console.log(name, unsent);
await team.deleteDatabase('films');
```

- **Only this device forgets it.** The server and everybody else keep the database. To delete documents for everybody, use `delete`.
- **Its files go too**, and what [drafts](#drafts) changed in it.
- **It stays away.** `sync` leaves it out from then on, until you name it there or write to it.
- **Nothing is lost by accident.** With unsent changes it fails. Sync first, or say `unsentToo`. A change that the server refused in a
  sync no longer counts as unsent.
- `directory` and `userdirectory`, which say who belongs to the tenant, cannot be deleted alone and are not in the list.

`deleteFromDevice` deletes the whole tenant here, with the keys, for example when somebody signs out:

```swift
try await team.deleteFromDevice()
```

```kotlin
team.deleteFromDevice()
```

```rust
team.delete_from_device(false)?;                                        // true: anyway
```

```dart
await team.deleteFromDevice();
```

```ts
await team.deleteFromDevice();
team.close();
```

Afterwards the device has to join again, as a new one. This fails, too, if there are unsent changes. It also fails on a device
that alone has the administrator's key, as the one that founded the tenant until `adminKey.share` was called: without the key nobody can let
others in any more. `anyway` deletes it all the same. Your own files in the directory stay.

If nobody knows the password any more, `Tenant.delete` takes the directory and needs none. It does not ask about unsent changes.
