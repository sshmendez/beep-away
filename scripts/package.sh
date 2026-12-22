#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

case "$(uname -s)" in
    Darwin)
        arch=$(uname -m)
        target=${1:-${arch/arm64/aarch64}-apple-darwin}
        ;;
    Linux) target=${1:-$(uname -m)-unknown-linux-musl} ;;
    *) printf 'Release packaging requires Linux or macOS\n' >&2; exit 2 ;;
esac

case "$target" in
    x86_64-unknown-linux-musl|aarch64-unknown-linux-musl) ;;
    x86_64-apple-darwin|aarch64-apple-darwin)
        # CPAL also links against the Core Audio process tap API.
        export MACOSX_DEPLOYMENT_TARGET=14.6
        ;;
    *) printf 'Unsupported release target %s\n' "$target" >&2; exit 2 ;;
esac

cargo build --locked --release --target "$target" --target-dir target
build_dir=target/$target/release
if [[ "$target" == *-apple-darwin ]]; then
    codesign --force --sign - "$build_dir/beep-away"
fi
read -r name version < <("$build_dir/beep-away" --version)
mkdir -p dist
archive=dist/$name-v$version-$target.tar.gz
tar -czf "$archive" -C "$build_dir" beep-away
printf '%s\n' "$archive"
