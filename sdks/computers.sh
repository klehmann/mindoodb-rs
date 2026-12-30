# Sourced, after symbols.sh: `computers CRATE put platform…` builds the library of a crate for macOS, Linux and Windows and gives each file
# to `put FILE PLATFORM`. Platforms: mac mac-intel linux linux-arm windows. From the root of the repository. Linux needs Docker and
# gets a library for glibc 2.31 and later (Debian 11, Ubuntu 20.04, RHEL 9). Windows needs cargo-xwin.
linux_library() { # crate, target, packages, file
  mkdir -p "${4%/*}"
  docker run --rm --platform linux/arm64 -v "$PWD:/w:ro" -v mindoodb-jvm-linux:/out -v mindoodb-jvm-cargo:/usr/local/cargo/registry \
    -e CARGO_PROFILE_RELEASE_DEBUG -e CARGO_PROFILE_RELEASE_STRIP -e CARGO_TARGET_DIR=/out -e CARGO_TERM_COLOR=never -w /src "rust:${RUST_VERSION:-1.97.1}-slim-bullseye" bash -ec "
      apt-get -qq update > /dev/null
      apt-get -qq install -y --no-install-recommends make $3 > /dev/null 2>&1
      cp -r /w/.cargo /w/Cargo.toml /w/Cargo.lock /w/crates .
      rustup -q target add $2 2> /dev/null
      export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
      RUSTFLAGS='-C link-arg=-Wl,--build-id=sha1' cargo build -q --release --locked --target $2 -p $1 --lib >&2
      cat /out/$2/release/lib${1//-/_}.so" > "$4"
}
computers() {
  local crate=$1 put=$2 l=${1//-/_} p; shift 2
  for p; do
    case $p in
      mac) cargo build -q --release -p "$crate" --lib; $put "target/release/lib$l.dylib" mac ;;
      mac-intel)
        cargo build -q --release -p "$crate" --lib --target x86_64-apple-darwin
        $put "target/x86_64-apple-darwin/release/lib$l.dylib" mac-intel ;;
      linux) linux_library "$crate" x86_64-unknown-linux-gnu "gcc-x86-64-linux-gnu libc6-dev-amd64-cross" "target/linux-x86-64/lib$l.so"; $put "target/linux-x86-64/lib$l.so" linux ;;
      linux-arm) linux_library "$crate" aarch64-unknown-linux-gnu "gcc libc6-dev" "target/linux-aarch64/lib$l.so"; $put "target/linux-aarch64/lib$l.so" linux-arm ;;
      windows)
        cargo xwin build -q --release -p "$crate" --lib --target x86_64-pc-windows-msvc
        $put "target/x86_64-pc-windows-msvc/release/$l.dll" windows ;;
      *) echo "which platform is $p?"; return 2 ;;
    esac
  done
}
