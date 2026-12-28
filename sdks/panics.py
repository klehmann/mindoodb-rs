"""Lets a generated interface for Swift or Kotlin ask where a panic was, which UniFFI does not say:
python3 panics.py FILE…"""
import sys

CHANGES = {
    '.swift': ('UniffiInternalError.rustPanic(try FfiConverterString.lift(callStatus.errorBuf))', 'UniffiInternalError.rustPanic(panicWithPlace(message: try FfiConverterString.lift(callStatus.errorBuf)))'),
    '.kt': ('InternalException(FfiConverterString.lift(status.error_buf))', 'InternalException(panicWithPlace(FfiConverterString.lift(status.error_buf)))'),
}
for name in sys.argv[1:]:
    old, new = next(change for end, change in CHANGES.items() if name.endswith(end))
    with open(name) as f:
        text = f.read()
    assert text.count(old) == 1, f'{name}: UniFFI writes this in another way now'
    with open(name, 'w') as f:
        f.write(text.replace(old, new))
