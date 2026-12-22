#!/bin/sh
# Project-local developer tool; official release digests from GitHub's assets API.
set -eu

version=0.1.2
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64)
        platform=aarch64-apple-darwin
        expected=0b73383a047d5947fc8280b696b0561fb90625d67d89bc2b89c70007f5af9b52
        ;;
    Darwin-x86_64)
        platform=x86_64-apple-darwin
        expected=8f8839b392dcd989a2c2aa31ea5ae4c8e62eddaf76176e608ebe21fc5f1ed77e
        ;;
    Linux-x86_64)
        platform=x86_64-unknown-linux-gnu
        expected=18fe66f24d8a3ac86c4d3590caba4c61a87dad02e9db673ae05014eb3f0dc128
        ;;
    Linux-aarch64 | Linux-arm64)
        platform=aarch64-unknown-linux-gnu
        expected=d2182d9a318829233241982de791a20e385782e5d0b80a56b856d42779967987
        ;;
    *)
        echo "This bootstrap supports macOS and Linux on arm64 and x86_64." >&2
        exit 1
        ;;
esac

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_dir=$(CDPATH= cd -- "$script_dir/../.." && pwd)
release_dir="$repo_dir/target/tools/tui-test/$version"
install_dir="$release_dir/$platform"
asset="tui-test-$platform.tar.gz"
archive="$release_dir/$asset"
mkdir -p "$install_dir"
temporary_dir=$(mktemp -d "$release_dir/.install.XXXXXX")
trap 'rm -rf "$temporary_dir"' EXIT
trap 'exit 1' HUP INT TERM

if [ ! -f "$archive" ]; then
    curl --fail --location --silent --show-error --retry 2 \
        --connect-timeout 15 --max-time 120 \
        "https://github.com/microsoft/tui-test/releases/download/$version/$asset" \
        -o "$temporary_dir/$asset"
    archive="$temporary_dir/$asset"
fi
if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$archive" | awk '{print $1}')
else
    actual=$(shasum -a 256 "$archive" | awk '{print $1}')
fi
if [ "$actual" != "$expected" ]; then
    echo "Checksum mismatch for $archive; nothing was installed." >&2
    exit 1
fi

tar -xzf "$archive" -C "$temporary_dir" tui-test
chmod 755 "$temporary_dir/tui-test"
"$temporary_dir/tui-test" --version >&2
if [ "$archive" != "$release_dir/$asset" ]; then
    mv "$archive" "$release_dir/$asset"
fi
mv "$temporary_dir/tui-test" "$install_dir/tui-test"
printf '%s\n' "$install_dir/tui-test"
