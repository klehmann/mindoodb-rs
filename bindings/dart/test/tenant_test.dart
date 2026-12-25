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
    final team = await Tenant.create(at, label: 'Our team', name: 'anna/team', password: 'secret');
    expect((Tenant.exists(at), team.id.length, team.isAdmin, team.server), (true, 24, true, null));
    expect(await team.label(), 'Our team');
    await expectLater(Tenant.create('$at-x', label: 'x', name: 'cn=anna', password: 'secret'), fails);
    final people = team['people'];
    final ada = await people.create({'name': 'Ada', 'country': 'Spain', 'age': 36});
    await people.create({'name': 'Ben', 'country': 'Spain', 'age': 40});
    await people.create({'name': 'Cleo', 'country': 'France', 'age': 39});
    expect((await people.document(ada))!['name'], 'Ada');
    expect(await people.document('nobody'), isNull);
    const byName = [Sort.ascending('name')];
    List<Object?> names(List<Doc> rows) => [for (final r in rows) r.fields['name']];
    expect(names(await people.query(sortBy: byName)), ['Ada', 'Ben', 'Cleo']);
    await expectLater(people.query(more: {'filter': {'no': 'expression'}}), fails);

    final grown = (field('age') > 36) & (field('country').equals('Spain') | field('name').contains('cl'));
    expect(names(await people.query(where: grown, sortBy: const [Sort.descending('age')], limit: 5)), ['Ben', 'Cleo']);
    expect(names(await people.query(where: ~grown)), ['Ada']);
    expect(names(await people.query(where: field('name').isOneOf(['Ada', 'Eve']))), ['Ada']);

    // A list on the screen.
    final seen = Completer<void>();
    final list = people.observe(sortBy: byName).listen((rows) {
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
    (await Tenant.create(at, label: 'Our team', name: 'anna/team', password: 'secret', storage: Storage.files)).close();
    await expectLater(Tenant.open(at, password: 'wrong'), fails);
    (await Tenant.open(at, password: 'secret')).close();
    await expectLater(Tenant.askToJoin('${dir.path}/u', link: 'nonsense', name: 'x', password: 'y', device: 'z'), fails);
  });

  test('files in pieces', () async {
    final team = await Tenant.create('${dir.path}/t', label: 'Films', name: 'Anna Smith/Acme', password: 'secret');
    final films = team['films'];
    final film = await films.create({'title': 'Sea'});
    final all = Uint8List.fromList([for (var i = 0; i < 900000; i++) i * 7 ~/ 5 % 256]);
    Stream<List<int>> camera(int from, int to) async* {
      for (var at = from; at < to; at += 50000) {
        yield all.sublist(at, at + 50000);
      }
    }

    final id = await films.addFileStream(film, camera(0, 700000), fileName: 'sea.mp4', mimeType: 'video/mp4');
    await films.appendToFile(film, id, camera(700000, 900000));
    Stream<List<int>> broken() async* {
      yield* camera(0, 700000);
      throw StateError('no camera');
    }

    await expectLater(films.addFileStream(film, broken(), fileName: 'half.mp4', mimeType: 'video/mp4'), throwsStateError);
    expect([for (final f in await films.files(film)) f.fileName], ['sea.mp4']);

    final file = await films.openFile(film, id);
    expect(file.size, 900000);
    expect(await file.read(262100, 100), all.sublist(262100, 262200));
    expect(((await file.read(899990, 100)).length, (await file.read(900000, 1)).length), (10, 0));
    expect([await for (final piece in file.pieces(100000)) ...piece], all.sublist(100000));
    file.close();
    team.close();
  });

  test('kinds of values', () async {
    final team = await Tenant.create('${dir.path}/t', label: 'Films', name: 'Anna Smith/Acme', password: 'secret');
    final films = team['films'];
    final day = DateTime.fromMillisecondsSinceEpoch(1800000000123, isUtc: true);
    final cover = Uint8List.fromList([1, 255]);
    final id = await films.create({'title': 'Sea', 'state': atomic('open'), 'likes': counter(2), 'released': day, 'cover': cover});
    final film = (await films.document(id))!;
    expect((film['state'], film['likes'], film.date('released'), film.date('none')), ('open', 2, day, null));
    expect(film.bytes('cover'), cover);

    expect(await films.query(where: field('released').equals(day) & (field('released') < DateTime.now().add(const Duration(days: 365)))), hasLength(1));
    final seen = await films.text(id, 'title');
    await films.edit(
      id,
      (film) => film
        ..set(['cast', 'lead'], 'Eva')
        ..set('released', DateTime.utc(1970))
        ..add('likes', 3)
        ..append('tags', ['blue', 'green'])
        ..insert('tags', 0, ['red'])
        ..removeItems('tags', 1)
        ..write('title', 'The Sea')
        ..writeSpans('review', const [Span('A '), Span('great', {'bold': true}), Span(' film')])
        ..remove('cover'),
    );
    await films.edit(id, (film) => film.write('title', 'Sea and Sky'), since: seen);
    await films.edit(id, (film) => film
      ..replaceText('review', 0, 1, 'One')
      ..format('review', 0, 3, {'em': true}));
    expect((await films.document(id))!..removeWhere((name, _) => name.startsWith('_')), {
      'title': 'The Sea and Sky', 'state': 'open', 'likes': 5, 'tags': ['red', 'green'], 'cast': {'lead': 'Eva'},
      'released': '1970-01-01T00:00:00.000Z', 'review': 'One great film',
    });
    final review = (await films.text(id, 'review'))!;
    expect([for (final s in review.spans) (s.text, s.marks.keys.join())], [('One', 'em'), (' ', ''), ('great', 'bold'), (' film', '')]);
    expect(await films.text('nobody', 'title'), isNull);
    team.close();
  });

  // With a server: `cargo run --release -p mdb-server --example team -- DIR` prints a link and lets everyone in.
  final link = Platform.environment['MINDOODB_LINK'];
  test('joining and syncing', skip: link == null ? 'no MINDOODB_LINK' : null, () async {
    final at = '${dir.path}/t';
    await Tenant.askToJoin(at, link: link!, name: 'Eva ${DateTime.now().microsecondsSinceEpoch}/Acme', password: 'secret', device: 'Mac');
    Tenant? eva;
    for (var i = 0; i < 10 && eva == null; i++) {
      await Future<void>.delayed(const Duration(seconds: 3));
      eva = await Tenant.enter(at, password: 'secret');
    }
    final steps = <double>[];
    final result = await eva!.sync(['notes'], (p) => steps.add(p.fraction));
    expect((result.received > 0, result.cancelled, steps.last), (true, false, 1));
    expect(steps, [...steps]..sort());
    expect(await eva['notes'].query(), isNotEmpty);
    final stopped = eva.sync([], (_) => eva!.cancelSync());
    expect((await stopped).cancelled, isTrue);
    expect((await eva.sync()).cancelled, isFalse);
    eva.close();
  });
}
