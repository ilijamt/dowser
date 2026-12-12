#!/bin/sh
# Release notes for a tag: the commit subjects since the previous v* tag, grouped by type.
set -eu

tag=$1
prev=$(git describe --tags --abbrev=0 --match 'v*' "$tag^" 2>/dev/null || true)
subjects=$(git log --no-merges --format='- %s' "${prev:+$prev..}$tag")

section() {
    lines=$(printf '%s\n' "$subjects" | grep -E "$2" || true)
    if [ -n "$lines" ]; then
        printf '### %s\n\n%s\n\n' "$1" "$lines"
    fi
}

section Features '^- feat(\(.*\))?!?:'
section Fixes '^- fix(\(.*\))?!?:'
section Other '^- ' | grep -vE '^- (feat|fix)(\(.*\))?!?:' || true
