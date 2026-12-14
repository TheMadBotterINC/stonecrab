#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Public OPC UA contract suite against two disposable servers. No keys leave Docker.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
out="${INTEROP_EVIDENCE_DIR:-$PWD/target/interop-evidence}/opcua-contract"
mkdir -p "$out"
# A failed first run must never leave a second peer's older pass in the report.
for peer in open62541 asyncua; do
  rm -f "$out/$peer.txt" "$out/$peer-image.txt" "$out/$peer-server.log"
done
selection=(--locked -p stonecrab --test opcua_contract --all-features
  --run-ignored ignored-only -E 'test(=tests::opcua_interop_contract_suite_passes_against_the_independent_server)')
cargo nextest list "${selection[@]}" --color never --message-format oneline >"$out/selected-tests.txt"
if [[ $(wc -l < "$out/selected-tests.txt") -ne 1 ]]; then
  echo "Expected exactly one OPC UA contract test" >&2
  exit 1
fi

run_peer() (
  peer=$1
  port=$2
  image="stonecrab-interop-$peer:local"
  "interop/$peer/interop.sh" build
  docker image inspect -f '{{.Id}} {{.Os}}/{{.Architecture}}' "$image" >"$out/$peer-image.txt"
  id=$(docker run -d --hostname localhost -p "127.0.0.1:$port:$port" \
    -e "OPCUA_PORT=$port" -e OPCUA_ADVERTISED_HOST=127.0.0.1 -e OPCUA_ONLY_NONE=1 "$image")
  cleanup() {
    docker logs "$id" >"$out/$peer-server.log" 2>&1 || true
    docker rm -f "$id" >/dev/null
  }
  trap cleanup EXIT
  deadline=$((SECONDS + 60))
  until INTEROP_OPEN62541_PORT="$port" interop/open62541/interop.sh probe; do
    if (( SECONDS >= deadline )) || [[ $(docker inspect -f '{{.State.Running}}' "$id") != true ]]; then
      echo "$peer failed to acknowledge the OPC UA Hello on port $port" >&2
      exit 1
    fi
    sleep 1
  done
  echo "Running the public contract against $peer on host loopback port $port"
  STONECRAB_OPCUA_CONTRACT_PORT="$port" cargo nextest run "${selection[@]}" --no-capture --no-tests fail \
    2>&1 | tee "$out/$peer.txt"
)

run_peer open62541 14846
run_peer asyncua 14847
