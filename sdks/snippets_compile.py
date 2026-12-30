"""Compiles every snippet of the website as it stands there, those of the Learning Center and those of the quickstarts: python3 sdks/snippets_compile.py <website> [typescript swift kotlin jvm dart react-native rust]

Each one becomes a function of its own; what it does not make itself (`team`, `db`, `showList` ..) is declared around it. Nothing runs.
MINDOODB_DIR names a built mindoodb for typescript. For Blood there is sdks/blood/test.sh, which also runs them.
"""
import json, os, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SWIFT = '''import Foundation
import MindooDB
private struct Film: Codable, Sendable { var title: String }
private struct Item: Codable, Sendable { var title: String }
private struct UIImage { init?(data: Data) { nil } }
@MainActor private final class Shown { var progress: Float = 0; var text: String? }
@MainActor private let bar = Shown(), label = Shown()
private let password = "", link = "", identityFile = "", identityPassword = "", id = "", run = ""
private let jpeg = Data(), numbers: [Float] = [], question: [Float] = []
private let directory = URL.temporaryDirectory, url = URL(string: "https://db.example.com")!
private nonisolated(unsafe) var team: Tenant! = nil, phone: Tenant! = nil, tablet: Tenant! = nil, anna: Tenant! = nil, ben: Tenant! = nil, change: Change! = nil, administration: Administration! = nil, note: Doc<Item>! = nil
private nonisolated(unsafe) var notes: Database! = nil, films: Database! = nil, db: Database! = nil, people: Database! = nil
private nonisolated(unsafe) let yesterday = db.asOf(Date.now), byCountry = ViewDesign([:])
private func userConfirmed(_ device: String, _ code: String) -> Bool { true }
private func showList(_ rows: [Doc<JSON>]) {}
private func showEditButton() {}
private func printPage(_ code: String) {}
private let request = "", printedCode = "", sheetText = "", sheetPassword = ""
private let textOfBen = "", passwordOfBen = "", textOfCleo = "", passwordOfCleo = ""
'''
KOTLIN = '''package de.mindoo.mindoodb.snippets
import android.content.ContentResolver
import android.graphics.BitmapFactory
import android.net.Uri
import de.mindoo.mindoodb.*
import java.io.File
import java.time.*
import java.util.Date
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.*
@Serializable data class Film(val title: String)
@Serializable data class Item(val title: String)
@Serializable data class Invoice(val type: String)
@Serializable data class Site(val title: String)
var bar = 0f
val filesDir: File get() = TODO()
val directory: File get() = TODO()
val contentResolver: ContentResolver get() = TODO()
val uri: Uri get() = TODO()
val password: String get() = TODO()
val link: String get() = TODO()
val identityFile: String get() = TODO()
val identityPassword: String get() = TODO()
val id: String get() = TODO()
val run: String get() = TODO()
val trip: String get() = TODO()
val numbers: FloatArray get() = TODO()
val question: FloatArray get() = TODO()
val team: Tenant get() = TODO()
val phone: Tenant get() = TODO()
val tablet: Tenant get() = TODO()
val anna: Tenant get() = TODO()
val ben: Tenant get() = TODO()
val request = ""; val printedCode = ""; val sheetText = ""; val sheetPassword = ""
val textOfBen = ""; val passwordOfBen = ""; val textOfCleo = ""; val passwordOfCleo = ""
fun printPage(code: String) {}
val administration: Administration get() = TODO()
val change: Change get() = TODO()
val note: Doc<Item> get() = TODO()
val notes: Database get() = TODO()
val films: Database get() = TODO()
val trips: Database get() = TODO()
val db: Database get() = TODO()
val people: Database get() = TODO()
val yesterday get() = db.asOf(Instant.now())
val byCountry: JsonObject get() = TODO()
fun userConfirmed(device: String, code: String) = true
fun showList(rows: List<Doc<Item>>) {}
fun showEditButton() {}
'''
KOTLIN_APP = '''package de.mindoo.mindoodb.quickstart
import androidx.compose.foundation.clickable
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import de.mindoo.mindoodb.*
import java.io.File
import kotlinx.coroutines.launch
import kotlinx.serialization.Serializable
@Serializable data class Item(val title: String, val done: Boolean = false)
val filesDir: File get() = TODO()
val directory: File get() = TODO()
val password: String get() = TODO()
val link: String get() = TODO()
val identityFile: String get() = TODO()
val identityPassword: String get() = TODO()
val team: Tenant get() = TODO()
suspend fun quick_write() {
'''
DART_APP = '''// ignore_for_file: unused_local_variable, avoid_print
import 'package:flutter/material.dart';
import 'package:path_provider/path_provider.dart';
import 'package:mindoodb/mindoodb.dart';
String get directory => throw 0;
String get password => throw 0;
String get link => throw 0;
String get identityFile => throw 0;
String get identityPassword => throw 0;
Tenant get team => throw 0;
Database get list => throw 0;
Stream<List<Doc>> get items => throw 0;
'''
DART = '''// ignore_for_file: unused_local_variable, unused_element
import 'dart:io';
import 'dart:typed_data';
import 'package:mindoodb/mindoodb.dart';
// Flutter, as far as the snippets use it
class Image { Image.memory(Uint8List bytes); }
class CircularProgressIndicator { const CircularProgressIndicator(); }
class AsyncSnapshot<T> { T? get data => null; bool get hasData => false; }
class FutureBuilder<T> { FutureBuilder({Future<T>? future, required Object Function(Object context, AsyncSnapshot<T> snapshot) builder}); }
void setState(void Function() change) {}
Future<Directory> getApplicationSupportDirectory() => throw 0;
class Bar { double progress = 0; }
double bar = 0;
class Picked { String get path => throw 0; }
Picked get picked => throw 0;
Future<Uint8List> get photo => throw 0;
String get directory => throw 0;
String get password => throw 0;
String get link => throw 0;
String get identityFile => throw 0;
String get identityPassword => throw 0;
String get id => throw 0;
String get run => throw 0;
String get trip => throw 0;
Float32List get numbers => throw 0;
Float32List get question => throw 0;
Tenant get team => throw 0;
Tenant get phone => throw 0;
Tenant get tablet => throw 0;
Tenant get anna => throw 0;
Tenant get ben => throw 0;
String get request => throw 0;
String get printedCode => throw 0;
String get sheetText => throw 0;
String get sheetPassword => throw 0;
String get textOfBen => throw 0;
String get passwordOfBen => throw 0;
String get textOfCleo => throw 0;
String get passwordOfCleo => throw 0;
void printPage(String code) {}
Administration get administration => throw 0;
Change get change => throw 0;
Doc get note => throw 0;
Database get notes => throw 0;
Database get films => throw 0;
Database get trips => throw 0;
Database get db => throw 0;
Database get people => throw 0;
final yesterday = db.asOf(DateTime.now());
Map<String, Object?> get byCountry => throw 0;
Future<bool> userConfirmed(String device, String code) async => true;
void showList(List<Doc> rows) {}
void showEditButton() {}
'''
REACT_NATIVE = '''import type { Change, Database, Doc } from '../src/index.ts';
declare const directory: string, password: string, link: string, identityFile: string, identityPassword: string, id: string, run: string, trip: string, cache: string;
declare const numbers: Float32Array, question: Float32Array, picked: { uri: string }, change: Change, note: Doc<{ title: string }>;
type Db = Database<Record<string, unknown>>;
declare const request: string, printedCode: string, sheetText: string, sheetPassword: string;
declare const textOfBen: string, passwordOfBen: string, textOfCleo: string, passwordOfCleo: string;
declare function printPage(code: string): void;
declare const team: Tenant, phone: Tenant, tablet: Tenant, anna: Tenant, ben: Tenant, administration: Tenant['administration'];
declare const notes: Db, films: Db, trips: Db, db: Db, people: Db, yesterday: ReturnType<Db['asOf']>;
declare const byCountry: Parameters<Db['view']>[0];
declare function userConfirmed(device: string, code: string): Promise<boolean>;
declare function setBar(part: number): void;
declare function showEditButton(): void;
'''
TYPESCRIPT = '''declare const adminPassword: string, annaPassword: string, benPassword: string, tabletPassword: string, serverAdminPassword: string;
declare const serverAdmin: PrivateUserId, jpegBytes: Uint8Array, productId: string, dealId: string, runId: string, deals: MindooDB, change: { entryId: string }, orders: MindooDB, people: MindooDB;
declare const model: { embed(text: string): Promise<Float32Array> };
declare const bens: MindooTenant, printedCode: string, newPassword: string, textOfCarla: string, passwordOfCarla: string;
declare function showCode(code: string): void;
declare function printPage(code: string): void;
declare function userConfirmed(name: string, code: string): boolean;
declare function showList(rows: unknown[]): void;
declare function showProgress(phase: string, entries: number): void;
declare function showEditButton(): void;
'''


def of_website(website, name):
    text = (Path(website) / f'src/data/snippets/{name}.ts').read_text()
    found = re.findall(r'^\t(\w+): `((?:\\.|[^`\\])*)`,$', text, re.M | re.S)
    assert len(found) == 43 + (name == 'blood'), (name, len(found))
    return {k: re.sub(r'\\([`$\\])', r'\1', v) for k, v in found}


def quickstart(website, sdk):
    """The samples of the quickstart pages. `second`: the four steps of the second person, as one text."""
    run = "import(process.argv[1]).then((m) => console.log(JSON.stringify({ ...m.nativeSdks, node: m.nodeSdk, web: m.webSdk })))"
    out = subprocess.run(['node', '--experimental-strip-types', '--disable-warning=ExperimentalWarning', '-e', run, str((Path(website) / 'src/data/nativeSdks.ts').resolve())], capture_output=True, text=True, check=True).stdout
    return json.loads(out)[{'kotlin': 'android', 'dart': 'flutter'}.get(sdk, sdk)]


def without_imports(text):
    return re.sub(r'^import .*\n+', '', text, flags=re.M)


def imports_first(code):
    """The imports of all snippets as one, and the code without them."""
    lines, rest = {}, {}
    for step, text in code.items():
        for names, module in re.findall(r"^import (?:type )?\{([^}]*)\} from ['\"](.*?)['\"];\n+", text, re.M):
            lines.setdefault(module, set()).update(n.strip() for n in names.split(',') if n.strip())
        rest[step] = re.sub(r"^import (?:type )?\{[^}]*\} from ['\"].*?['\"];\n+", '', text, flags=re.M)
    return lines, rest


def check(sdk, website):
    names = {'react-native': 'reactNative'}
    code = {} if sdk == 'jvm' else of_website(website, names.get(sdk, sdk))
    env, more = dict(os.environ), []
    if sdk == 'rust':
        import rust_snippets
        quick = quickstart(website, sdk)
        done = rust_snippets.compile([*code.values(), *(quick[k] for k in ('write', 'show', 'publish', 'ask', 'approve', 'enter'))], ROOT / 'build/try/rust-website')
        return sdk, done.returncode, done.stdout + done.stderr
    if sdk == 'swift':
        at, end = ROOT / 'bindings/swift/Tests/MindooDBTests/Snippets.swift', ['swift', 'build', '--build-tests']
        text = SWIFT + ''.join(f'private func snippet_{k}() async throws {{\n{v}\n}}\n' for k, v in code.items())
        quick = quickstart(website, sdk)
        text = text.replace('import MindooDB\n', 'import MindooDB\nimport SwiftUI\n', 1)
        text += 'private func quick_write() async throws {\n' + without_imports(quick['write']) + '\n}\n'
        text += 'private enum QuickShow {\n' + quick['show'] + '\n}\n'
        text += ''.join(f'private func quick_{k}() async throws {{\n{quick[k]}\n}}\n' for k in ('publish', 'ask', 'approve', 'enter'))
        text = text.replace('private func snippet_sync()', '@MainActor private func snippet_sync()')
    elif sdk == 'kotlin':
        at, end = ROOT / 'bindings/android/mindoodb/src/test/java/de/mindoo/mindoodb/Snippets.kt', ['./gradlew', '-q', ':mindoodb:compileReleaseUnitTestKotlin']
        text = KOTLIN + ''.join(f'suspend fun snippet_{k}() {{\n{v}\n}}\n' for k, v in code.items())
        quick = quickstart(website, sdk)
        item = '@Serializable data class Item(val title: String, val done: Boolean = false)\n'
        assert item in quick['write']
        more = [(ROOT / 'bindings/android/app/src/main/java/SnippetsQuickstart.kt', KOTLIN_APP + quick['write'].replace(item, '').replace('import kotlinx.serialization.Serializable\n', '').replace('import de.mindoo.mindoodb.*\n', '')
                 + '\n}\n' + quick['show'] + '\n' + ''.join(f'suspend fun quick_{k}() {{\n{quick[k]}\n}}\n' for k in ('publish', 'ask', 'approve', 'enter')))]
        end.append(':app:compileDebugKotlin')
    elif sdk == 'jvm':
        # Its steps are those of Kotlin; only the quickstart is its own, and has some Java in it.
        quick = quickstart(website, sdk)
        wrapper, java = quick['show'].split('\n// In Java\n')
        item = re.search(r'^@Serializable data class .*\n', quick['write'], re.M)[0]
        package = 'package de.mindoo.mindoodb.quickstart'
        tests = ROOT / 'bindings/jvm/mindoodb/src/test'
        (tests / 'java').mkdir(exist_ok=True)
        at, end = tests / 'kotlin/SnippetsQuickstart.kt', ['./gradlew', '-q', ':mindoodb:compileTestJava']
        text = package + '''
import de.mindoo.mindoodb.*
import java.io.File
import java.util.concurrent.CompletableFuture
import kotlinx.coroutines.*
import kotlinx.coroutines.future.future
import kotlinx.serialization.Serializable
val directory: File get() = TODO()
val password: String get() = TODO()
val link: String get() = TODO()
val identityFile: String get() = TODO()
val identityPassword: String get() = TODO()
val team: Tenant get() = TODO()
''' + item + wrapper + ''.join(f'suspend fun quick_{k}() {{\n{quick[k].replace(item, "") if k != "write" else without_imports(quick[k]).replace(item, "")}\n}}\n' for k in ('write', 'publish', 'ask', 'approve', 'enter'))
        more = [(tests / 'java/SnippetsMain.java', f'{package};\nclass SnippetsMain {{\n  static void main(Shopping shopping) {{\n{java}\n  }}\n}}\n')]
    elif sdk == 'dart':
        at, end = ROOT / 'bindings/dart/test/snippets.dart', ['dart', 'analyze', '--fatal-warnings', 'test/snippets.dart']
        text = DART + ''.join(f'Future<void> snippet_{k}() async {{\n{v}\n}}\n' for k, v in code.items())
        quick = quickstart(website, sdk)
        quick['write'] = without_imports(quick['write'])
        more = [(ROOT / 'bindings/dart/example/lib/snippets_quickstart.dart', DART_APP + 'Widget quickShow() => ' + quick['show'] + '\n'
                 + ''.join(f'Future<void> quick_{k}() async {{\n{quick[k]}\n}}\n' for k in ('write', 'publish', 'ask', 'approve', 'enter')))]
        end.append('example/lib/snippets_quickstart.dart')
    elif sdk == 'react-native':
        at, end = ROOT / 'bindings/react-native/test/snippets.ts', ['npx', '--no-install', 'tsc', '--noEmit', '--noUncheckedIndexedAccess', 'false']
        modules, code = imports_first(code)
        text = f"import {{ {', '.join(sorted(modules.pop('mindoodb-react-native') | {'and', 'contains', 'eq', 'field', 'gt'}))} }} from '../src/index.ts';\n"
        text += f"import {{ {', '.join(modules.pop('mindoodb-react-native/react'))} }} from '../src/react.ts';\n"
        assert not modules, modules
        text += REACT_NATIVE + ''.join(f'export async function snippet_{k}() {{\n{v}\n}}\n' for k, v in code.items())
        # Those of Node.js and browsers have the same interface. They are JavaScript, which does not mind what may be missing.
        for name in ('node', 'web'):
            quick = {k: re.sub(r'(TEAM_PASSWORD|prompt\("Password"\)|querySelector\("#app"\))', r'\1!', v) for k, v in quickstart(website, name).items()}
            text += ''.join(f'export async function {name}_{k}() {{\n{without_imports(quick[k])}\n}}\n' for k in ('write', 'publish', 'ask', 'approve', 'enter'))
    else:
        # One program from top to bottom. What is written for another device stands in a block of its own.
        folder = Path(env['MINDOODB_DIR']).resolve()
        at = folder / 'snippets-check.mts'
        modules, code = imports_first(code)
        assert list(modules) == ['mindoodb']
        text = f"import {{ {', '.join(sorted((modules['mindoodb'] - {'MindooTenant', 'PrivateUserId'}) | {'type MindooDB', 'type MindooTenant', 'type PrivateUserId'}))} }} from './dist/node/index.js';\n" + TYPESCRIPT
        text += ''.join(f'{{\n{v}\n}}\n' if k == 'request' else f'{v}\n' for k, v in code.items())
        end = [str(ROOT / 'bindings/react-native/node_modules/.bin/tsc'), '--ignoreConfig', '--noEmit', '--target', 'esnext', '--module', 'nodenext', '--moduleResolution', 'nodenext',
               '--moduleDetection', 'force', '--skipLibCheck', '--lib', 'esnext,dom', '--types', '', '--strict', 'false', at.name]
        text += 'export {};\n'
    cwd = folder if sdk == 'typescript' else ROOT / 'bindings' / {'kotlin': 'android'}.get(sdk, sdk)
    files = [(at, text), *more]
    for path, content in files:
        path.write_text(content)
    try:
        run = subprocess.run(end, cwd=cwd, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        if run.returncode and '--keep' in sys.argv:
            (ROOT / 'build').mkdir(exist_ok=True)
            for path, content in files:
                (ROOT / 'build' / f'snippets-{path.name}').write_text(content)
        return sdk, run.returncode, (run.stdout + run.stderr)
    finally:
        for path, _ in files:
            path.unlink()
        if sdk == 'jvm':
            (tests / 'java').rmdir()


if __name__ == '__main__':
    args = [a for a in sys.argv[1:] if a[0] != '-']
    sdks = args[1:] or ['typescript', 'swift', 'kotlin', 'jvm', 'dart', 'react-native', 'rust']
    bad = 0
    with ThreadPoolExecutor() as pool:
        # That of Java compiles the tests of Android, too, so not while a snippet is among them.
        done = [*pool.map(lambda s: check(s, args[0]), [s for s in sdks if s != 'jvm']), *(check(s, args[0]) for s in sdks if s == 'jvm')]
        for sdk, code, out in done:
            print(f'{sdk}: ' + ('failed' if code else 'all compile'))
            if code:
                bad = 1
                errors = [l for l in out.split('\n') if re.search(r'error|warning •|^e:', l)]
                print('\n'.join(dict.fromkeys(errors[:60])) or out[-3000:])
    sys.exit(bad)
