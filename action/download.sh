#!/usr/bin/env bash
# Downloads the Snowhook program from its GitHub release and verifies its checksum.
set -euo pipefail

fail() {
  echo "::error title=Snowhook::$1"
  exit 2
}

for tool in curl tar awk; do
  command -v "$tool" >/dev/null || fail "This action needs $tool, and this runner does not have it."
done

version=${SNOWHOOK_VERSION#v}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || fail "The version input must look like 1.2.3."

case "$(uname -s)" in
  Linux) system=unknown-linux-musl ;;
  Darwin) system=apple-darwin ;;
  MINGW* | MSYS* | CYGWIN*) system=pc-windows-msvc ;;
  *) fail "There is no Snowhook program for this system." ;;
esac
# On Windows for ARM, Git's shell may say x86_64. RUNNER_ARCH is right.
case "${RUNNER_ARCH:-$(uname -m)}" in
  X64 | x86_64) arch=x86_64 ;;
  ARM64 | arm64 | aarch64) arch=aarch64 ;;
  *) fail "There is no Snowhook program for this processor." ;;
esac

archive=snowhook-$arch-$system.tar.gz
release=${SNOWHOOK_RELEASES:-https://github.com/eflandlord/snowhook/releases/download}/v$version
folder=$(mktemp -d "$RUNNER_TEMP/snowhook.XXXXXX")
cd "$folder"

for file in "$archive" SHA256SUMS; do
  curl -fsSL --retry 3 -o "$file" "$release/$file" || fail "Cannot download $file of Snowhook $version."
done

expected=$(awk -v file="$archive" '$2 == file || $2 == "*" file { print $1 }' SHA256SUMS)
if command -v sha256sum >/dev/null; then
  actual=$(sha256sum "$archive")
else
  actual=$(shasum -a 256 "$archive")
fi
[ -n "$expected" ] && [ "${actual%% *}" = "$expected" ] || fail "The checksum of $archive does not match, so it was not used."

tar -xzf "$archive"
program=$folder/snowhook
[ "$system" = pc-windows-msvc ] && program=$(cygpath -m "$folder/snowhook.exe")
echo "SNOWHOOK_BIN=$program" >>"$GITHUB_ENV"
