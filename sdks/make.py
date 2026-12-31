#!/usr/bin/env python3
"""Puts together the packages that developers get, each as the content of a repository of its own:
library, sources, guide and example. The build.sh of each binding must have run for all platforms.

    python3 sdks/make.py [swift|android|jvm|flutter|react-native|web|node|rust|blood …]    into build/sdks/mindoodb-sdk-…

sdks/try.sh uses them like a developer would, and sdks/push.sh puts them on GitHub."""
import gzip, hashlib, json, re, shutil, subprocess, sys, tarfile
from pathlib import Path

from guide import guide
from notices import notices

ROOT = Path(__file__).resolve().parent.parent
B = ROOT / 'bindings'
VERSION = '0.0.8'
OWNER = 'klehmann'
PLATFORM = {
    'swift': 'iOS and macOS', 'android': 'Android', 'jvm': 'desktops and servers with Java', 'flutter': 'Flutter and Dart', 'react-native': 'React Native', 'web': 'browsers', 'node': 'Node.js', 'rust': 'programs in Rust',
    'blood': 'Blood',
}
LANGUAGE = {'android': 'kotlin', 'flutter': 'dart'}
# What the library of each is made from, and for which platforms.
APPLE = ['aarch64-apple-darwin', 'aarch64-apple-ios']
COMPUTERS = ['aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu', 'aarch64-unknown-linux-gnu']
PHONES = ['aarch64-linux-android', 'armv7-linux-androideabi', 'x86_64-linux-android']
CRATE = {
    'swift': ('mindoodb-ffi', APPLE), 'android': ('mindoodb-ffi', PHONES), 'jvm': ('mindoodb-ffi', COMPUTERS),
    'flutter': ('mindoodb_dart', APPLE + PHONES),
    'react-native': ('mindoodb-rn', APPLE[1:] + PHONES), 'web': ('mindoodb-wasm,mindoodb-iroh-web', ['wasm32-unknown-unknown']), 'node': ('mindoodb-rn', COMPUTERS), 'rust': ('mindoodb', COMPUTERS),
    'blood': ('mdb-c', APPLE[:1]),
}
# GitHub takes no larger files.
LARGEST = 100_000_000


def copy(source, to, *names):
    """What git knows of `names`, so nothing that was built or belongs to somebody's machine."""
    known = subprocess.run(['git', 'ls-files', '-co', '--exclude-standard', '-z', '--', *names], cwd=source, capture_output=True, text=True, check=True)
    files = [f for f in known.stdout.split('\0') if f]
    assert files, f'nothing in {source}: {names}'
    for f in files:
        if (source / f).exists():
            (to / f).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source / f, to / f)


def built(source, to):
    """What build.sh made, which git does not know."""
    assert source.exists(), f'{source} is missing: run build.sh first'
    ignore = shutil.ignore_patterns('.DS_Store')
    shutil.copytree(source, to, symlinks=True, ignore=ignore, dirs_exist_ok=True) if source.is_dir() else shutil.copy2(source, to)


def edit(path, *changes):
    text = path.read_text()
    for old, new in changes:
        assert old in text, f'{path}: {old}'
        text = text.replace(old, new)
    path.write_text(text)


def megabytes(path):
    return f'{path.stat().st_size / 1e6:.0f}'


def swift(to):
    copy(B / 'swift', to, 'Package.swift', 'Sources', 'Tests')
    built(B / 'swift/Sources/MindooDB/Core.swift', to / 'Sources/MindooDB/Core.swift')
    built(B / 'swift/MindooDBCore.xcframework', to / 'MindooDBCore.xcframework')
    slices = [p.name for p in (to / 'MindooDBCore.xcframework').iterdir() if p.is_dir()]
    assert len(slices) == 3, f'only {slices}'
    edit(to / 'Package.swift', ('// `build.sh` makes MindooDBCore.xcframework and Sources/MindooDB/Core.swift.\n', ''))
    copy(B / 'ios', to / 'Example', 'Info.plist', 'Notes', 'Notes.xcodeproj')
    edit(to / 'Example/Notes.xcodeproj/project.pbxproj', ('relativePath = ../swift;', 'relativePath = ..;'))
    (to / '.gitignore').write_text('.build/\n.swiftpm/\nxcuserdata/\n.DS_Store\n')
    return {}


def android(to):
    built(ROOT / 'build/maven', to / 'maven')
    package = to / f'maven/de/mindoo/mindoodb/{VERSION}'
    copy(B / 'android', to / 'example', 'app', 'gradle', 'gradlew', 'gradle.properties', 'build.gradle.kts', 'settings.gradle.kts')
    edit(to / 'example/settings.gradle.kts', ('include(":app", ":mindoodb")', 'include(":app")'),
         ('mavenCentral() } }\nrootProject', 'mavenCentral(); maven(uri("../maven")) } }\nrootProject'))
    edit(to / 'example/build.gradle.kts', ('    id("com.android.library") version "8.13.1" apply false\n', ''))
    edit(to / 'example/app/build.gradle.kts', ('project(":mindoodb")', f'"de.mindoo:mindoodb:{VERSION}"'))
    (to / '.gitignore').write_text('.gradle/\n.kotlin/\nexample/**/build/\nlocal.properties\n.idea/\n.DS_Store\n')
    listing = subprocess.run(['unzip', '-l', str(package / f'mindoodb-{VERSION}.aar')], capture_output=True, text=True, check=True).stdout
    sizes = [int(s) for s in re.findall(r'(\d+) .*libmindoodb_ffi\.so', listing)]
    assert len(sizes) == 3, listing
    return {'SIZE': f'{min(sizes) / 1e6:.0f} to {max(sizes) / 1e6:.0f}'}


def jvm(to):
    built(ROOT / 'build/maven-jvm', to / 'maven')
    copy(B / 'jvm', to / 'example', 'example', 'gradle', 'gradlew', 'gradle.properties', 'build.gradle.kts', 'settings.gradle.kts')
    edit(to / 'example/settings.gradle.kts', ('include(":example", ":mindoodb")', 'include(":example")'),
         ('mavenCentral() } }\nrootProject', 'mavenCentral(); maven(uri("../maven")) } }\nrootProject'))
    edit(to / 'example/example/build.gradle.kts', ('project(":mindoodb")', f'"de.mindoo:mindoodb-jvm:{VERSION}"'))
    (to / '.gitignore').write_text('.gradle/\n.kotlin/\nexample/**/build/\n.idea/\n.DS_Store\n')
    jar = to / f'maven/de/mindoo/mindoodb-jvm/{VERSION}/mindoodb-jvm-{VERSION}.jar'
    listing = subprocess.run(['unzip', '-l', str(jar)], capture_output=True, text=True, check=True).stdout
    assert len(re.findall(r'mindoodb_ffi\.(?:so|dylib|dll)', listing)) == 5, listing
    return {'SIZE': megabytes(jar)}


def flutter(to):
    copy(B / 'dart', to, 'pubspec.yaml', 'lib', 'hook', 'test', 'example')
    built(B / 'dart/native', to / 'native')
    assert len(list((to / 'native').iterdir())) == 8
    (to / 'example/README.md').write_text('A small notes app with MindooDB: `flutter run`. See the README of the package.\n')
    (to / '.gitignore').write_text('.dart_tool/\nbuild/\npubspec.lock\n!example/pubspec.lock\n.flutter-plugins*\n.DS_Store\n')
    return {'SIZE': megabytes(to / 'native/ios_arm64/libmindoodb_dart.dylib')}


def react_native(to):
    copy(B / 'react-native', to, 'MindooDB.podspec', 'android', 'example', 'expo-plugin.cjs')
    for part in ['dist', 'ios', 'android/src/main/jniLibs']:
        built(B / 'react-native' / part, to / part)
    package = json.loads((B / 'react-native/package.json').read_text())
    ubjs = package['peerDependencies']['@ubjs/react-native']
    # What only a build needs.
    del package['scripts'], package['devDependencies']
    package['imports']['#core'] = package['imports']['#core']['default']
    package['version'] = VERSION
    (to / 'package.json').write_text(json.dumps(package, indent=2) + '\n')
    (to / '.gitignore').write_text('node_modules/\nPods/\nexample/ios/build/\nexample/android/.gradle/\nexample/android/**/build/\n.DS_Store\n')
    return {'SIZE': megabytes(to / 'ios/mindoodb_rn.xcframework/ios-arm64/mindoodb_rn.framework/mindoodb_rn'), 'UBJS': ubjs}


def web(to):
    for part in ['web/src', 'web/wasm', 'react-native/src']:
        built(B / 'web/dist' / part, to / 'dist' / part)
    package = json.loads((B / 'web/package.json').read_text()) | {'version': VERSION}
    (to / 'package.json').write_text(json.dumps(package, indent=2) + '\n')
    copy(ROOT / 'sdks/web-example', to / 'example', '.')
    (to / '.gitignore').write_text('node_modules/\n.DS_Store\n')
    wasm = (to / 'dist/web/wasm/mindoodb_wasm_bg.wasm').read_bytes()
    return {'SIZE': f'{len(gzip.compress(wasm)) / 1e6:.1f}'}


def node(to):
    for part in ['dist', 'native']:
        built(B / 'node' / part, to / part)
    package = json.loads((B / 'node/package.json').read_text()) | {'version': VERSION}
    (to / 'package.json').write_text(json.dumps(package, indent=2) + '\n')
    copy(ROOT / 'sdks/node-example', to / 'example', '.')
    (to / '.gitignore').write_text('node_modules/\nexample/data/\n.DS_Store\n')
    libraries = [p for p in (to / 'native').rglob('*') if p.is_file()]
    assert len(libraries) == 5, f'only {libraries}'
    return {'SIZE': f'{sum(p.stat().st_size for p in libraries) / 1e6:.0f}'}


def rust(to):
    """The source, for Cargo builds it with the program."""
    crates = {'sdk': 'mindoodb', 'core': 'mindoodb-core', 'iroh': 'mdb-iroh'}
    for name, here in crates.items():
        copy(ROOT / 'crates' / name, to / 'crates' / here, 'Cargo.toml', 'src', *(['build.rs', 'examples', 'tests'] if name == 'sdk' else []))
        # What only the tests of this repository need.
        edited = re.sub(r'\n(?:#.*\n)*\[(?:target\..*\.)?dev-dependencies\]\n(?:[^\[\n].*\n|\n)*', '\n', (to / 'crates' / here / 'Cargo.toml').read_text()) if name != 'sdk' else \
            (to / 'crates' / here / 'Cargo.toml').read_text().replace('path = "../iroh"', 'path = "../mdb-iroh"')
        (to / 'crates' / here / 'Cargo.toml').write_text(edited.rstrip() + '\n')
    copy(ROOT, to, 'Cargo.toml', '.cargo')
    settings = (to / '.cargo/config.toml').read_text()
    (to / '.cargo/config.toml').write_text(settings[:settings.index('\n# Nothing that runs may take all the memory')])
    text = (to / 'Cargo.toml').read_text()
    text = re.sub(r'members = \[.*\]', 'members = ["crates/*"]\ndefault-members = ["crates/mindoodb"]', text).replace('path = "crates/core"', 'path = "crates/mindoodb-core"')
    text = re.sub(r'^version = ".*"', f'version = "{VERSION}"', text, flags=re.M)
    # The profiles are for building here; those of a dependency do not count.
    (to / 'Cargo.toml').write_text(text[:text.index('[profile.release]')] + '[profile.dev.package."*"]\nopt-level = 2\n[profile.dev.package.mindoodb-core]\nopt-level = 2\n')
    (to / '.gitignore').write_text('target/\nCargo.lock\n.DS_Store\n')
    return {}


def nobody(file):
    file.uid = file.gid = 0
    file.uname = file.gname = ''
    return file


def blood(to):
    """The packages and the module for apps. The library is loaded by get-library.sh from the release, which checks it."""
    copy(B / 'blood', to, 'mindoodb', 'direct', 'tests', 'examples', 'npm', 'package.json', 'workspace.blood', 'AGENTS.md', 'CLAUDE.md')
    for p in to.rglob('*'):
        if p.is_file() and p.suffix in ('.blood', '.json', '.sh'):
            p.write_text(re.sub(r'(?<![\d.])0\.0\.0(?![\d.])', VERSION, p.read_text()))
    (to / '.gitignore').write_text('mindoodb-lib/\n.blood/\nnode_modules/\n.DS_Store\n')
    files = ROOT / 'build/sdks/symbols/blood'
    shutil.rmtree(files, ignore_errors=True)
    files.mkdir(parents=True)
    sums = ''
    for at in sorted((B / 'blood/library').glob('*-*')):
        name = files / f'mindoodb-blood-{VERSION}-{at.name}.tar.gz'
        (at / 'THIRD-PARTY.txt').write_text(notices(*CRATE['blood']))
        shutil.copy2(ROOT / 'LICENSE', at / 'LICENSE')
        with tarfile.open(name, 'w:gz') as tar:
            for f in ['LICENSE', 'THIRD-PARTY.txt', *sorted(p.name for p in at.glob('*.a'))]:
                tar.add(at / f, f, filter=nobody)
        sums += f'{at.name} {hashlib.sha256(name.read_bytes()).hexdigest()}\n'
        print(f'    {name.name}: {megabytes(name)} MB')
    assert sums, 'the library is missing: run build.sh first'
    edit(to / 'direct/get-library.sh', ("SUMS='\n'", f"SUMS='\n{sums}'"))
    return {}


def symbols(sdk):
    """What turns the addresses in a crash report into functions, files and lines. Too much for a repository, so it goes into the release."""
    if sdk not in ['swift', 'android', 'flutter', 'react-native', 'jvm', 'node']:
        return
    at, to = ROOT / 'build/symbols' / sdk, ROOT / 'build/sdks/symbols' / sdk
    shutil.rmtree(to, ignore_errors=True)
    to.mkdir(parents=True)
    if sdk in ['jvm', 'node']:
        for system, what, count in [('macos', '*/*.dSYM', 2), ('linux', '*/*.so', 2), ('windows', '*/*.pdb', 1)]:
            found = sorted(p.relative_to(at / system) for p in (at / system).glob(what))
            assert len(found) == count, f'{at / system}: {found}'
            subprocess.run(['zip', '-qr', to / f'mindoodb-{sdk}-{VERSION}-{system}-debug-symbols.zip', *found], cwd=at / system, check=True)
        for p in sorted(to.iterdir()):
            print(f'    {p.name}: {megabytes(p)} MB')
        return
    apple = sorted({p.relative_to(at) for p in at.rglob('*.dSYM')})
    phones = sorted(p.relative_to(at / 'android') for p in at.glob('android/*/*.so'))
    assert len(apple) == {'swift': 3, 'android': 0, 'flutter': 5, 'react-native': 2}[sdk], f'{at}: {apple}'
    assert len(phones) == {'swift': 0, 'android': 3, 'flutter': 3, 'react-native': 2}[sdk], f'{at}: {phones}'
    if apple:
        subprocess.run(['zip', '-qr', to / f'mindoodb-{sdk}-{VERSION}-dSYMs.zip', *apple], cwd=at, check=True)
    if phones:
        subprocess.run(['zip', '-qr', to / f'mindoodb-{sdk}-{VERSION}-native-debug-symbols.zip', *phones], cwd=at / 'android', check=True)
    for p in to.iterdir():
        print(f'    {p.name}: {megabytes(p)} MB')


MAKE = {'swift': swift, 'android': android, 'jvm': jvm, 'flutter': flutter, 'react-native': react_native, 'web': web, 'node': node, 'rust': rust, 'blood': blood}


def make(sdk):
    repo = f'mindoodb-sdk-{sdk}'
    to = ROOT / 'build/sdks' / repo
    shutil.rmtree(to, ignore_errors=True)
    to.mkdir(parents=True)
    values = MAKE[sdk](to) | {'PLATFORM': PLATFORM[sdk], 'VERSION': VERSION, 'REPO': repo, 'URL': f'https://github.com/{OWNER}/{repo}'}
    readme = (ROOT / f'sdks/readme/{sdk}.md').read_text().replace('@COMMON@', (ROOT / 'sdks/readme/common.md').read_text().strip())
    for name, value in values.items():
        readme = readme.replace(f'@{name}@', value)
    assert not (left := re.findall(r'@[A-Z]+@', readme)), left
    (to / 'README.md').write_text(readme)
    shutil.copy2(ROOT / 'LICENSE', to / 'LICENSE')
    (to / 'THIRD-PARTY.txt').write_text(notices(*CRATE[sdk]))
    # Blood has one of its own, because everything works by questions there.
    text = (B / 'blood/GUIDE.md').read_text() if sdk == 'blood' else guide(LANGUAGE.get(sdk, sdk), (ROOT / 'docs/guide.md').read_text())
    (to / 'GUIDE.md').write_text(text)
    files = [p for p in to.rglob('*') if p.is_file() and not p.is_symlink()]
    for p in files:
        assert p.stat().st_size < LARGEST, f'{p} is too large for GitHub'
        # Nothing about the machine it was made on.
        if p.stat().st_size < 1_000_000 and str(Path.home()).encode() in p.read_bytes():
            raise AssertionError(f'{p} names {Path.home()}')
    print(f'{repo}: {len(files)} files, {sum(p.stat().st_size for p in files) / 1e6:.0f} MB')
    symbols(sdk)


subprocess.run([sys.executable, ROOT / 'sdks/kinds.py'], check=True)
for sdk in sys.argv[1:] or MAKE:
    make(sdk)
