import 'administration.dart';
import 'database.dart' show Json;
import 'rust/api.dart' as rust;

/// Documents that are created with it can only be read by these people.
class NamedKey {
  NamedKey._(Json r)
    : id = r['id'] as String,
      title = r['title'] as String,
      comment = r['comment'] as String?,
      people = List.unmodifiable(r['people'] as List),
      isHere = r['isHere'] as bool,
      isShared = r['isShared'] as bool,
      versions = List.unmodifiable([for (final v in r['versions'] as List) KeyVersion._(v as Json)]);
  final String id;
  final String title;
  final String? comment;

  /// Who has it.
  final List<String> people;

  /// Whether this device has it.
  final bool isHere;

  /// Whether administrators give it to people. Otherwise it was made or imported on this device, and `people` is empty.
  final bool isShared;

  /// Those on this device, newest first. New documents are written with the first one, and each opens what was written
  /// with it.
  final List<KeyVersion> versions;
}

/// A key can have several versions under its name: from [Keys.renew], or because somebody else's with the same name was
/// imported.
class KeyVersion {
  KeyVersion._(Json r) : id = r['id'] as String, created = _date(r['created']), added = _date(r['added']);

  /// The same on all devices. It says nothing about the key itself.
  final String id;

  /// When it was made. Null if nobody noted it.
  final DateTime? created;

  /// When it came to this device.
  final DateTime? added;

  static DateTime? _date(Object? milliseconds) =>
      milliseconds == null ? null : DateTime.fromMillisecondsSinceEpoch(milliseconds as int);
}

/// Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a whole
/// database, or for single documents. Administrators give them to people; [createLocal] and a file need none.
///
/// ```dart
/// await team.keys.create('board', title: 'The board', people: ['Ben Miller/Acme']);
/// await team['decisions'].create({'title': 'New office'}, key: 'board');
/// await team.sync(['decisions']);
/// ```
class Keys {
  /// Use `Tenant.keys`.
  const Keys(this._core);
  final rust.Mindoo _core;

  /// Also those that this device does not have, and those that only this device knows of.
  Future<List<NamedKey>> all() async => [for (final r in await manage(_core, 'keys') as List) NamedKey._(r as Json)];

  /// Makes a key for these people and the one at this device. The others get it with the next `sync` on both sides.
  Future<void> create(String id, {String? title, String? comment, List<String> people = const []}) =>
      manage(_core, 'createKey', {'id': id, 'title': title, 'comment': comment, 'members': people});

  /// Makes a key that only this device has. Nobody has to be an administrator for it. Others get it in a file of
  /// `exportKeys`, or with `share` from an administrator who has it.
  Future<void> createLocal(String id) => manage(_core, 'createLocalKey', {'id': id});

  /// What is written from now on has a new key, and the old one still opens what is there. If administrators give the
  /// key to people, only administrators can do it, and the people get it with the next `sync`. Otherwise they need a
  /// new file of `exportKeys`.
  Future<void> renew(String id) => manage(_core, 'renewKey', {'id': id});

  /// Takes a key from this device that no administrator gives to people. Here, what was written with it can only be
  /// read again after `importKeys`, and if nobody else has the key and there is no file, by nobody ever.
  Future<void> removeLocal(String id) => manage(_core, 'removeLocalKey', {'id': id});

  /// The text of a file with these keys in all versions, encrypted with a password: for `importKeys` on another device,
  /// for a backup, and for Haven. Whoever has the file and the password can read what was written with the keys.
  Future<String> exportKeys(List<String> ids, {required String password}) async =>
      await manage(_core, 'exportKeys', {'ids': ids, 'password': password}) as String;

  /// Takes a single one of [NamedKey.versions] from this device, as [removeLocal] does with all. Not one that
  /// administrators give to people.
  Future<void> removeVersion(String id, String version) => manage(_core, 'removeKeyVersion', {'id': id, 'version': version});

  /// The text of a file with a single one of [NamedKey.versions], otherwise like [exportKeys].
  Future<String> exportVersion(String id, String version, {required String password}) async =>
      await manage(_core, 'exportKeyVersion', {'id': id, 'version': version, 'password': password}) as String;

  /// Takes over the keys from a file of `exportKeys` or of Haven and returns their ids. Keys that are here already
  /// stay, so an app can bring its keys along and do this at every start. All or none: a wrong password changes
  /// nothing.
  Future<List<String>> importKeys(String file, {required String password}) async =>
      List.unmodifiable(await manage(_core, 'importKeys', {'file': file, 'password': password}) as List);

  /// They can read all that was written with it, also before. Also for a key that was made or imported on this device.
  Future<void> share(String id, List<String> people) => manage(_core, 'shareKey', {'id': id, 'members': people});

  /// Their devices delete the key, and the others get a new one: what is written from then on stays closed even to somebody
  /// who kept a copy of the old one.
  Future<void> unshare(String id, List<String> people) => manage(_core, 'unshareKey', {'id': id, 'members': people});

  /// Administrators do not give it to anybody any more. Whoever has it keeps it, and with it the documents.
  Future<void> delete(String id) => manage(_core, 'deleteKey', {'id': id});

  /// The key of new documents in a database. Null: everybody in the tenant can read them.
  Future<String?> ofDatabase(String database) async => await manage(_core, 'databaseKey', {'database': database}) as String?;

  /// From the next `sync` on, all devices create documents in this database with the key, unless they name another one or
  /// readers. Those that are there stay as they are. It needs limits, see [Administration.setAccess].
  Future<void> setForDatabase(String database, String? id) => manage(_core, 'setDatabaseKey', {'database': database, 'id': id});
}
