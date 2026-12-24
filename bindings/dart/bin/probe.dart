import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated_io.dart';
import 'package:mindoodb_dart_probe/src/rust/api.dart';
import 'package:mindoodb_dart_probe/src/rust/frb_generated.dart';

/// dart run bin/probe.dart `lib` `fixture.json` `store.db`
Future<void> main(List<String> args) async {
  await RustLib.init(externalLibrary: ExternalLibrary.open(args[0]));
  final session = await MindooSession.open(
    configJson: await File(args[1]).readAsString(),
    storePath: args[2],
  );
  final first = await session.syncNow();
  final id = await session.createDoc(title: 'Aus Dart 🎯');
  await session.setTitle(id: id, title: 'Aus Dart 🎯, geändert');
  final second = await session.syncNow();
  final ids = await session.docIds(after: '', limit: 100000);
  print('dart: received ${first.received}, sent ${second.sent}, docs ${ids.length}');
  print('dart: $id = ${await session.docJson(id: id)}');
  try {
    await session.docJson(id: 'missing');
  } catch (e) {
    print('dart: error arrives as ${e.runtimeType}');
  }
  RustLib.dispose();
}
