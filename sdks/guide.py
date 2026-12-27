"""The guide of one SDK, out of docs/guide.md: python3 sdks/guide.py swift|kotlin|jvm|dart|react-native|web|rust"""
import re, sys
from pathlib import Path

FENCES = {'swift': {'swift'}, 'kotlin': {'kotlin'}, 'jvm': {'kotlin'}, 'dart': {'dart'}, 'react-native': {'ts', 'tsx'}, 'web': {'ts', 'tsx'}, 'rust': {'rust'}}
COLUMNS = {'swift': 'Swift', 'kotlin': 'Kotlin', 'jvm': 'Kotlin', 'dart': 'Dart', 'react-native': 'TypeScript', 'web': 'TypeScript', 'rust': 'Rust'}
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


def snake(text):
    """Names in the text as Rust writes them. What stands in quotes or belongs to a design is JSON and stays."""
    def name(code):
        if '"' in code[1] or code[1] in JSON:
            return code[0]
        return '`' + re.sub(r'\b([a-z]+(?:[A-Z][a-z]+)+)\b', lambda m: re.sub('[A-Z]', lambda c: '_' + c[0].lower(), m[1]), code[1]) + '`'
    parts = re.split(r'(^```.*?^```$)', text, flags=re.S | re.M)
    return ''.join(p if p.startswith('```') else re.sub(r'`([^`\n]+)`', name, p) for p in parts)


# Of a design or a query, or in the example app.
JSON = {'totalMode: average'}
# Where Rust has another call than the others.
RUST = {
    '`team["shopping"]`': '`team.database("shopping")`',
    'With `person`, such as': 'With `invitePerson`, for somebody such as',
    '`setAccess` for one database replaces': '`setAccessOf` a database replaces',
    '`clearAccess` takes that back, and without a database it ends all limits.': '`clearAccessOf` takes that back, and `clearAccess` ends all limits.',
    'say `confirmed`: then only': 'use `asConfirmedAt`: then only',
    '`Tenant.': '`Tenant::',
}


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
    if sdk == 'rust':
        for old, new in RUST.items():
            assert old in text, old
            text = text.replace(old, new)
        text = snake(text)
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
