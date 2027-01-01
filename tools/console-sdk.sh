#!/bin/bash
# Installs or updates one console SDK in WSL (Ubuntu 24.04, x86-64). check-env.ps1 looks up the
# release and runs this when the person picks the repair:
#
#   console-sdk.sh <ps1|ps2|psp|n64|dc|x360|retro> <version> <url|-> <sha256|-> <git ref|->
#
# Each goes where ~/.config/rhipper/consoles.sh points, or to the default below. A prebuilt SDK is
# checked against its published checksum and its compiler is run before it replaces anything; the
# copy it replaces stays beside it as <folder>.previous. A checkout with local changes is refused.
# The version is written to ~/.config/rhipper/sdks/<sdk>, which is how an update is noticed.
sdk=$1 version=$2 url=$3 sha=$4 ref=$5

# A clean environment: a login shell carries Windows' PATH and the other SDKs' tools and flags,
# and a compiler built under those picks up the wrong `as`.
if [ -z "${RA_CLEAN:-}" ]; then
  config="$HOME/.config/rhipper/consoles.sh"
  [ -f "$config" ] && . "$config" >/dev/null 2>&1
  # The same defaults as the probe in check-env.ps1.
  exec env -i RA_CLEAN=1 HOME="$HOME" USER="$(id -un)" TERM="${TERM:-dumb}" LANG=C.UTF-8 \
    PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    PSN00BSDK="${PSN00BSDK:-/opt/psn00bsdk}" PS2DEV="${PS2DEV:-/usr/local/ps2dev}" \
    PSPDEV="${PSPDEV:-$HOME/pspdev}" N64_INST="${N64_INST:-/opt/libdragon}" \
    KOS_BASE="${KOS_BASE:-/opt/toolchains/dc/kos}" KOS_CC_BASE="${KOS_CC_BASE:-/opt/toolchains/dc/sh-elf}" \
    RETRODEV="${RETRODEV:-$HOME/retrodev}" \
    bash "$0" "$@"
fi
set -euo pipefail

say() { echo "[$sdk] $*"; }
fail() { echo "[$sdk] $*" >&2; exit 1; }

[ "$(uname -m)" = x86_64 ] || fail "only x86-64 is supported"
for tool in curl git make gcc unzip tar; do
  command -v "$tool" >/dev/null || fail "$tool is missing: run the 'packages' repair first"
done

cache="$HOME/.cache/rhipper"
mkdir -p "$cache"
stage="" restore=""
cleanup() {
  [ -z "$stage" ] || rm -rf "$stage"
  # A build that did not finish gives the compiler it was to replace back.
  if [ -n "$restore" ] && [ -d "$restore.previous" ]; then rm -rf "$restore"; mv "$restore.previous" "$restore"; fi
}
trap cleanup EXIT

# Compiling GCC takes about 1.5 GB per job, so the memory bounds the jobs as well as the cores.
jobs=$(awk '/^MemAvailable/ { print int($2 / 1500000) }' /proc/meminfo)
[ "$jobs" -le "$(nproc)" ] || jobs=$(nproc)
[ "$jobs" -ge 1 ] || jobs=1

download() { # path to write
  case "$url" in https://github.com/*) ;; *) fail "refusing to download from $url" ;; esac
  say "downloading $url"
  curl -fL --retry 3 -o "$1.part" "$url"
  if [ "$sha" = - ]; then say "upstream publishes no checksum for this file"
  else echo "$sha  $1.part" | sha256sum -c --quiet - || { rm -f "$1.part"; fail "checksum mismatch; nothing was installed"; }
  fi
  mv "$1.part" "$1"
}

own() { # a folder this user can write
  if [ ! -d "$1" ]; then mkdir -p "$1" 2>/dev/null || sudo mkdir -p "$1"; fi
  [ -w "$1" ] || sudo chown "$(id -un):" "$1"
}

prebuilt() { # destination, its compiler
  local dest=$1 compiler=$2 archive root="" dir as=sudo
  case "$dest" in /?*/?*) ;; *) fail "unusable destination: $dest" ;; esac
  archive="$cache/$(basename "$url")"
  download "$archive"
  stage=$(mktemp -d "$cache/stage.XXXXXX")
  say "unpacking"
  case "$archive" in
    *.zip) unzip -q "$archive" -d "$stage" ;;
    *) tar xzf "$archive" -C "$stage" ;;
  esac
  rm -f "$archive"
  for dir in "$stage" "$stage"/*/; do
    if [ -x "$dir/$compiler" ]; then root=${dir%/}; break; fi
  done
  [ -n "$root" ] || fail "the archive has no $compiler; nothing was installed"
  echo 'int x;' | "$root/$compiler" -S -x c - -o /dev/null || fail "its compiler does not run on this distro; nothing was installed"
  chmod 755 "$root"

  mkdir -p "$(dirname "$dest")" 2>/dev/null || sudo mkdir -p "$(dirname "$dest")"
  [ ! -w "$(dirname "$dest")" ] || as=""
  if [ -e "$dest" ]; then
    $as rm -rf "$dest.previous"
    $as mv "$dest" "$dest.previous"
    say "kept the old copy as $dest.previous"
  fi
  $as mv "$root" "$dest"
}

checkout() { # repository, folder
  if [ -d "$2/.git" ]; then
    [ -z "$(git -C "$2" status --porcelain --untracked-files=no)" ] || fail "$2 has local changes; commit or undo them first"
    git -C "$2" fetch --tags --force origin
  else
    [ -z "$(ls -A "$2" 2>/dev/null)" ] || fail "$2 is not a git checkout; move it away first"
    git clone "$1" "$2"
  fi
  git -C "$2" -c advice.detachedHead=false checkout --detach "$ref"
  git -C "$2" submodule update --init --recursive
}

case "$sdk" in
  ps1)
    prebuilt "$PSN00BSDK" bin/mipsel-none-elf-gcc
    ;;
  ps2)
    prebuilt "$PS2DEV" ee/bin/mips64r5900el-ps2-elf-gcc
    ;;
  psp)
    prebuilt "$PSPDEV" bin/psp-gcc
    ;;
  n64)
    [ "$N64_INST" = /opt/libdragon ] || fail "the toolchain package installs to /opt/libdragon, but N64_INST is $N64_INST"
    # The version is <toolchain date>+<libdragon commit>; an unchanged toolchain is not fetched again.
    old=$(cat "$HOME/.config/rhipper/sdks/n64" 2>/dev/null || true)
    if [ "${old%%+*}" != "${version%%+*}" ] || [ ! -x "$N64_INST/bin/mips64-elf-gcc" ]; then
      deb="$cache/$(basename "$url")"
      download "$deb"
      sudo apt-get install -y --reinstall --allow-downgrades "$deb"
      rm -f "$deb"
    fi
    checkout https://github.com/DragonMinded/libdragon.git "$cache/libdragon"
    say "building libdragon with $jobs jobs"
    (cd "$cache/libdragon" && JOBS=$jobs bash ./build.sh)
    [ -f "$N64_INST/include/n64.mk" ] || fail "the build left no n64.mk"
    ;;
  dc)
    own "$(dirname "$KOS_BASE")"
    own "$KOS_CC_BASE"
    checkout https://github.com/KallistiOS/KallistiOS.git "$KOS_BASE"
    # The compiler this KOS asks for: another one builds it too, but gives other bytes.
    chain="$KOS_BASE/utils/kos-chain"
    want=$(sed -n 's/^gcc_ver *= *//p' "$chain/profiles/dreamcast/stable.mk")
    [ -n "$want" ] || fail "$chain does not name its GCC version"
    have=$("$KOS_CC_BASE/bin/sh-elf-gcc" -dumpfullversion 2>/dev/null || true)
    if [ "$have" != "$want" ]; then
      if [ -n "$have" ]; then
        rm -rf "$KOS_CC_BASE.previous"
        mv "$KOS_CC_BASE" "$KOS_CC_BASE.previous"
        restore=$KOS_CC_BASE
        mkdir "$KOS_CC_BASE"
      fi
      say "building the SH-4 toolchain, GCC $want${have:+ in place of $have}, with $jobs jobs"
      make -C "$chain" build platform=dreamcast makejobs="$jobs" toolchain_path="$KOS_CC_BASE"
      [ "$("$KOS_CC_BASE/bin/sh-elf-gcc" -dumpfullversion)" = "$want" ] || fail "the build left no sh-elf-gcc $want; see $chain/logs"
      restore=""
      [ -z "$have" ] || say "kept the old compiler as $KOS_CC_BASE.previous"
    fi
    # Each KOS has its own environ.sh; an edited one is kept beside it.
    sed "s|\"/opt/toolchains/dc/kos\"|\"$KOS_BASE\"|; s|\"/opt/toolchains/dc/sh-elf\"|\"$KOS_CC_BASE\"|" \
      "$KOS_BASE/doc/environ.sh.sample" > "$KOS_BASE/environ.sh.new"
    if [ -f "$KOS_BASE/environ.sh" ] && ! cmp -s "$KOS_BASE/environ.sh" "$KOS_BASE/environ.sh.new"; then
      mv "$KOS_BASE/environ.sh" "$KOS_BASE/environ.sh.previous"
      say "kept the old environ.sh as environ.sh.previous"
    fi
    mv "$KOS_BASE/environ.sh.new" "$KOS_BASE/environ.sh"
    say "building KallistiOS"
    # The library is made of every object in kernel/build, so none of another version may stay there.
    (set +eu; . "$KOS_BASE/environ.sh"; make -C "$KOS_BASE" distclean >/dev/null 2>&1; rm -f "$KOS_BASE"/kernel/build/*.o
      make -C "$KOS_BASE" -j"$jobs")
    [ -f "$KOS_BASE/lib/dreamcast/libkallisti.a" ] || fail "the build left no libkallisti.a"
    ;;
  x360)
    # Fixed places: the project's notes and the probe name them.
    source=/opt/libxenon prefix=/usr/local/xenon
    own "$source"
    own "$prefix"
    checkout https://github.com/Free60Project/libxenon.git "$source"
    export PREFIX=$prefix PARALLEL=-j$jobs
    build() { "$source/toolchain/build-xenon-toolchain" "$1" || { tail -n 30 "$source/toolchain/build.log" >&2; fail "the $1 build failed; full log: $source/toolchain/build.log"; }; }
    if [ ! -x "$prefix/bin/xenon-gcc" ]; then
      say "building the toolchain with $jobs jobs"
      build toolchain
      [ -x "$prefix/bin/xenon-gcc" ] || fail "the build left no xenon-gcc; see $source/toolchain/build.log"
    fi
    build libxenon
    ;;
  retro)
    # Ubuntu's own packages, unpacked instead of installed, so that nothing here needs root. apt
    # checks each against its signed index.
    case "$RETRODEV" in /?*/?*) ;; *) fail "unusable destination: $RETRODEV" ;; esac
    stage=$(mktemp -d "$cache/stage.XXXXXX")
    mkdir "$stage/packages" "$stage/root"
    say "downloading"
    (cd "$stage/packages" && apt-get download cc65 sdcc sdcc-libraries \
      binutils-arm-none-eabi gcc-arm-none-eabi \
      binutils-m68k-linux-gnu cpp-13-m68k-linux-gnu gcc-13-m68k-linux-gnu libgcc-13-dev-m68k-cross)
    say "unpacking"
    for package in "$stage"/packages/*.deb; do dpkg-deb -x "$package" "$stage/root"; done
    # Each compiler builds an object before anything is replaced.
    try() { echo 'int f(int a) { return a + 1; }' > "$stage/t.c"; (cd "$stage" && "$@") || fail "$1 does not run; nothing was installed"; }
    bin="$stage/root/usr/bin"
    # What a shell needs to use them: cc65 looks for its files in /usr/share and the assemblers for
    # their libraries in /usr/lib, wherever they are themselves.
    cat > "$stage/root/usr/env.sh" <<'EOF'
# The 8/16-bit toolchains; sourced with RETRODEV set to this folder.
export PATH="$RETRODEV/bin:$PATH"
export CC65_HOME="$RETRODEV/share/cc65"
export LD_LIBRARY_PATH="$RETRODEV/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
EOF
    dest=$RETRODEV RETRODEV="$stage/root/usr"
    . "$RETRODEV/env.sh"
    RETRODEV=$dest
    try "$bin/cc65" -t none -o t.s t.c
    try "$bin/ca65" -o t.o t.s
    try "$bin/sdcc" -mz80 -c -o z80.rel t.c
    try "$bin/sdcc" -msm83 -c -o sm83.rel t.c
    try "$bin/arm-none-eabi-gcc" -mcpu=arm7tdmi -mthumb -c -o arm.o t.c
    try "$bin/m68k-linux-gnu-gcc-13" -m68000 -ffreestanding -c -o m68k.o t.c
    if [ -e "$RETRODEV" ]; then
      rm -rf "$RETRODEV.previous"
      mv "$RETRODEV" "$RETRODEV.previous"
      say "kept the old copy as $RETRODEV.previous"
    fi
    mkdir -p "$(dirname "$RETRODEV")"
    mv "$stage/root/usr" "$RETRODEV"
    ;;
  *)
    fail "unknown SDK"
    ;;
esac

mkdir -p "$HOME/.config/rhipper/sdks"
echo "$version" > "$HOME/.config/rhipper/sdks/$sdk"
say "installed $version"
