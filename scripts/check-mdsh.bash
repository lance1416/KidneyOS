#!/usr/bin/env bash

# Checks that the mdsh-generated sections of every tracked Markdown file are up
# to date.

set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
status=0
while IFS= read -r -d '' file; do
  # mdsh resolves includes relative to the current directory.
  if ! output=$(cd "$(dirname "$file")" && mdsh --frozen -i "$(basename "$file")" 2>&1); then
    echo "$output" >&2
    echo "mdsh: $file is out of date; run 'mdsh -i $file' to update it." >&2
    status=1
  fi
done < <(git ls-files -z -- '*.md')

exit "$status"
