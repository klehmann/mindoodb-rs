"""Checks the documents for coding agents in the built website: python3 sdks/website_llms.py <website>
Each has every step of the Learning Center in its language and no link that leads nowhere. The two programs of the one for TypeScript
are compiled, and the one for Node.js runs twice: the second time it must find what the first one wrote. MINDOODB_DIR names a built mindoodb."""
import os, re, subprocess, sys, tempfile
from pathlib import Path

from snippets_compile import ROOT, of_website

SNIPPETS = {'typescript': 'typescript', 'swift': 'swift', 'android': 'kotlin', 'jvm': 'kotlin', 'flutter': 'dart', 'react-native': 'reactNative', 'rust': 'rust', 'blood': 'blood'}


def slug(heading):
    return re.sub(r'[^\w\- ]', '', heading.lower()).replace(' ', '-')


def outside_of_code(text):
    return re.sub(r'^```.*?^```$', '', text, flags=re.S | re.M)


if __name__ == '__main__':
    website = Path(sys.argv[1]).resolve()
    dist, bad = website / 'dist', []
    docs = {p.stem: p.read_text() for p in sorted((dist / 'llms').glob('*.txt'))}
    assert set(SNIPPETS) | {'haven-app', 'server'} == set(docs), sorted(docs)
    for name, text in docs.items():
        prose = outside_of_code(text)
        headings = {slug(h) for h in re.findall(r'^#+ (.*)$', prose, re.M)}
        bad += [f'{name}: #{l} leads nowhere' for l in re.findall(r'\]\(#([^)]+)\)', prose) if l not in headings]
        bad += [f'{name}: relative link {l}' for l in re.findall(r'\]\((?!https?:|mailto:|#)([^)]+)\)', prose)]
        bad += [f'{name}: {l} is not on the website' for l in re.findall(r'https://mindoodb\.com(/[^)\s#`]*)', prose) if not (dist / l.strip('/')).exists()]
        bad += [f'{name}: HTML {t}' for t in re.findall(r'</?(?:code|b|a|em)\b[^>]*>|&(?:nbsp|mdash|amp|lt|gt);', re.sub(r'`[^`\n]*`', '', prose))]
        if text.count('\n```') % 2:
            bad.append(f'{name}: a code block does not end')
        if re.search('not public yet|repository is private', text, re.I):
            bad.append(f'{name}: speaks of a private repository')
        if name in SNIPPETS:
            bad += [f'{name}: without the step {step}' for step, code in of_website(website, SNIPPETS[name]).items() if code.strip() not in text and step != 'quickstart']
        print(f'{name}: {len(text) // 1000} KB')
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        mindoodb = Path(os.environ['MINDOODB_DIR']).resolve()
        (folder / 'node_modules').mkdir()
        (folder / 'node_modules/mindoodb').symlink_to(mindoodb)
        node, browser = re.findall(r'^## (?:Node\.js|Browser): .*?^```typescript\n(.*?)^```$', docs['typescript'], re.S | re.M)
        (folder / 'package.json').write_text('{"type": "module"}')
        (folder / 'app.mts').write_text(node)
        (folder / 'browser.mts').write_text(browser + '\nexport { factory };\n')
        run = lambda *a: subprocess.run(a, cwd=folder, env=os.environ | {'ADMIN_PASSWORD': 'one', 'PASSWORD': 'two'}, stdin=subprocess.DEVNULL, capture_output=True, text=True)
        out = run(str(website / 'node_modules/.bin/tsc'), '--noEmit', '--strict', '--skipLibCheck', '--module', 'nodenext', '--target', 'es2022', '--lib', 'esnext,dom', '--types', 'node',
                  '--typeRoots', str(mindoodb / 'node_modules/@types'), 'app.mts', 'browser.mts')
        if out.returncode:
            bad.append(out.stdout)
        for n in (1, 2):
            out = run('node', '--experimental-strip-types', 'app.mts')
            if f'documents: {n}\n' not in out.stdout:
                bad.append(f'the program for Node.js, start {n}: {out.stdout[-500:]}{out.stderr[-1500:]}')
    print('\n'.join(bad) or 'all good')
    sys.exit(bool(bad))
