#!/usr/bin/env python3
"""The licences of what is built into a library, for THIRD-PARTY.txt beside it.

    python3 sdks/notices.py mindoodb-ffi|mindoodb_dart|mindoodb-rn|mindoodb-wasm|mindoodb|mdb-server [TARGET …]"""
import json, subprocess, sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAMES = ('license', 'licence', 'copying', 'notice', 'unlicense', 'copyright')
MPL = 'https://mozilla.org/MPL/2.0/'
MIT = '''Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files
(the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR
ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH
THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.'''


def cargo(*args):
    return subprocess.run(['cargo', *args], cwd=ROOT, capture_output=True, text=True, check=True).stdout


def built_in(crate, targets):
    """Names and versions. Code that only runs while building is not in the library, but C sources that are compiled are:
    they come as a dependency for building."""
    found = set()
    for target in targets:
        for edges in ['normal,no-proc-macro', 'normal,build,no-proc-macro']:
            lines = cargo('tree', '-p', crate, '-e', edges, '--prefix', 'none', '--target', target, '-f', '{p}').splitlines()
            for line in lines:
                name, version = line.split()[:2]
                if edges.startswith('normal,no') or name.endswith('-src'):
                    found.add((name, version.lstrip('v')))
    return found


def texts(package):
    """All files with a licence, also those of C sources inside."""
    home = Path(package['manifest_path']).parent
    files = [p for depth in ['*', '*/*'] for p in home.glob(depth) if p.is_file() and p.name.lower().startswith(NAMES)]
    # Of several licences to choose from it is the one that MindooDB has too.
    choice = (package['license'] or '').replace('/', ' OR ')
    if 'Apache-2.0' in choice and 'AND' not in choice:
        files = [p for p in files if any(n in p.name.lower() for n in ('apache', 'notice', 'copyright'))] or files
    files = [p for p in files if p.suffix not in ('.rs', '.c', '.h', '.py', '.json', '.toml')]
    out = [p.read_text(errors='replace').strip() for p in sorted(files)]
    if out:
        return out
    who = ', '.join(package['authors']) or f"the authors of {package['name']}"
    if 'Apache-2.0' in choice and 'AND' not in choice:
        return ['Apache License 2.0, http://www.apache.org/licenses/LICENSE-2.0']
    if 'MIT' in choice:
        return [f'Copyright (c) {who}\n\n{MIT}']
    if 'MPL-2.0' in choice:
        return [f'Mozilla Public License 2.0, {MPL}. Used without changes; the source is at the address above.']
    if package['license'] == 'Unlicense':
        return ['Public domain, https://unlicense.org']
    if 'BSD-3-Clause' in choice:
        return [f'Copyright (c) {who}\n\nBSD 3-Clause License, https://opensource.org/license/bsd-3-clause']
    raise AssertionError(f"{package['name']}: no text for {package['license']}")


def notices(crate, targets):
    packages = {(p['name'], p['version']): p for p in json.loads(cargo('metadata', '--format-version', '1'))['packages']}
    by_text, same = defaultdict(list), {}
    # Several with a comma.
    for key in sorted(set().union(*(built_in(c, targets) for c in crate.split(',')))):
        p = packages[key]
        if p['source'] is None:
            continue
        assert p['license'] or p['license_file'], key
        for text in texts(p):
            by_text[same.setdefault(' '.join(text.split()), text)].append(f"{p['name']} {p['version']} ({p['license'] or 'see below'}) {p['repository'] or p['homepage'] or ''}".strip())
    line = '\n\n' + '=' * 100 + '\n\n'
    head = 'MindooDB contains the following software of others. Each part names the packages first, then their licence.'
    return line.join([head, *('\n'.join(names) + '\n\n' + text for text, names in sorted(by_text.items(), key=lambda t: t[1][0].lower()))]) + '\n'


if __name__ == '__main__':
    print(notices(sys.argv[1], sys.argv[2:] or ['all']), end='')
