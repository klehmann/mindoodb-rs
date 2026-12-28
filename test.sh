#!/usr/bin/env bash
# All tests, four test programs side by side, each with limits for time and memory (see each.py).
set -euo pipefail
cd "$(dirname "$0")"
cargo test -q -p mindoodb-core --doc >/dev/null
exec ./each.py --whole --jobs 4 --limit 300
