// ignore_for_file: unused_local_variable, avoid_print
import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:mindoodb/mindoodb.dart';
import 'package:test/test.dart';

// Flutter is not there in `dart test`.
class Image {
  Image.memory(this.bytes);
  final Uint8List bytes;
}

class CircularProgressIndicator {
  const CircularProgressIndicator();
}

class AsyncSnapshot<T> {
  AsyncSnapshot(this.data);
  final T? data;
  bool get hasData => data != null;
}

final shown = <Object>[];

class FutureBuilder<T> {
  FutureBuilder({required Future<T> future, required Object Function(Object? context, AsyncSnapshot<T> snapshot) builder}) {
    shown.add(builder(null, AsyncSnapshot<T>(null)));
    future.then((value) => shown.add(builder(null, AsyncSnapshot<T>(value))));
  }
}

void setState(void Function() change) => change();
late Directory root;
Future<Directory> getApplicationSupportDirectory() async => root;
double bar = 0;
final lists = <int>[];
var hasButton = false;
void showList(List<Doc> rows) => lists.add(rows.length);
void showEditButton() => hasButton = true;
Future<bool> userConfirmed(String device, String code) async => device.isNotEmpty && code.isNotEmpty;

Future<void> until(String what, FutureOr<bool> Function() done) async {
  for (var i = 0; i < 200; i++) {
    if (await done()) return;
    await Future<void>.delayed(const Duration(milliseconds: 100));
  }
  throw StateError('not in time: $what');
}

Future<void> wait(int ms) => Future.delayed(Duration(milliseconds: ms));

void main() => test('the snippets', timeout: const Timeout(Duration(minutes: 3)), () async {
  final environment = Platform.environment;
  final server = environment['MINDOODB_SERVER_URL']!;
  final identityFile = File(environment['MINDOODB_SERVER_USER']!).readAsStringSync();
  final identityPassword = environment['MINDOODB_SERVER_PASSWORD']!;
  const password = 'secret';
  root = Directory.systemTemp.createTempSync('mindoodb');
  addTearDown(() => root.deleteSync(recursive: true));
  Future<List<Object?>> titles(Database db) async => [for (final row in await db.query()) row['title']];

  {
    //@ create
    //@@ Tenant.load() ==> Tenant.load(library: environment['MINDOODB_LIBRARY'])
    expect(team.isAdmin, isTrue);
    team.close();
  }
  var opened = false;
  {
    final directory = '${root.path}/team';
    //@ open
    //@@ \n} ==> \n  opened = team.isAdmin;\n  team.close();\n}
  }
  expect(opened, isTrue);
  final team = await Tenant.open('${root.path}/team', password: password);
  {
    //@ publish
  }
  await team['shopping'].create({'title': 'Milk'});
  await team.sync(['shopping']);
  var theLink = '';
  {
    //@ invite
    theLink = link;
  }
  {
    final directory = '${root.path}/ben', link = theLink;
    //@ ask
    expect([for (final r in await team.joinRequests()) r.code], [code]);
  }
  {
    //@ approve
    expect(await team.joinRequests(), isEmpty);
  }
  final Tenant ben;
  {
    final directory = '${root.path}/ben';
    //@ enter
    ben = team!;
  }
  expect(await titles(ben['shopping']), ['Milk']);
  final Tenant carla;
  {
    final directory = '${root.path}/carla';
    //@ request
    //@@ Ben Miller ==> Carla Jones
    carla = bens!;
    expect(await carla.isApproved(), isTrue);
  }
  var theSheet = '';
  {
    final directory = '${root.path}/tablet', phone = team;
    //@ device
    expect(await tablet!.isApproved(), isTrue);
    expect([for (final d in await phone.ownDevices()) d.label], ["Anna's tablet"]);
    void printPage(String code) => theSheet = code;
    //@ shareAdminKey
    await tablet.sync();
    //@ openAdminKey
    //@@ // On the phone, after a sync. ==> await phone.sync();\n//
    //@@ // On the tablet, after a sync: ==> await tablet.sync();
    expect((await tablet.adminKey.state()).access, AdminAccess.open);
    await tablet.sync();
    await phone.sync();
    tablet.close();
  }
  await team.adminKey.open(theSheet);
  {
    final phone = team;
    //@ removeDevice
    expect(await phone.ownDevices(), isEmpty);
  }
  {
    final anna = team;
    for (final t in [carla, ben, anna]) {
      await t.sync(); // brings the public keys of the two
    }
    //@ contacts
    //@@ 'Cleo Jones/Acme', 'Dora Lee/Acme' ==> 'Carla Jones/Acme'
    await carla.sync();
    await ben.sync();
    final first = await ben.recovery.help('Anna Smith/Acme'), second = await carla.recovery.help('Anna Smith/Acme');
    final textOfBen = first.text, passwordOfBen = first.password, textOfCleo = second.text, passwordOfCleo = second.password;
    final directory = '${root.path}/back';
    //@ comeBack
    expect(await back!.isApproved(), isTrue);
    back.close();
    await team.sync();
  }
  {
    await Future<void>.delayed(const Duration(seconds: 62));
    const sheetPassword = 'my first school';
    final pages = <String>[];
    void printPage(String code) => pages.add(code);
    var printedCode = theSheet;
    final String sheetText;
    {
      final anna = team, directory = '${root.path}/fromSheet';
      //@ recoverySheet
      sheetText = pages.removeLast();
      expect(await back!.isApproved(), isTrue);
      back.close();
    }
    await team.sync();
    // Two came back that nobody uses. `share` would ask about them. The other ones here are the rescue devices.
    for (final d in await team.ownDevices()) {
      if (d.label.startsWith("Anna's new")) await team.removeOwnDevice(d);
    }
    Future<String> device(String at, String label) =>
        Tenant.requestToJoin('${root.path}/$at', name: 'Anna Smith/Acme', password: password, device: label);
    final server = environment['MINDOODB_SERVER_URL']!;
    await team.addOwnDevice(await device('tablet2', "Anna's tablet"));
    final tablet = (await Tenant.enter('${root.path}/tablet2', password: password, server: server))!;
    await tablet.sync();
    {
      //@ openWithSheet
      expect((await tablet.adminKey.state()).access, AdminAccess.locked);
    }
    final phone = team;
    await phone.adminKey.lock();
    {
      final request = await device('laptop', "Anna's laptop");
      //@ laterDevice
      expect(devices.contains("Anna's laptop") && pages.isEmpty, isTrue);
    }
    await phone.adminKey.lock();
    {
      //@ lostDevice
      expect(sheet.devices.contains("Anna's laptop") && !sheet.devices.contains("Anna's tablet"), isTrue);
      printedCode = sheet.code;
    }
    await expectLater(tablet.sync(), throwsA(anything));
    {
      final directory = '${root.path}/lost';
      AdminAccess? access;
      //@ adminBack
      //@@ open(printedCode); ==> open(printedCode);\n  access = (await phone.adminKey.state()).access;\n  phone.close();
      expect(access, AdminAccess.open);
    }
    tablet.close();
    await team.sync();
    await team.adminKey.open(printedCode);
  }

  {
    //@ write
    expect((note?['title'], (await notes.document(id))?['done']), ('Milk', true));
  }
  {
    final films = team['films'], id = await films.create({'title': 'The Sea'});
    //@ edit
    final film = (await films.document(id))!;
    expect((film['likes'], (film['tags'] as List).single, (film['cast'] as Map)['lead']), (1, 'blue', 'Eva'));
  }
  {
    final notes = team['live'];
    await notes.create({'title': 'Milk', 'done': false});
    //@ live
    //@@ // later ==> await until('the first list', () => lists.length == 1);\nawait notes.create({'title': 'Bread', 'done': false});\nawait until('the second list', () => lists.last == 2);
    expect(lists.first, 1);
  }
  {
    await ben['shopping'].create({'title': 'Tea'});
    await ben.sync(['shopping']);
    //@ sync
    expect((bar, result.received > 0, (await titles(team['shopping'])).length), (1.0, true, 2));
    await wait(1000);
    await ben['shopping'].create({'title': 'Jam'});
    await ben.sync(['shopping']);
    await until('the news of the server', () async => (await titles(team['shopping'])).length == 3);
  }
  {
    final trips = team['trips'], trip = await trips.create({'title': 'Lisbon'});
    final picked = File('${root.path}/picked.jpg')..writeAsStringSync('a picture');
    final photo = trips.addFileFrom(trip, picked.path, fileName: 'a.jpg', mimeType: 'image/jpeg').then((id) => trips.readFile(trip, id));
    //@ files
    await until('the picture', () => shown.length == 2);
    expect((shown.first is CircularProgressIndicator, String.fromCharCodes((shown.last as Image).bytes)), (true, 'a picture'));
    expect(String.fromCharCodes(await trips.readFile(trip, id)), 'a picture');
  }
  {
    final id = await team['deals'].create({'state': atomic('open'), 'amount': 2000});
    const run = 'r1';
    //@ agents
    expect([for (final c in (await team['deals'].history(id)).changes) c.agent], [null, agent]);
    //@ fieldHistory
    expect((then.rows.length, times.values.length, ways.transitions.length, weeks.points.last.count), (0, 2, 2, 1));
    expect(people.stats.single.changes, 1);
    expect((await deals.agentRuns()).runs.single.runId, 'r1');
  }
  {
    final id = await team['products'].create({'title': 'Pen', 'price': 10});
    //@ drafts
    expect((await team['products'].document(id))?['price'], 12);
  }
  {
    final db = team['cinema'];
    for (final (title, likes) in [('The Sea', 1), ('Deep sea', 12), ('By the sea', 30), ('Land', 40)]) {
      await db.create({'title': title, 'likes': likes});
    }
    //@ query
    expect([for (final film in films) film['title']], ['By the sea', 'Deep sea']);
  }
  {
    for (final amount in [1, 3]) {
      await team['orders'].create({'region': 'North', 'amount': amount});
    }
    //@ aggregate
    expect((sales['groups'] as List).single['totals'], {'revenue': 4, 'average': 2});
  }
  {
    final db = team['papers'];
    await db.create({'title': 'Invoice 1', 'open': true});
    await db.create({'title': 'Letter', 'text': 'with an invoice', 'open': false});
    await db.create({'title': 'Card', 'open': true});
    //@ search
    expect((hits.length, open.single['title']), (2, 'Invoice 1'));
  }
  {
    final people = team['people'];
    for (final (name, country, age) in [('Eva', 'France', 30), ('Luc', 'France', 40), ('Ana', 'Spain', 20)]) {
      await people.create({'name': name, 'country': country, 'age': age});
    }
    //@ view
    expect([for (final row in closed.rows) (row.value, row.totals['age'])], [('France', 70.0), ('Spain', 20.0)]);
    expect((open.rows.length, open.rows.last.values['name']), (3, 'Ana'));
    //@ rows
    expect(page.rows.length, 5);
  }
  {
    final customer = await team['customers'].create({'name': 'Acme'});
    final invoice = await team['invoices'].create({'type': 'invoice', 'customer': customer});
    await team['invoices'].create({'type': 'line', 'invoice': invoice});
    //@ related
    expect((found.length, found[0].includes!['customer']['fields']['name'], (found[0].includes!['lines'] as List).length), (1, 'Acme', 1));
  }
  {
    final db = team['meaning'], numbers = Float32List.fromList([1, 0, 0.5]), question = Float32List.fromList([1, 0.1, 0.4]);
    //@ near
    expect((found.single['title'], found.single.nearness! > 0.9), ('Sea', true));
  }
  {
    final db = team['map'];
    await db.create({'title': 'Tower', 'lat': 52.5208, 'lng': 13.4094});
    await db.create({'title': 'Open', 'open': true, 'lat': 52.521, 'lng': 13.41});
    //@ map
    expect((near.single['title'], onMap.length), ('Open', 2));
  }
  {
    final db = team['past'], id = await db.create({'title': 'Milk', 'open': true});
    await wait(30);
    final mark = DateTime.now();
    await wait(30);
    await db.update(id, {'title': 'Ruined'});
    {
      //@ history
      expect((history.changes.length, more), (2, null));
      final change = history.changes.first;
      await db.delete(id);
      {
        //@ version
        expect(before?['title'], 'Milk');
      }
      //@ restore
      expect((await db.document(id))?['title'], 'Milk');
    }
    await db.update(id, {'title': 'Ruined again'});
    //@ timeTravel
    //@@ DateTime.now().subtract(const Duration(days: 1)) ==> mark
    expect(then.single['title'], 'Milk');
    //@ bringBack
    expect((await db.document(id))?['title'], 'Milk');
  }
  {
    final notes = team['notes'];
    await carla.sync(); // brings her public key
    await team.sync();
    {
      //@ readers
      expect(people?.length, 3);
      await team.sync(['notes']);
      for (final reader in [ben, carla]) {
        await reader.sync(['notes']);
        expect((await reader['notes'].document(id))?['title'], 'Salaries');
      }
    }
    final note = (await notes.query()).firstWhere((row) => row['title'] == 'Milk');
    //@ rights
    expect(hasButton, isTrue);
    for (final (reader, may) in [(ben, true), (carla, false)]) {
      await reader.sync(['notes']);
      expect(await reader['notes'].can(AccessOperation.change, id: note.id), may);
    }
    //@ leave
    await expectLater(ben.sync(), throwsA(anything));
    await carla.sync();
  }
  for (final t in [team, ben, carla]) {
    t.close();
  }
  {
    var count = 0;
    root = Directory('${root.path}/quick')..createSync();
    //@ quickstart
    //@@ Tenant.load() ==> Tenant.load(library: environment['MINDOODB_LIBRARY'])
    //@@ print(items.length) ==> count = items.length
    await until('the list of the quickstart', () => count == 1);
    root = root.parent;
  }
  print('SNIPPETS ALL RAN');
});
