#!/bin/sh
# Builds the project once per planted bug (EMBERCALL_PLANT=<name>) and checks
# that a specific test catches it. Bugs the random differential tester should
# also find are additionally run through `embercall fuzz`.
# Exit status is nonzero if any planted bug goes unnoticed.
set -u
cd "$(dirname "$0")/.." || exit 1
log="${TMPDIR:-/tmp}/embercall-planted.log"
missed=0

expect_fail() {
    bug=$1
    shift
    if EMBERCALL_PLANT=$bug "$@" >"$log" 2>&1; then
        echo "MISSED  $bug: $*"
        missed=1
    else
        echo "caught  $bug: $*"
    fi
}

expect_fail add-overflow cargo test --release -q --test jit overflow_guard
expect_fail add-overflow cargo run --release -q -- fuzz --count=300
expect_fail deopt-stale cargo test --release -q --test jit side_exit_restores
expect_fail deopt-stale cargo run --release -q -- fuzz --count=300
expect_fail gc-root cargo test --release -q --test jit values_pending
expect_fail gc-root cargo run --release -q -- fuzz --count=300
expect_fail a64-unscaled cargo test --release -q --test encoders a64_branch
expect_fail a64-unscaled cargo run --release -q -- fuzz --count=100 --a64-emu
expect_fail rex-b cargo test --release -q --test encoders x64_memory

if [ "$missed" -ne 0 ]; then
    echo "some planted bugs were not caught"
    exit 1
fi
echo "all planted bugs caught"
