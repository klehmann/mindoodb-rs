"""Takes the objects that are named in a list out of an archive, as they are:
python3 objects.py ARCHIVE LIST OUT"""
import sys

archive, names, out = sys.argv[1:]
with open(archive, 'rb') as f:
    data = f.read()
with open(names) as f:
    missing = set(f.read().split('\n')) - {''}
assert missing, 'the library was built without line numbers'
parts, at = [b'!<arch>\n'], 8
while at < len(data):
    name, size = data[at:at + 16].decode().strip(), int(data[at + 48:at + 58])
    if name.startswith('#1/'):
        name = data[at + 60:at + 60 + int(name[3:])].rstrip(b'\0').decode()
    end = at + 60 + size + size % 2
    if name in missing:
        parts.append(data[at:end])
        missing.remove(name)
    at = end
assert not missing, missing
with open(out, 'wb') as f:
    f.writelines(parts)
