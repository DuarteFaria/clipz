#!/bin/bash
# Print a version's section of CHANGELOG.md, or fail if it has none.
#
# Usage: ./scripts/release-notes.sh 1.2.0
set -euo pipefail

awk -v heading="## $1" '
  /^## / { found = $0 == heading; next }
  found { print; printed = 1 }
  END { exit !printed }
' "$(dirname "$0")/../CHANGELOG.md"
