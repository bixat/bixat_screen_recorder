#!/usr/bin/env bash
# Runs `cargo <cmd> --target x86_64-pc-windows-msvc` on a macOS (or Linux)
# host without MSVC, for check/clippy only (nothing links).
#
# The only C code in the dependency tree is dart-sys's dart_api_dl.c (pulled
# in by flutter_rust_bridge). It is compiled with clang for the Windows
# target against a few stub headers, and archived with rustup's llvm-ar
# acting as llvm-lib. Needs: clang, `rustup target add x86_64-pc-windows-msvc`
# and `rustup component add llvm-tools`.
#
# Usage: tool/cargo-windows.sh check | clippy -- -D warnings
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
shim="${TMPDIR:-/tmp}/bixat-windows-shim"
mkdir -p "$shim/include" "$shim/bin"

printf '#pragma once\n#define assert(x) ((void)0)\n' >"$shim/include/assert.h"
printf '#pragma once\n#include <stdint.h>\n' >"$shim/include/inttypes.h"
printf '#pragma once\nint printf(const char*, ...);\n' >"$shim/include/stdio.h"
printf '#pragma once\n#include <stddef.h>\nint strcmp(const char*, const char*);\nsize_t strlen(const char*);\n' \
  >"$shim/include/string.h"

sysroot="$(rustc --print sysroot)"
ar="$(find "$sysroot/lib/rustlib" -name llvm-ar -type f | head -1)"
if [[ -z "$ar" ]]; then
  echo "llvm-ar not found: run 'rustup component add llvm-tools'" >&2
  exit 1
fi
ln -sf "$ar" "$shim/bin/llvm-lib"

export AR_x86_64_pc_windows_msvc="$shim/bin/llvm-lib"
export CC_x86_64_pc_windows_msvc=clang
export CFLAGS_x86_64_pc_windows_msvc="-ffreestanding -isystem $shim/include -D_Check_return_="

cmd="$1"
shift
cd "$root/rust"
exec cargo "$cmd" --target x86_64-pc-windows-msvc "$@"
