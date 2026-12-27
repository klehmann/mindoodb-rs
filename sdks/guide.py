"""The guide of one SDK, out of docs/guide.md: python3 sdks/guide.py swift|kotlin|jvm|dart|react-native|web"""
import re, sys
from pathlib import Path

FENCES = {'swift': {'swift'}, 'kotlin': {'kotlin'}, 'jvm': {'kotlin'}, 'dart': {'dart'}, 'react-native': {'ts', 'tsx'}, 'web': {'ts', 'tsx'}}
COLUMNS = {'swift': 'Swift', 'kotlin': 'Kotlin', 'jvm': 'Kotlin', 'dart': 'Dart', 'react-native': 'TypeScript', 'web': 'TypeScript'}
LANGUAGES = {f for all in FENCES.values() for f in all}


def cells(row):
    return [c.strip() for c in re.split(r'(?<!\\)\|', row.strip())[1:-1]]


def table(rows, column):
    head = cells(rows[0])
    keep = [i for i, name in enumerate(head) if name == column or name not in COLUMNS.values()]
    if len(keep) == len(head):
        return rows
    out = [[cells(r)[i] for i in keep] for r in rows]
    # The name of the language says nothing any more.
    out[0] = ['' for _ in keep]
    return ['| ' + ' | '.join(r) + ' |' for r in out]


def guide(sdk, text):
    text = re.sub(r'<!-- One text.*?-->\n*', '', text, flags=re.S)
    out, shown, lines, i = [], [], text.split('\n'), 0
    while i < len(lines):
        line = lines[i]
        i += 1
        if m := re.fullmatch(r'<!-- for (.*) -->', line):
            names = m[1].split(',')
            assert set(names) <= set(FENCES), line
            shown.append(sdk in names)
        elif line == '<!-- end -->':
            shown.pop()
        elif line.startswith('```'):
            end = lines.index('```', i)
            block, i = lines[i - 1:end + 1], end + 1
            if all(shown) and (line[3:] not in LANGUAGES or line[3:] in FENCES[sdk]):
                out += block
        elif line.startswith('|'):
            rows = [line]
            while i < len(lines) and lines[i].startswith('|'):
                rows.append(lines[i])
                i += 1
            if all(shown):
                out += table(rows, COLUMNS[sdk])
        elif all(shown):
            out.append(line)
    assert not shown, 'a block has no end'
    text = re.sub(r'\n{3,}', '\n\n', '\n'.join(out)).strip() + '\n'
    if sdk == 'web':
        text = text.replace("'mindoodb-react-native", "'mindoodb-web")
    here = {re.sub(r'[^\w\- ]', '', h.lower()).replace(' ', '-') for h in re.findall(r'^#+ (.*)$', text, re.M)}
    for link in re.findall(r'\]\(#([^)]*)\)', text):
        assert link in here, f'{sdk}: no heading for #{link}'
    # A heading with nothing below it.
    for h in re.findall(r'^(#+ .*)\n\n?(?=#|\Z)', text, re.M):
        assert h in ('# Guide', '## Files'), f'{sdk}: nothing below "{h}"'
    assert '⟨' not in text and '@@' not in text
    return text


if __name__ == '__main__':
    print(guide(sys.argv[1], (Path(__file__).parent.parent / 'docs/guide.md').read_text()), end='')
