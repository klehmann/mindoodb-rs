#!/usr/bin/env bash
# Builds the notes app for the simulator. ../swift/build.sh has to have run.
set -euo pipefail
cd "$(dirname "$0")"; O=$PWD/../../build/ios
xcodebuild -quiet -project Notes.xcodeproj -scheme Notes -configuration Release -destination 'generic/platform=iOS Simulator' -derivedDataPath "$O" build
ls -d "$O"/Build/Products/*/Notes.app
