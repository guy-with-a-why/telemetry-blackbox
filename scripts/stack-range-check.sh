#!/usr/bin/env bash
# Usage: stack-range-check.sh
# Links the firmware with rust-lld alone, which leaves the statics at the
# bottom of RAM, and moves `_stack_end` down to the first of them. memory.x's
# ASSERT must fail that link. The build has its own target directory, so the
# firmware's usual ELFs stay as they are.
set -euo pipefail
cd "$(dirname "$0")/../firmware"

log=$(mktemp)
trap 'rm -f "$log"' EXIT

if CARGO_TARGET_THUMBV7EM_NONE_EABIHF_LINKER=rust-lld \
  cargo rustc --locked --bin firmware --target-dir target/stack-range-check -- \
  -C link-arg=--defsym=_stack_end=__sdata >"$log" 2>&1; then
  echo "the firmware linked with statics in the stack's range" >&2
  exit 1
fi
if ! grep -q "statics lie between _stack_end and _stack_start" "$log"; then
  cat "$log" >&2
  echo "the link failed, but not on memory.x's ASSERT" >&2
  exit 1
fi
echo "memory.x's ASSERT fails a link with statics in the stack's range"
