#!/bin/sh
# DOS build: build/gen/*.c (from dos/gen.sh) and the host, with the DJGPP cross compiler,
# into build/dos/SCBW.EXE (needs CWSDPMI.EXE next to it at run time).
set -e
cd -P "$(dirname "$0")/.."
DJ=$PWD/toolchain/djgpp
CC=$DJ/bin/i586-pc-msdosdjgpp-gcc
R=/opt/homebrew/share/wabt/wasm2c; I=/opt/homebrew/opt/wabt/include
OPT=${OPT:--O2}
# Linear memory bounds checks off by default (twice as fast); CHECKED=1 keeps them.
[ -z "$CHECKED" ] && EXTRA="${EXTRA:--DSCBW_UNCHECKED}"
CF="$OPT $EXTRA -march=i586 -w -DWASM_RT_MEMCHECK_BOUNDS_CHECK=1 -DWASM_RT_USE_MMAP=0 -DWASM_RT_NONCONFORMING_UNCHECKED_STACK_EXHAUSTION=1 -I$I -I$R -Ibuild/gen -Idos/host -Idos/host/compat"
OUT=${OUT:-build/dos}
mkdir -p $OUT
FILES=${FILES:-"build/gen/scbw_*.c $R/wasm-rt-impl.c $R/wasm-rt-mem-impl.c $R/wasm-rt-exceptions-impl.c dos/host/main.c dos/host/wasi.c dos/host/plat_dos.c dos/host/debug.c dos/host/sound_sb.c"}
for f in $FILES; do
  o=$OUT/$(basename $f .c).o
  [ -f "$o" ] && [ "$o" -nt "$f" ] || echo "$CC $CF -c $f -o $o"
done | xargs -P ${JOBS:-10} -S 4096 -I{} sh -c '{}'
[ -n "$NOLINK" ] && exit 0
$CC $OUT/*.o -o $OUT/scbw.exe -lm
# A 63 KB transfer buffer (default 16 KB): file reads go through DOS in a quarter of the
# pieces, each a switch to real mode (the MPQ reads while a mission loads).
$DJ/i586-pc-msdosdjgpp/bin/stubedit $OUT/scbw.exe bufsize=63k
ls -la $OUT/scbw.exe
