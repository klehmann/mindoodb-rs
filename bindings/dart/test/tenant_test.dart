import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:mindoodb/mindoodb.dart';
import 'package:test/test.dart';

void main() {
  late Directory dir;
  setUpAll(() => Tenant.load(library: Platform.environment['MINDOODB_LIBRARY'] ?? 'native/macos_arm64/libmindoodb_dart.dylib'));
  setUp(() => dir = Directory.systemTemp.createTempSync('mindoodb'));
  tearDown(() => dir.deleteSync(recursive: true));
  final fails = throwsA(anything);

  test('everything on one device', () async {
    final at = '${dir.path}/t';
    expect(Tenant.exists(at), isFalse);
    final team = await Tenant.create(at, id: 'team', name: 'cn=anna/o=team', password: 'secret');
    expect((Tenant.exists(at), team.id, team.isAdmin, team.server), (true, 'team', true, null));
    final people = team['people'];
    final ada = await people.create({'name': 'Ada', 'country': 'Spain', 'age': 36});
    await people.create({'name': 'Ben', 'country': 'Spain', 'age': 40});
    await people.create({'name': 'Cleo', 'country': 'France', 'age': 39});
    expect((await people.document(ada))!['name'], 'Ada');
    expect(await people.document('nobody'), isNull);
    final byName = {
      'sortBy': [{'field': 'name'}],
      'fields': ['name'],
    };
    List<Object?> names(List<Doc> rows) => [for (final r in rows) r.fields['name']];
    expect(names(await people.query(byName)), ['Ada', 'Ben', 'Cleo']);
    await expectLater(people.query({'filter': {'no': 'expression'}}), fails);

    // A list on the screen.
    final seen = Completer<void>();
    final list = people.observe(byName).listen((rows) {
      if (names(rows).last == 'Zoe' && !seen.isCompleted) seen.complete();
    });
    await people.update(ada, {'name': 'Zoe'});
    await seen.future.timeout(const Duration(seconds: 10));
    await list.cancel();

    final design = {
      'columns': [
        {'name': 'country', 'isCategory': true, 'sorting': 'ascending'},
        {'name': 'name', 'sorting': 'ascending'},
        {'name': 'age', 'totalMode': 'sum'},
      ],
    };
    final closed = await people.view(design, named: 'by country');
    expect([for (final r in closed.rows) r.value], ['France', 'Spain']);
    expect(closed.rows[1].totals['age'], 76);
    final open = await people.view(design, named: 'by country', page: ViewPage(toggled: {closed.rows[1].entry}));
    expect([for (final r in open.rows) r.place], ['1', '2', '2.1', '2.2']);
    expect((open.rows[1].isOpen, open.next), (true, null));

    await people.enableSearch(['name']);
    expect([for (final h in await people.search('zo')) h.id], [ada]);
    final changes = (await people.history(ada)).changes;
    final first = changes[changes.length - 2];
    expect((first.by, (await people.documentAfter(ada, first))!['name']), ('cn=anna/o=team', 'Ada'));
    await people.restore(ada, first);
    expect((await people.document(ada))!['name'], 'Ada');

    final file = await people.addFile(ada, utf8.encode('hello'), fileName: 'a.txt', mimeType: 'text/plain');
    expect([for (final f in await people.files(ada)) (f.fileName, f.size)], [('a.txt', 5)]);
    expect(await people.readFileRange(ada, file, 1, 3), Uint8List.fromList(utf8.encode('el')));
    await people.saveFile(ada, file, '${dir.path}/copy');
    expect(File('${dir.path}/copy').readAsStringSync(), 'hello');
    await team.pause();
    team.close();
  });

  test('wrong password', () async {
    final at = '${dir.path}/t';
    (await Tenant.create(at, id: 'team', name: 'cn=anna/o=team', password: 'secret', storage: Storage.files)).close();
    await expectLater(Tenant.open(at, password: 'wrong'), fails);
    (await Tenant.open(at, password: 'secret')).close();
    await expectLater(Tenant.askToJoin('${dir.path}/u', link: 'nonsense', name: 'x', password: 'y', device: 'z'), fails);
  });
}
