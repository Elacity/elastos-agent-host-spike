#!/bin/sh
# Compares the app's C library with this computer's own, under the compiler's
# checks for wrong memory and undefined arithmetic.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
: "${CC:=clang}"
$CC -std=c11 -D_DEFAULT_SOURCE -D_DARWIN_C_SOURCE -g -O1 -fno-builtin -Wall -Wextra -Wno-format -Wno-unused-parameter \
    -fsanitize=address,undefined -fno-sanitize-recover=all -o "$work/libc" "$here/libc_check.c" -lm
"$work/libc"
