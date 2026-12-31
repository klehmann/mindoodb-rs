"""Checks that every wrapper and the guide know all kinds of errors of the core: python3 sdks/kinds.py [clone of Blood's SDK]"""
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KINDS = set(re.findall(r'Self::\w+ => "(\w+)"', (ROOT / 'crates/core/src/error.rs').read_text()))
assert len(KINDS) > 20
PLACES = {
    ROOT / 'bindings/swift/Sources/MindooDB/Errors.swift': r'^    case (\w+)$',
    ROOT / 'bindings/android/mindoodb/src/main/java/de/mindoo/mindoodb/Errors.kt': r'^    \w+\("(\w+)"\),$',
    ROOT / 'bindings/dart/lib/src/errors.dart': r'^  (\w+)[,;]$',
    ROOT / 'bindings/react-native/src/mindooError.ts': r"^  \| '(\w+)';?$",
    ROOT / 'docs/guide.md': r'^\| ((?:`\w+`(?:, )?)+) \|',
}
if sys.argv[1:]:
    PLACES[Path(sys.argv[1]) / 'mindoodb/ask.blood'] = r'^    @std.Json\(rename: "(\w+)"\) \w+$'
for file, pattern in PLACES.items():
    found = {name for line in re.findall(pattern, file.read_text(), re.M) for name in re.findall(r'\w+', line)}
    if file.suffix == '.md':
        found &= KINDS
    assert found == KINDS, f'{file}: {found ^ KINDS}'
