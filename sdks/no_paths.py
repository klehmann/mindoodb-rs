"""Takes the home directory of whoever built it out of libraries, where error messages name source files:
python3 no_paths.py FILE…. The length stays the same. On Apple systems they have to be signed again."""
import os, subprocess, sys
from pathlib import Path

home = str(Path.home()).encode()
other = b'/build'.ljust(len(home), b'/')
for name in sys.argv[1:]:
    path = Path(name)
    data = path.read_bytes()
    new = data.replace(home, other)
    assert len(new) == len(data)
    if new != data:
        path.write_bytes(new)
        if '.dSYM/' not in name and (name.endswith('.dylib') or b'\xcf\xfa\xed\xfe' == data[:4] or b'\xca\xfe\xba\xbe' == data[:4]):
            bundle = next((p for p in path.parents if p.suffix == '.framework'), path)
            subprocess.run(['codesign', '--force', '--sign', '-', os.fspath(bundle)], check=True, capture_output=True)
