"""The README and the guide of each SDK as one text for the documents for coding agents, `/llms/<sdk>.txt` of the website:
python3 sdks/website_manuals.py <website>/src/data/manuals [<checkout of mindoodb-sdk-blood>]
sdks/make.py must have run."""
import re, sys
from pathlib import Path

from guide import guide

ROOT = Path(__file__).resolve().parent.parent
SDKS = {'swift': 'swift', 'android': 'kotlin', 'jvm': 'jvm', 'flutter': 'dart', 'react-native': 'react-native', 'web': 'web', 'node': 'node', 'rust': 'rust'}
# Only true as long as the repositories are private.
PRIVATE = [r'^> \*\*Not public yet\.\*\*.*\n\n', r'^As long as this repository is private,.*\n', r' Xcode has to be signed in to a GitHub\n\s*account that may see this repository \(Settings › Accounts\)\.',
           r'^`flutter pub get` needs a git that may read this repository\. ', r'^Git has to be able to read this repository\. ', r'^## While this repository is private\n.*?(?=^## )']


def one(readme, text, repository):
    for p in PRIVATE:
        readme = re.sub(p, '', readme, flags=re.M | (re.S if 'While' in p else 0))
    assert not re.search(r'\bprivate[.:,]|repository is private|may (see|read) this', readme), repository
    readme = re.sub(r'^# .*\n+', '', readme)
    text = re.sub(r'^# .*\n+', '', text)
    out = f'# Set up\n\n{readme.strip()}\n\n# Guide\n\n{text.strip()}\n'
    out = out.replace('**[The guide](GUIDE.md)**', '**The guide** below').replace('[The guide](GUIDE.md)', 'The guide below').replace('](GUIDE.md#', '](#').replace('[README](README.md)', 'setup above')
    out = re.sub(r'\]\((?!https?:|#)([^)]+)\)', rf']({repository}/blob/main/\1)', out)
    out = out.replace('Add the package as the README says', 'Add the package as described above')
    out = re.sub(r'^`example`(?= is )', f'`example` in the [repository]({repository})', out, flags=re.M)
    names = {re.sub(r'[^\w\- ]', '', h.lower()).replace(' ', '-') for h in re.findall(r'^#+ (.*)$', out, re.M)}
    for link in re.findall(r'\]\(#([^)]+)\)', out):
        assert link in names, f'{repository}: #{link}'
    return out


if __name__ == '__main__':
    to = Path(sys.argv[1])
    to.mkdir(exist_ok=True)
    for name, language in SDKS.items():
        # As make.py has filled it in, with the sizes.
        readme = (ROOT / f'build/sdks/mindoodb-sdk-{name}/README.md').read_text()
        (to / f'{name}.md').write_text(one(readme, guide(language, (ROOT / 'docs/guide.md').read_text()), f'https://github.com/klehmann/mindoodb-sdk-{name}'))
    if sys.argv[2:]:
        blood = Path(sys.argv[2])
        (to / 'blood.md').write_text(one((blood / 'README.md').read_text(), (blood / 'GUIDE.md').read_text(), 'https://github.com/klehmann/mindoodb-sdk-blood'))
