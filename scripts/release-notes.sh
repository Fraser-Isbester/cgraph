#!/bin/sh
# Print the CHANGELOG.md section for a version. Fails if there is none.
set -eu
awk -v v="$1" '
  /^## / { on = ($2 == v); if (on) found = 1; next }
  on { print }
  END { exit !found }
' "$(dirname "$0")/../CHANGELOG.md" || { echo "CHANGELOG.md has no section for $1" >&2; exit 1; }
