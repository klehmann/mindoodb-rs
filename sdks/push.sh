#!/usr/bin/env bash
# Puts what make.py made on GitHub, each in its own repository, with the version as a tag. A
# version that is there already is never changed.
#   sdks/push.sh swift|android|jvm|flutter|react-native|web|rust|blood …
set -euo pipefail
cd "$(dirname "$0")/.."; W=$PWD; OWNER=klehmann
VERSION=$(sed -n "s/^VERSION = '\(.*\)'/\1/p" sdks/make.py)
for sdk in "$@"; do
  repo=mindoodb-sdk-$sdk; from=$W/build/sdks/$repo; at=$W/.data/sdks/$repo
  [ -f "$from/README.md" ] || { echo "$repo: run make.py first"; exit 1; }
  gh repo view "$OWNER/$repo" > /dev/null 2>&1 ||
    gh repo create "$OWNER/$repo" --private --description "MindooDB SDK: $sdk (built from mindoodb-rs)" > /dev/null
  rm -rf "$at"; mkdir -p "${at%/*}"
  git clone -q --depth 1 "https://github.com/$OWNER/$repo.git" "$at"
  if git -C "$at" ls-remote --exit-code --tags origin "$VERSION" > /dev/null; then echo "$repo has $VERSION already: raise VERSION in make.py"; exit 1; fi
  rsync -a --delete --exclude /.git "$from/" "$at/"
  cd "$at"
  git checkout -q -B main; git add -A
  git -c http.postBuffer=524288000 commit -q -m "MindooDB $VERSION" -m "Built from mindoodb-rs $(git -C "$W" rev-parse --short HEAD)" \
    -m "Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>"
  git tag "$VERSION"
  git -c http.postBuffer=524288000 push -q origin main "$VERSION"
  cd "$W"; rm -rf "$at"
  files=("$W/build/sdks/symbols/$sdk"/*)
  notes="The files below are only for reading crash reports, see the README. An app needs none of them."
  [ "$sdk" != blood ] || notes="The library for programs. direct/get-library.sh loads it and compares its checksum, see the README."
  [ ! -e "${files[0]}" ] || gh release create "$VERSION" "${files[@]}" -R "$OWNER/$repo" --verify-tag --prerelease --title "MindooDB $VERSION" \
    --notes "$(cat sdks/changes.md; echo; echo "$notes")" > /dev/null
  echo "https://github.com/$OWNER/$repo $VERSION"
done
