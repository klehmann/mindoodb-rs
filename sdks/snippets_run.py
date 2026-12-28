"""Runs every snippet of the Learning Center as it stands there, and the first code of the quickstarts, against a server:

    MINDOODB_DIR=<built mindoodb> python3 sdks/snippets_run.py <website> [swift kotlin dart react-native rust]

Each language has a server of its own, because a server lets one address ask only a few times in a minute.

sdks/snippets/run.* say what has to be there before and after each one. There, `//@ step` stands for the snippet, and
`//@@ this ==> that` below it changes it for the test, which is only for places, times and what is inside of its braces.
The address of the server always changes. TypeScript ran as one program too; for Blood see sdks/blood/test.sh.
"""
import os, re, subprocess, sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from snippets_compile import ROOT, imports_first, of_website, quickstart, without_imports

RUN = {
    'swift': ('run.swift', 'bindings/swift/Tests/MindooDBTests/SnippetsRun.swift', ['swift', 'test', '--filter', 'theSnippets']),
    'kotlin': ('run.kt', 'bindings/android/mindoodb/src/test/java/de/mindoo/mindoodb/SnippetsRun.kt', ['./gradlew', '-i', ':mindoodb:testReleaseUnitTest', '--tests', '*SnippetsRun*']),
    'dart': ('run.dart', 'bindings/dart/test/snippets_run_test.dart', ['dart', 'test', 'test/snippets_run_test.dart']),
    'react-native': ('run.ts', 'bindings/react-native/test/snippets_run.test.ts', ['node', '--import', 'tsx', '--test', 'test/snippets_run.test.ts']),
    'rust': ('run.rs', 'crates/sdk/tests/snippets_run.rs', ['cargo', 'test', '-p', 'mindoodb', '--test', 'snippets_run', '--', '--nocapture']),
}


def filled(sdk, website, template):
    code = of_website(website, {'react-native': 'reactNative'}.get(sdk, sdk))
    if sdk == 'react-native':
        code = imports_first(code)[1]
    else:
        first = without_imports(quickstart(website, sdk)['write'])
        code['quickstart'] = first if sdk == 'rust' else re.sub(r'^@Serializable data class .*\n+', '', first, flags=re.M)
    used = []

    def put(m):
        indent, step, changes = m[1], m[2], m[3]
        used.append(step)
        text = code[step].replace('https://db.example.com', os.environ['MINDOODB_SERVER_URL'])
        for a, b in re.findall(r'//@@ (.*?) ==> (.*)\n', changes):
            a, b = a.replace('\\n', '\n'), b.replace('\\n', '\n')
            assert text.count(a) == 1, (sdk, step, a)
            text = text.replace(a, b)
        return ''.join(indent + line + '\n' if line else '\n' for line in text.split('\n'))

    out = re.sub(r'^( *)//@ (\w+)\n((?: *//@@ .*\n)*)', put, template, flags=re.M)
    assert '//@' not in out
    assert sorted(used) == sorted(code), (sdk, set(code) ^ set(used))
    return out


def with_server(sdk, website):
    flags = [a for a in sys.argv[1:] if a[0] == '-']
    done = subprocess.run([ROOT / 'interop/joining.sh', 'rust', sys.executable, __file__, website, sdk, *flags], stdin=subprocess.DEVNULL, capture_output=True, text=True)
    return sdk, done.returncode == 0, done.stdout + done.stderr


def run(sdk, website):
    template, at, command = RUN[sdk]
    at = ROOT / at
    at.write_text(filled(sdk, website, (ROOT / 'sdks/snippets' / template).read_text()))
    if '--keep' in sys.argv:
        (ROOT / 'build' / f'run-{at.name}').write_text(at.read_text())
    try:
        done = subprocess.run(command, cwd=ROOT if sdk == 'rust' else ROOT / 'bindings' / {'kotlin': 'android'}.get(sdk, sdk), stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=500,
                              env={'MINDOODB_LIBRARY': str(ROOT / 'bindings/dart/native/macos_arm64/libmindoodb_dart.dylib')} | os.environ)
    finally:
        at.unlink()
    out = done.stdout + done.stderr
    return sdk, done.returncode == 0 and 'SNIPPETS ALL RAN' in out, out


if __name__ == '__main__':
    args = [a for a in sys.argv[1:] if a[0] != '-']
    if 'MINDOODB_SERVER_URL' in os.environ:
        _, good, out = run(args[1], args[0])
        print(out)
        sys.exit(not good)
    bad = 0
    with ThreadPoolExecutor() as pool:
        for sdk, good, out in pool.map(lambda s: with_server(s, args[0]), args[1:] or list(RUN)):
            print(f'{sdk}: ' + ('all 32 ran' if good else 'failed'))
            if not good or '-v' in sys.argv:
                print(out[-9000:])
            bad |= not good
    sys.exit(bad)
