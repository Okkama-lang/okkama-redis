#!/usr/bin/env bash
# The README's quickstart must be examples/quickstart.ok, byte for byte, so
# that the code the README shows is the code the test run executes.
set -euo pipefail
cd "$(dirname "$0")/.."
python3 - <<'PY'
import re, sys
readme = open("README.md", encoding="utf-8").read()
m = re.search(r"<!-- quickstart:begin -->\n```typescript\n(.*?)```\n<!-- quickstart:end -->", readme, re.S)
if not m:
    sys.exit("README.md has no quickstart block between the markers")
if m.group(1) != open("examples/quickstart.ok", encoding="utf-8").read():
    sys.exit("README.md quickstart differs from examples/quickstart.ok")
print("README quickstart matches examples/quickstart.ok")
PY
