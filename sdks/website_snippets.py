"""The snippets for the website, word for word out of docs/guide.md: python3 sdks/website_snippets.py <website>/src/data/snippets"""
import re, sys, textwrap
from pathlib import Path

# The step on the website, and the blocks of the guide for it: heading, and which one below it (from 0), and which line if not all.
STEPS = {
    'create': [('@create', 0)],
    'open': [('@open', 0)],
    'publish': [('Now with a second person', 0, 0)],
    'invite': [('Now with a second person', 0, 1)],
    'ask': [('Now with a second person', 1)],
    'approve': [('Now with a second person', 2)],
    'enter': [('Now with a second person', 3)],
    'request': [("Without a link, or with the administrator's help", 0)],
    'device': [('Another device of your own', 0), ('Another device of your own', 1), ('Another device of your own', 2)],
    'shareAdminKey': [('An administrator with more than one device', 0)],
    'openAdminKey': [('An administrator with more than one device', 1)],
    'removeDevice': [('Another device of your own', 3)],
    'contacts': [('When all devices are lost', 0)],
    'comeBack': [('When all devices are lost', 1)],
    'write': [('Write, read, change, delete', 0)],
    'edit': [('Values that merge', 1)],
    'live': [('@live', 0)],
    'sync': [('Sync, and how far it is', 0)],
    'files': [('A photo', 0)],
    'query': [('Which documents', 0)],
    'aggregate': [('Count and add up', 0)],
    'search': [('Words', 0)],
    'view': [('Categories and totals', 0)],
    'rows': [('What is in a row', 0)],
    'related': [('Documents that belong together', 0)],
    'near': [('Near in meaning', 0)],
    'map': [('Near on the map', 0)],
    'history': [('History', 0)],
    'version': [('History', 1)],
    'restore': [('History', 2)],
    'timeTravel': [('As it was, and at the same time', 0)],
    'bringBack': [('As it was, and at the same time', 1)],
    'drafts': [('Drafts', 0)],
    'rights': [('Groups, rights, and people who leave', 0)],
    'readers': [('Only for some people', 0)],
    'leave': [('Groups, rights, and people who leave', 1)],
}
# What the guide only shows inside of an example for the screen.
OWN = {
    'swift': {
        '@create': 'let directory = URL.applicationSupportDirectory.appending(path: "team")\n'
                   'let team = try await Tenant.create(at: directory, label: "Our shopping", name: "Anna Smith/Acme", password: password)',
        '@open': 'if Tenant.exists(at: directory) {\n    let team = try await Tenant.open(at: directory, password: password)\n}',
        '@live': 'for try await rows in notes.observe(where: .field("done") == false, sortBy: ["title"]) {\n'
                 '    showList(rows)   // now, and again after every change\n}',
    },
    'kotlin': {
        '@create': 'val directory = File(filesDir, "team")\n'
                   'val team = Tenant.create(directory, "Our shopping", "Anna Smith/Acme", password)',
        '@open': 'if (Tenant.exists(directory)) {\n    val team = Tenant.open(directory, password)\n}',
        '@live': 'notes.observe<Item>(field("done") eq false, sortBy = listOf(Sort.ascending("title"))).collect { rows ->\n'
                 '    showList(rows)   // now, and again after every change\n}',
    },
    'dart': {
        '@create': "await Tenant.load();\nfinal directory = '${(await getApplicationSupportDirectory()).path}/team';\n"
                   "final team = await Tenant.create(directory, label: 'Our shopping', name: 'Anna Smith/Acme', password: password);",
        '@open': 'if (Tenant.exists(directory)) {\n  final team = await Tenant.open(directory, password: password);\n}',
        '@live': "final subscription = notes.observe(where: field('done').equals(false), sortBy: const [Sort.ascending('title')]).listen((rows) {\n"
                 '  showList(rows); // now, and again after every change\n});\n// later\nawait subscription.cancel();',
    },
    'react-native': {
        '@create': "import { Tenant } from 'mindoodb-react-native';\n\n"
                   "const team = await Tenant.create(directory, { label: 'Our shopping', name: 'Anna Smith/Acme', password });",
        '@open': 'if (await Tenant.exists(directory)) {\n  const team = await Tenant.open(directory, { password });\n}',
        '@live': "import { useQuery } from 'mindoodb-react-native/react';\n\n"
                 "// In a component: draws again after every change\n"
                 "const { rows } = useQuery(notes, { filter: eq(field('done'), false), sortBy: [{ field: 'title' }] });",
    },
    'rust': {
        '@create': 'let directory = PathBuf::from("data/team");\n'
                   'let team = Tenant::create(&directory, "Our shopping", "Anna Smith/Acme", &password)?;',
        '@open': 'if Tenant::exists(&directory) {\n    let team = Tenant::open(&directory, &password)?;\n}',
        '@live': 'for rows in notes.observe::<Item>(Query::from(field("done").eq(false)).sort(Sort::ascending("title")))? {\n'
                 '    show_list(rows?);   // now, and again after every change\n}',
    },
}
# For Blood, whose SDK has a guide of its own: out of sdks/blood/snippets_tests.blood, and what it cannot do yet.
NOT_YET = {
    'aggregate': 'A view with .Sum columns gives totals for each category.',
    'related': 'Ask the other database with a query of its own.',
    'near': '',
    'map': '',
    'timeTravel': 'For a single document there is find_after, see "Look at an old version".',
    'drafts': '',
    'rights': 'Set them with another SDK; they apply here as well.',
    'readers': '',
    'leave': '',
}
FILES = {'swift': 'swift', 'kotlin': 'kotlin', 'dart': 'dart', 'react-native': 'reactNative', 'rust': 'rust'}


def blocks(text):
    """The code below each heading."""
    out, name, lines, i = {}, '', text.split('\n'), 0
    while i < len(lines):
        if m := re.match(r'#+ (.*)', lines[i]):
            name = m[1]
        elif lines[i].startswith('```'):
            end = lines.index('```', i + 1)
            out.setdefault(name, []).append('\n'.join(lines[i + 1:end]))
            i = end
        i += 1
    return out


def blood():
    text = (Path(__file__).parent / 'blood/snippets_tests.blood').read_text()
    text = re.sub(r' *// @skip\n.*?// @unskip\n', '', text, flags=re.S)
    found = {m[1]: textwrap.dedent(m[2]).rstrip() for m in re.finditer(r'// @step (\w+)\n(.*?) *// @end', text, re.S)}
    out = {}
    for step in STEPS:
        assert (step in found) != (step in NOT_YET), step
        out[step] = found.get(step) or f'// Not in MindooDB for Blood yet. {NOT_YET[step]}'.rstrip()
    return out | {'quickstart': found['quickstart']}


def snippets(sdk, text):
    found, out = blocks(text), {}
    for step, parts in STEPS.items():
        codes = []
        for heading, n, *line in parts:
            code = OWN[sdk][heading] if heading[0] == '@' else found[heading][n]
            codes.append(code.split('\n')[line[0]] if line else code)
        if step == 'device':
            says = ['1. The new device asks, under the same name', '2. A device that is in already vouches for it',
                    '3. The new device gets in with the address of the server']
            codes = [f'// {t}\n{c}' for t, c in zip(says, codes)]
        out[step] = '\n\n'.join(codes)
        if sdk == 'rust':
            # The guide has the comments below each other.
            out[step] = re.sub(r';  +//', ';   //', out[step])
    return out


if __name__ == '__main__':
    sys.path.insert(0, str(Path(__file__).parent))
    from guide import guide
    text = (Path(__file__).parent.parent / 'docs/guide.md').read_text()
    pages = [(sdk, name, snippets(sdk, guide(sdk, text)), 'out of the guide of the SDK, which is compiled there') for sdk, name in FILES.items()]
    pages.append(('blood', 'blood', blood(), 'out of a test that runs them against a server'))
    for sdk, name, code, source in pages:
        esc = lambda s: s.replace('\\', '\\\\').replace('`', '\\`').replace('${', '\\${')
        body = ''.join(f'\t{k}: `{esc(v)}`,\n' for k, v in code.items())
        (Path(sys.argv[1]) / f'{name}.ts').write_text(
            f'/** The snippets of `/[locale]/learn`, word for word {source}. */\n'
            f'export const {name}: Record<string, string> = {{\n{body}}};\n')
        if '-p' in sys.argv:
            for k, v in code.items(): print(f'--- {sdk} {k}\n{v}')
