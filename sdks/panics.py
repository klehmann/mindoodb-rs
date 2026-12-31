"""Lets a generated interface for Swift or Kotlin ask where a panic was, which UniFFI does not say, and makes the text of an
error what people read, without its fields:
python3 panics.py FILE…"""
import sys

CHANGES = {
    '.swift': [('UniffiInternalError.rustPanic(try FfiConverterString.lift(callStatus.errorBuf))', 'UniffiInternalError.rustPanic(panicWithPlace(message: try FfiConverterString.lift(callStatus.errorBuf)))'),
               ('        String(reflecting: self)\n', '        guard case .Failed(let reason, _, _, _, _) = self else { return nil }\n        return reason\n'),
               # For Errors.swift.
               ('fileprivate enum UniffiInternalError', 'enum UniffiInternalError')],
    '.kt': [('InternalException(FfiConverterString.lift(status.error_buf))', 'InternalException(panicWithPlace(FfiConverterString.lift(status.error_buf)))'),
            ('get() = "reason=${ `reason` }, kindName=${ `kindName` }, wait=${ `wait` }, attemptsLeft=${ `attemptsLeft` }, isLocked=${ `isLocked` }"', 'get() = `reason`')],
}
for name in sys.argv[1:]:
    changes = next(all for end, all in CHANGES.items() if name.endswith(end))
    with open(name) as f:
        text = f.read()
    for old, new in changes:
        assert text.count(old) == 1, f'{name}: UniFFI writes this in another way now: {old}'
        text = text.replace(old, new)
    with open(name, 'w') as f:
        f.write(text)
