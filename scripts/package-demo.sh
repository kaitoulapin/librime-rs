#!/bin/sh
# Package the native Unix demo with a private librime SDK.
set -eu
if [ "$#" -ne 2 ]; then
    echo "usage: sh scripts/package-demo.sh <sdk-prefix> <new-output-dir>" >&2
    exit 2
fi

sdk=$(cd "$1" && pwd -P)
output=$2
root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
case $(uname -s) in
    Linux) soname=librime.so.1; link_flag='-Wl,-rpath,$ORIGIN' ;;
    FreeBSD) soname=librime.so.1; link_flag='-Wl,-z,origin,-rpath,$ORIGIN' ;;
    Darwin) soname=librime.1.dylib; link_flag='-Wl,-rpath,@loader_path' ;;
    *) echo 'This script packages native Linux, FreeBSD and macOS demos.' >&2; exit 2 ;;
esac

lib="$sdk/lib/$soname"
[ -f "$lib" ] || lib="$sdk/lib64/$soname"
if [ ! -f "$lib" ]; then
    printf 'SDK is missing %s\n' "$soname" >&2
    exit 1
fi
if [ -e "$output" ] || [ -L "$output" ]; then
    printf 'Output directory already exists: %s\n' "$output" >&2
    exit 1
fi

host=$(rustc -vV | awk '$1 == "host:" {print $2}')
[ -n "$host" ]
target_dir="$root/target/demo-package"
LIBRIME_SYS_SDK_DIR="$sdk" cargo rustc --locked --release --manifest-path "$root/Cargo.toml" \
    --target "$host" --target-dir "$target_dir" --example demo -- "-Clink-arg=$link_flag"
mkdir -- "$output"
cp -- "$target_dir/$host/release/examples/demo" "$output/demo"
cp -L -- "$lib" "$output/$soname"
printf 'Packaged demo and %s in %s\n' "$soname" "$output"
