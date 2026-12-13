#!/usr/bin/env bash
# S121. Use the same commands locally and in the interop-opcua-toxi job.
# Only the proxy listeners and control API are published, all on loopback.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
PEER_RUN="$ROOT/interop/open62541/interop.sh"
PEER_IMAGE=stonecrab-interop-open62541:local
TOXIPROXY_IMAGE="ghcr.io/shopify/toxiproxy:2.13.0@sha256:5d3dae09bc185dcc5ff6cf43abf6062a4a720aff0c4306a471e773acdcd107aa"
TSHARK_IMAGE=stonecrab-interop-tshark:local
NETWORK=stonecrab-toxi
PEER=stonecrab-toxi-open62541
PROXY=stonecrab-toxi-opcua-proxy
export PORT=14840
OBSERVER_PORT=14841
API_PORT=18475
export EVIDENCE="${INTEROP_EVIDENCE_DIR:-$ROOT/target/interop-evidence}/opcua-toxi"
FILTER='binary(opcua_interop_toxiproxy) & test(/^tests::interop_opcua_/)'
EXPECTED_TESTS=8

die() {
  echo "opcua-toxi: $*" >&2
  exit 1
}

build() {
  "$PEER_RUN" build
  docker pull "$TOXIPROXY_IMAGE"
  DOCKER_BUILDKIT=1 docker build -t "$TSHARK_IMAGE" "$ROOT/interop/toxiproxy/tshark"
}

stop() {
  "$HERE/capture.sh" stop
  docker rm -f "$PROXY" "$PEER" >/dev/null 2>&1 || true
  # The Modbus harness uses the same network name. Only remove our network.
  if [[ "$(docker network inspect -f '{{index .Labels "stonecrab.suite"}}' "$NETWORK" 2>/dev/null)" == opcua-toxi ]]; then
    docker network rm "$NETWORK" >/dev/null
  fi
}

start() {
  stop
  docker network create --label stonecrab.suite=opcua-toxi "$NETWORK" >/dev/null
  docker run -d --name "$PEER" --network "$NETWORK" \
    -e "OPCUA_PORT=$PORT" -e OPCUA_ADVERTISED_HOST=127.0.0.1 \
    -e OPCUA_MAX_SESSION_TIMEOUT_MS=60000 -e OPCUA_ONLY_NONE=1 "$PEER_IMAGE" >/dev/null
  docker run -d --name "$PROXY" --network "$NETWORK" \
    -p "127.0.0.1:$API_PORT:8474" -p "127.0.0.1:$PORT:15040" \
    -p "127.0.0.1:$OBSERVER_PORT:15041" \
    -v "$HERE/toxiproxy.json:/config/toxiproxy.json:ro" \
    "$TOXIPROXY_IMAGE" -host=0.0.0.0 -config=/config/toxiproxy.json >/dev/null
}

wait_ready() {
  local deadline=$((SECONDS + 60)) name
  while (( SECONDS < deadline )); do
    for name in "$PROXY" "$PEER"; do
      if [[ "$(docker inspect -f '{{.State.Running}}' "$name")" != true ]]; then
        docker logs "$name" >&2 || true
        die "$name stopped"
      fi
    done
    if INTEROP_OPEN62541_PORT=$PORT "$PEER_RUN" probe &&
       INTEROP_OPEN62541_PORT=$OBSERVER_PORT "$PEER_RUN" probe; then
      echo "opcua-toxi: both proxies answered Hello"
      return 0
    fi
    sleep 1
  done
  die "no Acknowledge on both listeners within 60 s"
}

run_tests() {
  mkdir -p "$EVIDENCE"
  cd "$ROOT"
  export STONECRAB_INTEROP_TOXIPROXY="127.0.0.1:$API_PORT"
  export STONECRAB_INTEROP_TOXIPROXY_OPEN62541="opcua://127.0.0.1:$PORT?security-policy=NONE"
  export STONECRAB_INTEROP_TOXIPROXY_OBSERVER="opcua://127.0.0.1:$OBSERVER_PORT?security-policy=NONE&endpoint-port=$PORT"
  local listed
  local selection=(--locked -p stonecrab --all-features --test opcua_interop_toxiproxy
                   --run-ignored ignored-only -E "$FILTER")
  cargo nextest list "${selection[@]}" --color never --message-format oneline >"$EVIDENCE/selected-tests.txt"
  listed="$(grep -c ' tests::interop_opcua_' "$EVIDENCE/selected-tests.txt" || true)"
  [[ "$listed" == "$EXPECTED_TESTS" ]] || die "expected $EXPECTED_TESTS tests, selected $listed"
  # All tests manipulate the same main proxy and two restart the peer.
  cargo nextest run "${selection[@]}" --test-threads 1 --no-capture 2>&1 | tee "$EVIDENCE/nextest.txt"
}

evidence() {
  mkdir -p "$EVIDENCE"
  docker logs "$PEER" >"$EVIDENCE/server.log" 2>&1 || true
  docker logs "$PROXY" >"$EVIDENCE/toxiproxy.log" 2>&1 || true
  {
    local image
    for image in "$PEER_IMAGE" "$TOXIPROXY_IMAGE" "$TSHARK_IMAGE"; do
      echo "$image"
      docker image inspect -f '{{.Id}} {{.Os}}/{{.Architecture}} {{.RepoDigests}}' "$image"
    done
    grep -E 'OPEN62541_(TAG|COMMIT)=' "$ROOT/interop/open62541/Dockerfile"
    docker run --rm --network none --entrypoint dpkg-query "$TSHARK_IMAGE" -W tshark
  } >"$EVIDENCE/image-digest.txt"
  echo "opcua-toxi: evidence in $EVIDENCE"
}

run_all() {
  mkdir -p "$EVIDENCE"
  (cd "$EVIDENCE" && rm -f capture-check.txt capture.log image-digest.txt nextest.txt \
    opcua-toxi.pcap selected-tests.txt server.log toxiproxy.log)
  # Invoke each step as in CI so that errexit applies inside every step.
  trap stop EXIT
  local step status=0
  for step in build start wait capture tests; do
    "$HERE/interop.sh" "$step" || { status=$?; break; }
  done
  if [[ "$step" == tests ]]; then
    "$HERE/interop.sh" check || status=1
  fi
  "$HERE/interop.sh" evidence || status=1
  return "$status"
}

case "${1:-}" in
  build) build ;;
  start) start ;;
  wait) wait_ready ;;
  capture|check|replay) "$HERE/capture.sh" "$1" ;;
  tests) run_tests ;;
  evidence) evidence ;;
  stop) stop ;;
  run) run_all ;;
  *) die "usage: interop.sh build|start|wait|capture|tests|check|replay|evidence|stop|run" ;;
esac
