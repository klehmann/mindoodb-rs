#!/usr/bin/env bash
# Uses what make.py made like a developer would: a new project takes the package out of a git repository
# by its version, runs the first steps of the README, and the example app is built.
#   sdks/try.sh swift|android|jvm|flutter|react-native|web|node|rust|blood …
# Needs Xcode; ANDROID_HOME and JAVA_HOME; flutter; for the web PLAYWRIGHT_DIR, a directory with Playwright.
set -euo pipefail
cd "$(dirname "$0")/.."; W=$PWD; T=$W/build/try
export LANG=en_US.UTF-8   # for CocoaPods
VERSION=$(sed -n "s/^VERSION = '\(.*\)'/\1/p" sdks/make.py)

swift_() {
  mkdir -p app/Sources/app; cd app
  cat > Package.swift <<X
// swift-tools-version: 6.0
import PackageDescription
let package = Package(name: "app", platforms: [.macOS(.v14)], dependencies: [.package(url: "file://$R", exact: "$VERSION")],
    targets: [.executableTarget(name: "app", dependencies: [.product(name: "MindooDB", package: "${R##*/}")])])
X
  cat > Sources/app/main.swift <<'X'
import Foundation
import MindooDB
let directory = URL.temporaryDirectory.appending(path: UUID().uuidString)
let team = try await Tenant.create(at: directory, label: "Our shopping", name: "Anna Smith/Acme", password: "secret")
let list = team["shopping"]
try await list.create(["title": "Milk", "done": false])
for try await items in list.observe(sortBy: ["title"]) { print("found", items.count, items[0].fields["title"]?.string ?? ""); break }
try FileManager.default.removeItem(at: directory)
X
  swift run -q | tee /dev/stderr | grep -q '^found 1 Milk$'
  xcodebuild -quiet -project "$R/Example/Notes.xcodeproj" -scheme Notes -configuration Release -destination 'generic/platform=iOS Simulator' -derivedDataPath ios build
  xcodebuild -quiet -project "$R/Example/Notes.xcodeproj" -scheme Notes -configuration Release -destination 'generic/platform=iOS' -derivedDataPath ios CODE_SIGNING_ALLOWED=NO build
  # Otherwise it does not find the library when it starts.
  for a in ios/Build/Products/*/Notes.app; do otool -l "$a/Notes" | grep -q '@executable_path/Frameworks'; du -sh "$a"; done
}
android_() {
  cd "$R/example"; ./gradlew -q assembleRelease
  ls -l app/build/outputs/apk/release/*.apk
}
jvm_() {
  mkdir -p app/src/main/kotlin; cd app; cp -R "$R/example/gradle" "$R/example/gradlew" .
  printf 'dependencyResolutionManagement { repositories { mavenCentral(); maven(uri("%s/maven")) } }\n' "$R" > settings.gradle.kts
  cat > build.gradle.kts <<X
plugins { kotlin("jvm") version "2.3.21"; kotlin("plugin.serialization") version "2.3.21"; application }
dependencies { implementation("de.mindoo:mindoodb-jvm:$VERSION") }
application { mainClass = "AppKt" }
X
  cat > src/main/kotlin/App.kt <<'X'
import de.mindoo.mindoodb.*
import java.nio.file.Files
import kotlinx.coroutines.flow.first
import kotlinx.serialization.Serializable

@Serializable data class Item(val title: String, val done: Boolean = false)
suspend fun main() {
    val directory = Files.createTempDirectory("try").toFile()
    val team = Tenant.create(java.io.File(directory, "team"), "Our shopping", "Anna Smith/Acme", "secret")
    val list = team["shopping"]
    list.create(Item("Milk"))
    val items = list.observe<Item>(sortBy = listOf(Sort.ascending("title"))).first()
    println("found ${items.size} ${items[0].fields.title}")
    team.close()
    directory.deleteRecursively()
}
X
  ./gradlew -q run | tee /dev/stderr | grep -q '^found 1 Milk$'
  cd "$R/example"; ./gradlew -q :example:test :example:createDistributable
  du -sh example/build/compose/binaries/main/app/*
}
flutter_() {
  mkdir -p app/bin; cd app
  printf 'name: app\nenvironment:\n  sdk: ^3.10.0\ndependencies:\n  mindoodb:\n    git:\n      url: file://%s\n      ref: %s\n' "$R" "$VERSION" > pubspec.yaml
  cat > bin/app.dart <<'X'
import 'dart:io';
import 'package:mindoodb/mindoodb.dart';
void main() async {
  await Tenant.load();
  final directory = await Directory.systemTemp.createTemp();
  final team = await Tenant.create('${directory.path}/team', label: 'Our shopping', name: 'Anna Smith/Acme', password: 'secret');
  final list = team['shopping'];
  await list.create({'title': 'Milk', 'done': false});
  final items = await list.observe(sortBy: const [Sort.ascending('title')]).first;
  print('found ${items.length} ${items.first['title']}');
  await directory.delete(recursive: true);
  exit(0);
}
X
  dart pub get > /dev/null; dart run bin/app.dart | tee /dev/stderr | grep -q 'found 1 Milk$'
  cd "$R/example"; flutter pub get > /dev/null; flutter analyze --no-pub
  flutter test
  # Not `flutter build apk`, which may take the Java of an old Android Studio.
  flutter build apk --release --config-only
  (cd android && ./gradlew -q assembleRelease -Ptarget-platform=android-arm64); ls -l build/app/outputs/flutter-apk/*.apk
  flutter build ios --release --no-codesign; flutter build macos --release
}
react_native_() {
  # The example of the package, in a directory of its own.
  cp -R "$R/example" app; cd app
  npm pkg set "dependencies.mindoodb-react-native=git+file://$R#$VERSION"; rm -f package-lock.json
  npm install --no-audit --no-fund; npm run check
  (cd android && ./gradlew -q assembleRelease -PreactNativeArchitectures=arm64-v8a && ls -l app/build/outputs/apk/release/*.apk)
  (cd ios && pod install --silent && xcodebuild -quiet -workspace MindooNotes.xcworkspace -scheme MindooNotes -configuration Release \
    -destination 'generic/platform=iOS Simulator' -derivedDataPath build build && du -sh build/Build/Products/*/MindooNotes.app)
}
web_() {
  cp -R "$R/example" app; cd app
  npm pkg set "dependencies.mindoodb-web=git+file://$R#$VERSION"; npm install --no-audit --no-fund; npm run build
  node "$W/sdks/try-web.cjs" "$PWD"
}
node_() {
  mkdir app; cd app; npm init -y > /dev/null; npm pkg set type=module
  npm install --no-audit --no-fund "git+file://$R#$VERSION"
  # As the README says.
  (echo "const password = 'secret';"; sed -n '/^```ts$/,/^```$/p' "$R/README.md" | sed '/^```/d') > app.ts
  mkdir data; node app.ts | tee /dev/stderr | grep -q '^1 Milk$'; node app.ts | grep -q '^2 Milk$'
  cp -R "$R/example" ../example; cd ../example
  npm pkg set "dependencies.mindoodb-node=git+file://$R#$VERSION"; npm install --no-audit --no-fund; npm run check
  TEAM_PASSWORD=secret PORT=4793 node server.ts & service=$!; trap 'kill $service 2> /dev/null || true' EXIT
  for i in $(seq 50); do curl -sf localhost:4793/items > /dev/null && break; sleep 0.2; done
  id=$(curl -sf localhost:4793/items -d '{"title":"Milk"}' | sed 's/.*"id":"\([^"]*\)".*/\1/'); curl -sf localhost:4793/items -d '{"title":"Bread"}'
  curl -sf -X PATCH "localhost:4793/items/$id" -d '{"done":true}'
  curl -sf 'localhost:4793/items?search=milk' | tee /dev/stderr | grep -q '"done":true'
  kill $service; wait $service
}
rust_() {
  python3 "$W/sdks/rust_snippets.py"
  # Not in here, where Cargo would find the settings of this repository.
  A=$(mktemp -d); trap 'rm -rf "${A:?}"' EXIT; mkdir "$A/src" "$A/.cargo"; cd "$A"
  printf '[package]\nname = "app"\nedition = "2021"\n[dependencies]\nmindoodb = { git = "file://%s", tag = "%s" }\nserde = { version = "1", features = ["derive"] }\n' "$R" "$VERSION" > Cargo.toml
  # Both as the README says: without this file the build tells what is missing.
  sed -n '/^```rust$/,/^```$/p' "$R/README.md" | sed '/^```/d; s/println!.*/println!("found {} {}", items?.len(), "Milk"); break;/' > src/main.rs
  if cargo build 2> without.log; then echo "it was built without the setting"; exit 1; fi
  grep -q 'MindooDB needs this in the file .cargo/config.toml' without.log
  sed -n '/^# .cargo/,/^```$/p' "$R/README.md" | sed '/^```/d' > .cargo/config.toml
  mkdir data; cargo run --release | tee /dev/stderr | grep -q '^found 1 Milk$'
  ls -l target/release/app
  cd "$R"; export NOTES_PASSWORD=secret; notes() { cargo run -q --example notes -- "$T/rust/anna" "$@"; }
  cargo test
  notes create "Our notes" "Anna Smith/Acme"; notes add "Buy milk"; notes add "Call Ben"; notes done 1
  notes list | tee /dev/stderr | grep -q 'Call Ben'; [ "$(notes list | wc -l)" -eq 1 ]
}
blood_() {
  export BLOOD_PKG_ALLOW_LOCAL=1 MINDOODB_LIBRARY_FROM=$W/build/sdks/symbols/blood
  mkdir app; cd app
  # As the README says.
  block() { awk -v n="$1" '/^```blood$/ { i++; on = i == n; next } /^```$/ { on = 0 } on' "$R/README.md"; }
  block 3 | sed "s|https://github.com/[^\"]*|file://$R|" > package.blood; block 4 > main.blood
  grep -q '^Package' package.blood; grep -q '^namespace shop' main.blood
  blood pkg lock
  sh "$(blood pkg info mindoodb_direct | sed -n 's/^ *cached: //p')/get-library.sh"
  blood run shop.main | tee /dev/stderr | grep -q '^Milk$'; [ "$(blood run shop.main | grep -c '^Milk$')" -eq 2 ]
  cd "$R"; npm test
  for at in tests examples/cli; do sh direct/get-library.sh "$at/mindoodb-lib"; done
  blood test
}

for sdk in "$@"; do
  R=$T/$sdk/mindoodb-sdk-$sdk; rm -rf "${T:?}/$sdk"; mkdir -p "$T/$sdk"
  cp -R "$W/build/sdks/mindoodb-sdk-$sdk" "$R"
  (cd "$R"; git init -q; git add -A; git -c user.name=try -c user.email=try@localhost commit -qm "$VERSION"; git tag "$VERSION")
  # Without `if` or `||` around it: bash would go on after errors then.
  set +e; (set -e; cd "$T/$sdk"; "${sdk//-/_}_") > "$T/$sdk.log" 2>&1; code=$?; set -e
  if [ $code = 0 ]; then echo "$sdk: fine"; else echo "$sdk: FAILED, see $T/$sdk.log"; failed=1; fi
  cd "$W"
done
exit ${failed:-0}
