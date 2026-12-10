#!/bin/sh
# Native headless test build of the DOS host (plat_test.c) around build/gen/*.c.
set -e
cd -P "$(dirname "$0")/.."
R=/opt/homebrew/share/wabt/wasm2c; I=/opt/homebrew/opt/wabt/include
CF="-O2 -w -DWASM_RT_MEMCHECK_BOUNDS_CHECK=1 -DWASM_RT_USE_MMAP=0 -I$I -I$R -Ibuild/gen -Idos/host"
mkdir -p build/test
for f in build/gen/scbw_*.c $R/wasm-rt-impl.c $R/wasm-rt-mem-impl.c $R/wasm-rt-exceptions-impl.c dos/host/main.c dos/host/wasi.c dos/host/plat_test.c dos/host/debug.c; do
  o=build/test/$(basename $f .c).o
  [ -f "$o" ] && [ "$o" -nt "$f" ] || echo "clang $CF -c $f -o $o"
done | xargs -P 10 -S 4096 -I{} sh -c '{}'
clang build/test/*.o -o build/test/scbw-test
