#!/bin/sh
# scbw (Rust) -> wasm32-wasip1 -> C (wasm2c) in build/gen.
set -e
cd -P "$(dirname "$0")/.."
. "$HOME/.cargo/env"
(CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 cargo build --release --target wasm32-wasip1 2>&1 | grep -E "^(error|warning: unused)|^\s+-->|Finished" || true)
W=target/wasm32-wasip1/release/scbw.wasm
mkdir -p build/gen
if [ ! -f build/gen/.stamp ] || [ "$W" -nt build/gen/.stamp ]; then
  rm -f build/gen/scbw*
  wasm2c "$W" -n scbw -o build/gen/scbw.c --num-outputs=8
  # SCBW_UNCHECKED builds drop the linear memory bounds checks (the guest is safe Rust;
  # on a 32-bit host each check is a 64-bit compare per access).
  python3 -I - build/gen/scbw-impl.h <<'PY'
import sys
p = sys.argv[1]; s = open(p).read()
anchor = "// When using guard pages, reads have to be immediately consumed"
s = s.replace(anchor, """#ifdef SCBW_UNCHECKED
#undef MEMCHECK_DEFAULT32
#undef MEMCHECK_GENERAL
#define MEMCHECK_DEFAULT32(mem, local_memory_size, a, t)
#define MEMCHECK_GENERAL(mem, a, t)
#endif

""" + anchor, 1)
open(p, "w").write(s)
PY
  touch build/gen/.stamp
fi
