#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Opt-in, from the repository root, using Python 3.11 and the pinned Rust toolchain:
#   rustup component add llvm-tools-preview
#   python3.11 -m venv target/factory-venv
#   target/factory-venv/bin/python -m pip install -r interop/factory/requirements.txt
#   bash interop/factory/rust-coverage.sh
# Set FACTORY_PYTHON for another preinstalled environment. Only the examples are
# instrumented. Each run gets fresh profiles and logs, retaining the build cache.
set -euo pipefail
cd "$(dirname "$0")/../.."
python=${FACTORY_PYTHON:-target/factory-venv/bin/python}
export PYTHONDONTWRITEBYTECODE=1
if ! command -v "$python" >/dev/null; then
    echo "Set FACTORY_PYTHON or create target/factory-venv as described in $0" >&2
    exit 1
fi
"$python" -c 'import asyncua, pymodbus'
llvm="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin"
if [[ ! -x $llvm/llvm-profdata || ! -x $llvm/llvm-cov ]]; then
    echo "Install Rust coverage tools with rustup component add llvm-tools-preview" >&2
    exit 1
fi
export CARGO_TARGET_DIR="$PWD/target/factory-rust-coverage/build"
mkdir -p "$CARGO_TARGET_DIR"
out=$(mktemp -d "$PWD/target/factory-rust-coverage/run.XXXXXX")
echo "Rust example coverage in $out"

# Use Cargo's exact artifacts, including the hashed test executable. Never gather
# old binaries or .profraw files from another run. Serialize tracing tests.
examples=(factory profile_validate opcua_browse)
for name in "${examples[@]}"; do
    dir="$out/$name"
    mkdir "$dir"
    for profile in dev test; do
        exe=$(cargo rustc --locked -p stonecrab --features opcua --example "$name" \
            --profile "$profile" --message-format=json-render-diagnostics -- -Cinstrument-coverage |
            "$python" -c '
import json, sys
[exe] = [m["executable"] for m in map(json.loads, sys.stdin)
         if m.get("executable") and m["target"]["name"] == sys.argv[1]]
print(exe)' "$name")
        cp "$exe" "$dir/$profile"
    done
    LLVM_PROFILE_FILE="$dir/%m-%p.profraw" "$dir/test" --test-threads=1 | tee "$dir/tests.log"
done

demo() {
    local dir="$out/$1"
    shift
    LLVM_PROFILE_FILE="$dir/%m-%p.profraw" "$dir/dev" "$@"
}

# A crash, or failure for the wrong reason, must fail the check.
reject() {
    local expected="$1" rc=0
    shift
    demo "$@" > "$out/rejected.log" 2>&1 || rc=$?
    if [[ $rc != 1 ]] || ! grep -Fq "$expected" "$out/rejected.log"; then
        echo "Expected exit 1 and '$expected' from $*" >&2
        cat "$out/rejected.log" >&2
        exit 1
    fi
}

unset STONECRAB_MODBUS_PORT STONECRAB_RTU_PORT STONECRAB_OPCUA_PORT
unset STONECRAB_INTERVAL_MS STONECRAB_DURATION_MS
reject 'usage:' profile_validate
reject 'usage:' factory --unknown
STONECRAB_DURATION_MS=0 reject 'must be 1..65535' factory
STONECRAB_MODBUS_PORT=15021 STONECRAB_RTU_PORT=15021 reject 'three distinct' factory
reject 'usage:' opcua_browse
reject 'usage:' opcua_browse $'\xff'
STONECRAB_OPCUA_PORT=0 reject 'must be 1..65535' opcua_browse --allow-none

fixtures=interop/factory/profiles/fixtures
demo profile_validate profiles/documented/modbus-rtu/solo_slm1_c.toml \
    --fixture "$fixtures/solo.toml" > "$out/solo.log"
grep -q 'value=F64(25.0).*quality=good' "$out/solo.log"
demo profile_validate interop/factory/profiles/motor.toml \
    --fixture "$fixtures/motor.toml" > "$out/motor.log"
[[ $(grep -c 'quality=bad' "$out/motor.log") == 3 ]]

# Pick distinct loopback ports without disturbing any running Compose project.
ports=$("$python" -c '
import socket
sockets = [socket.socket() for _ in range(3)]
for s in sockets:
    s.bind(("127.0.0.1", 0))
print(*(s.getsockname()[1] for s in sockets))')
read -r STONECRAB_MODBUS_PORT STONECRAB_RTU_PORT STONECRAB_OPCUA_PORT <<< "$ports"
export STONECRAB_MODBUS_PORT STONECRAB_RTU_PORT STONECRAB_OPCUA_PORT
"$python" interop/factory/server.py --scenario faults > "$out/server.log" 2>&1 &
peer=$!
trap 'kill "$peer" 2>/dev/null || true; wait "$peer" || true' EXIT
for ((i=0; i<300; i++)); do
    grep -q '^READY scenario=faults' "$out/server.log" && break
    kill -0 "$peer" 2>/dev/null || break
    sleep 0.1
done
grep '^READY scenario=faults' "$out/server.log" || { cat "$out/server.log" >&2; exit 1; }

# The peer injects one fault after the first Modbus read, then remains healthy.
demo factory --expect-recovery > "$out/faults.log"
[[ $(grep -c 'device complete .*degraded=[1-9].*failures=0 recovered=true' "$out/faults.log") == 6 ]]
STONECRAB_DURATION_MS=1500 demo factory --expect-good > "$out/normal.log"
grep -q 'healthy=true clean=true recovered=false' "$out/normal.log"
STONECRAB_DURATION_MS=1000 reject 'observations did not meet' factory --expect-recovery
demo opcua_browse --allow-none > "$out/browse.log"
grep -q 'browse complete .*nodes=4 truncated=false' "$out/browse.log"
[[ $(grep -c 'readback ' "$out/browse.log") == 12 ]]
reject 'no readable variables' opcua_browse --allow-none 'ns=2;s=CNC/Speed' 1

# Merge both executable views of each source, including tests. Check absolute
# line counts so percentages cannot round up to 100 or hide a missing file.
for name in "${examples[@]}"; do
    dir="$out/$name"
    src="$PWD/crates/stonecrab/examples/$name.rs"
    "$llvm/llvm-profdata" merge -sparse "$dir"/*.profraw -o "$dir/all.profdata"
    args=(--instr-profile="$dir/all.profdata" "$dir/dev" --object="$dir/test" "$src")
    "$llvm/llvm-cov" show "${args[@]}" > "$dir/lines.txt"
    "$llvm/llvm-cov" export --summary-only "${args[@]}" > "$dir/summary.json"
    # Keep the logs and profiles without retaining copies of all six binaries.
    rm -f "$dir/dev" "$dir/test"
done
"$python" - "$out" "${examples[@]}" <<'PY'
import json, sys
from pathlib import Path

passed = True
for name in sys.argv[2:]:
    source = Path("crates/stonecrab/examples", name + ".rs").resolve()
    report = Path(sys.argv[1], name, "summary.json")
    [lines] = [f["summary"]["lines"] for unit in json.loads(report.read_text())["data"]
               for f in unit["files"] if Path(f["filename"]).resolve() == source]
    print(f'{source.name}: {lines["covered"]}/{lines["count"]} lines')
    passed &= 0 < lines["count"] == lines["covered"]
sys.exit(0 if passed else "Incomplete example coverage, see lines.txt in the run directory")
PY
