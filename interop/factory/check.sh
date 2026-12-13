#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Recreate only this run's factory. No external device URLs or host serial ports.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ $# -gt 1 || (${1:-} != "" && ${1:-} != --outage) ]]; then
    echo "usage: interop/factory/check.sh [--outage]" >&2
    exit 2
fi

out="${INTEROP_EVIDENCE_DIR:-target/interop-evidence}/factory"
mkdir -p "$out"
compose=(docker compose -f interop/factory/compose.yaml -p "stonecrab-factory-test-$$")
example=(cargo run --locked -p stonecrab --features opcua --example)
export STONECRAB_SCENARIO=normal STONECRAB_DURATION_MS=5000 STONECRAB_INTERVAL_MS=250
client_pid=""

cleanup() {
    if [[ -n $client_pid ]]; then
        wait "$client_pid" || true
    fi
    "${compose[@]}" logs --no-color > "$out/last-server.log" || true
    "${compose[@]}" down --timeout 3 --rmi local
}
trap cleanup EXIT

cargo test --locked -p stonecrab --features opcua --example factory --example opcua_browse
"${compose[@]}" build
"${compose[@]}" run --rm -T line timeout 60 bash test.sh 2>&1 | tee "$out/coverage.log"

start_line() {
    "${compose[@]}" up --wait --wait-timeout 45
}

# The example logs one observation per line, with device and name in fields
# four and five. Verify every measurement, even if other tags recovered.
check_transitions() {
    awk -v degraded="$1" '
        /observation / {
            id = $4 SUBSEP $5
            if (/quality=good/) {
                if (fault[id] && !restored[id]++) recovered++
                good[id] = $0
            } else {
                if (!good[id] || !index($0, "quality=" degraded " ")) invalid++
                if (degraded == "stale") {
                    # The retained observation must keep its value and receipt time.
                    sub("quality=stale", "quality=good")
                    if ($0 != good[id] || fault[id]) invalid++
                }
                fault[id] = 1
            }
        }
        END {
            print degraded, "then good:", recovered + 0, "measurements"
            exit invalid || recovered != 19
        }
    ' "$2"
}

start_line
"${example[@]}" opcua_browse -- --allow-none | tee "$out/browse.log"
grep -q 'browse complete .*nodes=4 truncated=false' "$out/browse.log"
[[ $(grep -c 'readable=true writable=false value_type=Some(U16)' "$out/browse.log") == 4 ]]
[[ $(grep -c 'readback ' "$out/browse.log") == 12 ]]
"${example[@]}" factory -- --expect-good > "$out/normal.log"
tail -7 "$out/normal.log"

if [[ ${1:-} == --outage ]]; then
    # Wait for all 19 distinct measurements before cutting the transport.
    : > "$out/outage.log"
    STONECRAB_DURATION_MS=15000 "${example[@]}" factory -- --expect-recovery >> "$out/outage.log" &
    client_pid=$!
    for ((attempt=0; attempt<50; attempt++)); do
        if awk '/observation .*quality=good/ && !seen[$4,$5]++ {n++} END {exit n != 19}' "$out/outage.log"; then
            break
        fi
        sleep 0.1
    done
    if ((attempt == 50)); then
        echo "missing initial observations, see $out/outage.log" >&2
        exit 1
    fi
    "${compose[@]}" stop --timeout 2 line
    sleep 3
    start_line
    wait "$client_pid"
    client_pid=""
    tail -7 "$out/outage.log"
    [[ $(grep -c 'device complete .*failures=[1-9].*recovered=true' "$out/outage.log") == 6 ]]
    check_transitions stale "$out/outage.log"
fi

export STONECRAB_SCENARIO=faults
start_line
"${example[@]}" factory -- --expect-recovery > "$out/faults.log"
tail -7 "$out/faults.log"
[[ $(grep -c 'device complete .*degraded=[1-9].*failures=0 recovered=true' "$out/faults.log") == 6 ]]
check_transitions bad "$out/faults.log"
echo "Factory evidence in $out"
