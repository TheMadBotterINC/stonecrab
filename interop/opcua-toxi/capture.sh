#!/usr/bin/env bash
# S121. Called by interop.sh with EVIDENCE (absolute directory) and PORT
# (peer's TCP listener). Capture only the anonymous test sessions, never
# Toxiproxy's HTTP API. The peer and the two proxy listeners share eth0.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
IMAGE=stonecrab-interop-tshark:local
PROXY=stonecrab-toxi-opcua-proxy
CAPTURE=stonecrab-toxi-opcua-capture
PCAP=opcua-toxi.pcap
PORT="${PORT:-14840}"

die() {
  echo "opcua-toxi: $*" >&2
  exit 1
}

stop() {
  docker rm -f "$CAPTURE" >/dev/null 2>&1 || true
}

capture() {
  stop
  docker run -d --name "$CAPTURE" --network "container:$PROXY" \
    --cap-add NET_RAW --cap-add NET_ADMIN \
    "$IMAGE" -i eth0 -n -q -w "/$PCAP" \
    -f "tcp and not port 8474 and (port 15040 or port 15041 or port $PORT)" >/dev/null
  for ((i=0; i<30; i++)); do
    if docker logs "$CAPTURE" 2>&1 | grep -q 'Capturing on'; then
      return 0
    fi
    sleep 1
  done
  docker logs "$CAPTURE" >&2 || true
  die "tshark did not start capturing within 30 s"
}

decode() {
  docker run --rm -i --network none "$IMAGE" -n -r - -T fields "$@" <"$EVIDENCE/$PCAP"
}

validate() {
  local errors
  errors="$(decode -Y '_ws.malformed || _ws.expert.severity >= 8388608' -e frame.number | wc -l)"
  printf 'Malformed packets or tshark expert errors: %d\n' "$errors"
  (( errors == 0 )) || die "tshark found malformed packets or expert errors"
  # Extract TCP bytes without decoding service payloads. One segment can
  # hold several chunks or part of one. Relative sequence numbers start at
  # one after SYN. Keep only counts in the log, never application bytes.
  decode -o tcp.relative_sequence_numbers:TRUE -E occurrence=f \
    -e tcp.stream -e tcp.srcport -e tcp.dstport -e tcp.seq -e tcp.len -e tcp.payload |
    python3 -B "$HERE/check_capture.py" "$PORT"
}

check() {
  docker stop -t 10 "$CAPTURE" >/dev/null
  docker logs "$CAPTURE" >"$EVIDENCE/capture.log" 2>&1
  docker cp "$CAPTURE:/$PCAP" "$EVIDENCE/$PCAP"
  stop
  python3 -B "$HERE/test_capture.py"
  validate 2>&1 | tee "$EVIDENCE/capture-check.txt"
}

case "${1:-}" in
  stop) stop; exit 0 ;;
  capture|check) ;;
  *) die "usage: capture.sh capture|check|stop" ;;
esac
[[ "${EVIDENCE:-}" == /* ]] || die "EVIDENCE must be an absolute directory"
[[ "$PORT" =~ ^[1-9][0-9]{0,4}$ ]] && (( PORT <= 65535 && PORT != 8474 && PORT != 15040 && PORT != 15041 )) ||
  die "invalid or conflicting peer TCP port"
mkdir -p "$EVIDENCE"
"$1"
