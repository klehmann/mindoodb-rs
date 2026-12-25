import 'dart:convert';
import 'dart:typed_data';

import 'rust/api.dart' as rust;
import 'tenant.dart';

typedef Json = Map<String, dynamic>;

/// A document in the result of a query.
class Doc {
  Doc._(Json r) : id = r['docId'] as String, fields = r['fields'] as Json;
  final String id;
  final Json fields;
}

class Hit {
  Hit._(Json r) : id = r['docId'] as String, score = (r['score'] as num).toDouble();
  final String id;
  final double score;
}

/// A file of a document.
class Attachment {
  Attachment._(Json r)
    : id = r['attachmentId'] as String,
      fileName = r['fileName'] as String,
      mimeType = r['mimeType'] as String,
      size = r['size'] as int;
  final String id, fileName, mimeType;
  final int size;
}

/// A change of a document.
class Change {
  Change._(Json r)
    : id = r['id'] as String,
      kind = r['kind'] as String,
      date = DateTime.fromMillisecondsSinceEpoch(r['at'] as int),
      by = r['by'] as String,
      deleted = r['deleted'] as bool;
  final String id, kind;
  final DateTime date;

  /// Empty if the device is not known here.
  final String by;
  final bool deleted;
}

/// [next] is where the next page starts.
typedef History = ({List<Change> changes, int? next});

/// Which rows of a view.
class ViewPage {
  const ViewPage({this.toggled = const {}, this.allOpen = false, this.category, this.after, this.count = 50});

  /// The [ViewRow.entry] of the categories somebody opened, or with [allOpen] those they closed.
  final Set<EntryId> toggled;
  final bool allOpen;

  /// Only what is below this category.
  final String? category;

  /// `next` of the page before.
  final String? after;
  final int count;

  Json _json() => {
    'toggled': [for (final e in toggled) {'origin': e.origin, 'id': e.id}],
    'allOpen': allOpen,
    'category': category,
    'after': after,
    'count': count,
  };
}

typedef EntryId = ({String origin, String id});

class ViewRow {
  ViewRow._(Json r)
    : entry = (origin: r['origin'] as String, id: r['id'] as String),
      isCategory = r['isCategory'] as bool,
      isOpen = r['isOpen'] as bool,
      level = r['level'] as int,
      place = r['place'] as String,
      value = r['value'],
      values = r['values'] as Json,
      totals = {for (final t in (r['totals'] as Json? ?? {}).entries) t.key: (t.value as num).toDouble()},
      children = r['children'] as int,
      descendants = r['descendants'] as int;

  /// For [ViewPage.toggled].
  final EntryId entry;

  /// Of the document, or of the category.
  String get id => entry.id;
  final bool isCategory, isOpen;
  final int level;

  /// Such as `2.1.4`
  final String place;

  /// Of a category.
  final Object? value;
  final Json values;
  final Map<String, double> totals;
  final int children, descendants;
}

typedef ViewRows = ({List<ViewRow> rows, String? next});

/// One database of a tenant.
class Database {
  Database(this._core, this.name);
  final rust.Mindoo _core;
  final String name;

  static List<T> _list<T>(Object? list, T Function(Json) of) => [for (final r in list as List) of(r as Json)];
  static Json? _object(String? json) => json == null ? null : jsonDecode(json) as Json;

  // ---- documents

  /// Returns the id of the new document.
  Future<String> create(Json fields) => _core.createDoc(db: name, fields: jsonEncode(fields));

  /// Null if there is no such document.
  Future<Json?> document(String id) async => _object(await _core.doc(db: name, id: id));

  /// Sets these fields and leaves the others alone. `null` takes one away.
  Future<void> update(String id, Json fields) => _core.updateDoc(db: name, id: id, fields: jsonEncode(fields));

  /// Changes inside of fields, texts and lists, as `applyDocumentUpdate` of the TypeScript variant.
  Future<void> change(String id, Json update) => _core.changeDoc(db: name, id: id, update: jsonEncode(update));
  Future<void> delete(String id) => _core.deleteDoc(db: name, id: id);
  Future<void> undelete(String id) => _core.undeleteDoc(db: name, id: id);

  // ---- queries

  /// As `queryDocuments` of the TypeScript variant, with `filter`, `sortBy`, `limit`, `include`,
  /// `related` and `text`.
  Future<List<Doc>> query(Json query) async =>
      _list((jsonDecode(await _core.query(db: name, query: jsonEncode(query))) as Json)['rows'], Doc._);

  /// The result now and after every change, for a list on the screen.
  Stream<List<Doc>> observe(Json query) async* {
    await for (final _ in _changes(andNow: true)) {
      yield await this.query(query);
    }
  }

  /// Something changed, here or by a sync.
  Stream<void> get changes => _changes();
  Stream<void> _changes({bool andNow = false}) => follow(_core, (id) => _core.watch(name: id, db: name), andNow: andNow);

  /// Totals by groups.
  Future<Json> aggregate(Json query) async => jsonDecode(await _core.aggregate(db: name, query: jsonEncode(query))) as Json;

  /// A page of documents below categories. [design] is as in `queryView` of the TypeScript variant.
  /// The rows stay on this device under [named], so the next page is quick.
  Future<ViewRows> view(Json design, {String? named, ViewPage page = const ViewPage()}) async {
    final r = jsonDecode(await _core.view(db: name, name: named, design: jsonEncode(design), page: jsonEncode(page._json()))) as Json;
    return (rows: _list(r['rows'], ViewRow._), next: r['next'] as String?);
  }

  /// Which fields can be searched on this device; none stands for all. To be said at each start.
  Future<void> enableSearch([List<String> fields = const []]) =>
      _core.setSearch(db: name, config: jsonEncode({'include': fields}));

  /// The best documents first.
  Future<List<Hit>> search(String words, {int limit = 50}) async =>
      _list(jsonDecode(await _core.search(db: name, words: words, limit: limit)), Hit._);

  // ---- history

  /// Changes of a document, the oldest first.
  Future<History> history(String id, {int from = 0, int limit = 50}) async {
    final r = jsonDecode(await _core.history(db: name, id: id, from: from, limit: limit)) as Json;
    return (changes: _list(r['changes'], Change._), next: r['next'] as int?);
  }

  /// The document as it was after a change.
  Future<Json?> documentAfter(String id, Change change) async => _object(await _core.docAfter(db: name, id: id, change: change.id));

  /// The document reads as it did after a change. What came in between stays in its history.
  Future<void> restore(String id, Change change) => _core.restoreDoc(db: name, id: id, change: change.id);

  // ---- files

  Future<List<Attachment>> files(String id) async => _list(jsonDecode(await _core.files(db: name, id: id)), Attachment._);

  /// Of any size. Returns the id of the file.
  Future<String> addFileFrom(String id, String path, {required String fileName, required String mimeType}) =>
      _core.addFileFrom(db: name, id: id, name: fileName, mimeType: mimeType, path: path);
  Future<String> addFile(String id, Uint8List bytes, {required String fileName, required String mimeType}) =>
      _core.addFile(db: name, id: id, name: fileName, mimeType: mimeType, bytes: bytes);
  Future<Uint8List> readFile(String id, String file) => _core.file(db: name, id: id, file: file);

  /// Bytes [start] until [end].
  Future<Uint8List> readFileRange(String id, String file, int start, int end) =>
      _core.fileRange(db: name, id: id, file: file, start: start, end: end);
  Future<void> saveFile(String id, String file, String path) => _core.saveFile(db: name, id: id, file: file, path: path);
  Future<void> removeFile(String id, String file) => _core.removeFile(db: name, id: id, file: file);
}
