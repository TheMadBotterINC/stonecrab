#!/usr/bin/env bash
# S122. The host only sees the listener on loopback and a temporary copy
# of the client credentials. Never put credentials in the evidence folder.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
IMAGE=stonecrab-interop-asyncua:local
NAME=stonecrab-interop-asyncua
PORT="${INTEROP_ASYNCUA_PORT:-4845}"
EVIDENCE="${INTEROP_EVIDENCE_DIR:-$ROOT/target/interop-evidence}/asyncua"
EXPECTED_TESTS=12

build() {
  DOCKER_BUILDKIT=1 docker build -f "$HERE/Dockerfile" -t "$IMAGE" "$ROOT"
}

check() {
  mkdir -p "$EVIDENCE"
  docker run --rm --network none "$IMAGE" sh -ec '
    python -m coverage run --branch --source=nodes,server -m unittest discover -v
    python -m coverage report --show-missing --fail-under=100
  ' 2>&1 | tee "$EVIDENCE/coverage.txt"
}

stop() {
  docker rm -f "$NAME" >/dev/null 2>&1 || true
}

start() {
  stop
  docker run -d --name "$NAME" --hostname localhost -p "127.0.0.1:$PORT:$PORT" \
    -e "OPCUA_PORT=$PORT" "$IMAGE" >/dev/null
}

wait_ready() {
  local deadline=$((SECONDS + 60))
  while (( SECONDS < deadline )); do
    [[ "$(docker inspect -f '{{.State.Running}}' "$NAME")" == true ]] || break
    if INTEROP_OPEN62541_PORT=$PORT "$ROOT/interop/open62541/interop.sh" probe; then
      echo "asyncua: received Acknowledge through 127.0.0.1:$PORT"
      return 0
    fi
    sleep 1
  done
  docker logs "$NAME" >&2 || true
  echo "asyncua: server unavailable or no Acknowledge within 60 s" >&2
  return 1
}

run_tests() {
  local cases=(
    connects_and_closes_with_policy_none
    reads_boolean_int32_double_and_string_with_policy_none
    browse_walks_the_test_namespace
    change_of_state_subscription_reports_the_counter
    basic256sha256_public_sessions_read_write_and_close_in_both_modes
    aes128_sha256_rsaoaep_public_sessions_read_write_and_close_in_both_modes
    aes256_sha256_rsapss_public_sessions_read_write_and_close_in_both_modes
    protected_user_name_and_x509_sessions_use_each_policy_in_both_modes
    protected_identities_refuse_wrong_password_and_untrusted_user_certificate
    rejects_an_untrusted_application_certificate
    renewal_survives_three_short_lifetimes_under_sign_encrypt
    none_channel_renews_its_token_on_the_same_socket
  )
  local names listed
  names="$(IFS='|'; echo "${cases[*]}")"
  local filter="binary(stonecrab) & test(/^opcua::((session|connection)::tests|lifecycle_tests|interop)::opcua_interop_($names)$/)"
  local selection=(--locked -p stonecrab --lib --all-features --run-ignored ignored-only -E "$filter")
  cd "$ROOT"
  mkdir -p "$EVIDENCE"
  cargo nextest list "${selection[@]}" --color never --message-format oneline >"$EVIDENCE/selected-tests.txt"
  listed="$(grep -c '::opcua_interop_' "$EVIDENCE/selected-tests.txt" || true)"
  if [[ "$listed" != "$EXPECTED_TESTS" ]]; then
    echo "asyncua: expected $EXPECTED_TESTS tests, selected $listed" >&2
    return 1
  fi
  export STONECRAB_INTEROP_OPCUA_PEER=asyncua
  export STONECRAB_INTEROP_ASYNCUA="opcua://127.0.0.1:$PORT?security-policy=NONE"
  export STONECRAB_INTEROP_ASYNCUA_PASSWORD_FILE="$STONECRAB_INTEROP_ASYNCUA_PKI_DIR/user-password"
  # --no-capture runs cases serially against the shared session state.
  cargo nextest run "${selection[@]}" --no-capture 2>&1 | tee "$EVIDENCE/nextest.txt"
}

tests() {
  umask 077
  mkdir -p "$ROOT/target/interop-pki"
  STONECRAB_INTEROP_ASYNCUA_PKI_DIR="$(mktemp -d "$ROOT/target/interop-pki/asyncua.XXXXXXXX")"
  export STONECRAB_INTEROP_ASYNCUA_PKI_DIR
  trap 'rm -rf "$STONECRAB_INTEROP_ASYNCUA_PKI_DIR"' EXIT
  docker exec "$NAME" tar -C /pki -cf - client.cert.pem client.key.pem server.cert.der \
    untrusted.cert.pem untrusted.cert.der untrusted.key.pem user.cert.der user.key.pem user-password |
    tar -C "$STONECRAB_INTEROP_ASYNCUA_PKI_DIR" -xf -
  run_tests
}

evidence() {
  mkdir -p "$EVIDENCE"
  docker logs "$NAME" >"$EVIDENCE/server.log" 2>&1 || true
  docker image inspect -f '{{.Id}} {{.Os}}/{{.Architecture}}' "$IMAGE" >"$EVIDENCE/image.txt"
  docker run --rm --network none --entrypoint python "$IMAGE" -m pip --no-cache-dir freeze >"$EVIDENCE/packages.txt"
  echo "asyncua: evidence in $EVIDENCE"
}

run_all() {
  local step status=0
  mkdir -p "$EVIDENCE"
  (cd "$EVIDENCE" && rm -f coverage.txt selected-tests.txt nextest.txt server.log image.txt packages.txt)
  trap stop EXIT
  for step in build check start wait tests; do
    "$HERE/interop.sh" "$step" || { status=$?; break; }
  done
  "$HERE/interop.sh" evidence || status=1
  return "$status"
}

case "${1:-}" in
  build|check|start|tests|evidence|stop) "$1" ;;
  wait) wait_ready ;;
  run) run_all ;;
  *) echo "usage: interop.sh build|check|start|wait|tests|evidence|stop|run" >&2; exit 2 ;;
esac
