#!/usr/bin/env bash
# Puts what make.py made on GitHub, each in its own PRIVATE repository, with the version as a tag. A
# version that is there already is never changed.
#   sdks/push.sh swift|android|jvm|flutter|react-native|web|rust …
set -euo pipefail
cd "$(dirname "$0")/.."; W=$PWD; OWNER=klehmann
VERSION=$(sed -n "s/^VERSION = '\(.*\)'/\1/p" sdks/make.py)
for sdk in "$@"; do
  repo=mindoodb-sdk-$sdk; from=$W/build/sdks/$repo; at=$W/.data/sdks/$repo
  [ -f "$from/README.md" ] || { echo "$repo: run make.py first"; exit 1; }
  gh repo view "$OWNER/$repo" > /dev/null 2>&1 ||
    gh repo create "$OWNER/$repo" --private --description "MindooDB SDK: $sdk (built from mindoodb-rs)" > /dev/null
  [ "$(gh repo view "$OWNER/$repo" --json visibility --jq .visibility)" = PRIVATE ] || { echo "$repo is not private"; exit 1; }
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
  echo "https://github.com/$OWNER/$repo $VERSION"
done
