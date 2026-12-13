"""Check S121 plaintext UA TCP headers from tshark, without parsing services."""

import sys
from collections import Counter, defaultdict
from struct import unpack_from

MAIN, OBSERVER = 15040, 15041
CUT = 8500  # downstream limit_data applied just before the large array read
# Smallest framing overheads for the six UA TCP messages on this test peer.
MINIMUM = {b"HEL": 32, b"ACK": 28, b"ERR": 16, b"OPN": 32, b"MSG": 24, b"CLO": 24}


def reassemble(segments):
    """Sort by TCP sequence, accepting retransmissions only for identical bytes."""
    data = bytearray()
    for seq, payload in sorted(segments):
        start = seq - 1
        if start < 0 or start > len(data):
            raise ValueError("TCP sequence gap")
        overlap = data[start : start + len(payload)]
        if not payload.startswith(overlap):
            raise ValueError("conflicting retransmission")
        data.extend(payload[len(overlap) :])
    return bytes(data)


def framing(data, reply, counts):
    """Return any terminal cut and the complete multi-chunk MSGs in this direction."""
    offset = start = 0
    messages = []
    while offset < len(data):
        if len(data) - offset < 8:
            raise ValueError("short chunk header")
        kind, flag, size = unpack_from("<3scI", data, offset)
        if kind not in MINIMUM or flag not in (b"CFA" if kind == b"MSG" else b"F"):
            raise ValueError("invalid message type or chunk flag")
        if not MINIMUM[kind] <= size <= 0x7FFF_FFFF or (kind == b"ACK" and size != 28):
            raise ValueError("invalid chunk length")
        if offset == 0:
            if kind not in ((b"ACK", b"ERR") if reply else (b"HEL",)):
                raise ValueError("invalid initial message for this direction")
        elif kind in (b"HEL", b"ACK"):
            raise ValueError("unexpected repeated handshake")
        if kind in (b"MSG", b"CLO") and not counts["OPNF"]:
            raise ValueError("secure channel message before OPN")
        if kind == b"ERR" and offset + size != len(data):
            raise ValueError("invalid terminal ERR")
        if start != offset and kind != b"MSG":
            raise ValueError("interrupted MSG continuation")
        end = offset + size
        if end > len(data):
            if start == offset or len(data) - start != CUT:
                raise ValueError(
                    f"unexpected truncated chunk, got {len(data) - offset} of {size} bytes"
                )
            return data[start:], messages
        counts[(kind + flag).decode()] += 1
        if flag != b"C":
            if offset != start and flag == b"F":
                messages.append(data[start:end])
            start = end
        offset = end
    if start != offset:
        raise ValueError("missing final chunk")
    return None, messages


def check(rows, peer):
    listeners = (MAIN, OBSERVER, peer)
    segments = defaultdict(list)
    for row in rows:
        stream, src, dst, seq, size, raw = row.rstrip("\n").split("\t")
        src, dst = int(src), int(dst)
        if (src in listeners) == (dst in listeners) or 8474 in (src, dst):
            raise ValueError("unexpected TCP ports")
        payload = bytes.fromhex(raw.replace(":", ""))
        if len(payload) != int(size):
            raise ValueError("incomplete TCP payload")
        if payload:
            reply = src in listeners
            port = src if reply else dst
            segments[port, reply, int(stream)].append((int(seq), payload))

    totals = defaultdict(Counter)
    complete = defaultdict(set)
    cut = None
    large = defaultdict(list)
    for (port, reply, stream), parts in segments.items():
        counts = Counter()
        try:
            tail, messages = framing(reassemble(parts), reply, counts)
        except ValueError as error:
            raise ValueError(f"port {port} stream {stream}: {error}") from error
        if tail is not None:
            if port != MAIN or not reply or cut is not None:
                raise ValueError("only one main downstream cut is expected")
            cut = tail
        if reply:
            large[port].extend(messages)
        if counts["MSGF"]:
            complete[port, reply].add(stream)
        totals[port, reply].update(counts)

    for port in listeners:
        for reply in (False, True):
            counts = totals[port, reply]
            side = "from" if reply else "to"
            summary = " ".join(f"{k}={counts[k]}" for k in sorted(counts))
            print(f"TCP {side} {port}: {summary}", flush=True)
        if not complete[port, False].intersection(complete[port, True]):
            raise ValueError(f"missing bidirectional handshake and MSG exchange on port {port}")
    # The slicer and post-limit_data recovery reads must both arrive intact.
    sent, received = Counter(large[peer]), Counter(large[MAIN])
    if len(large[MAIN]) < 2 or received - sent:
        raise ValueError("missing or changed complete multi-chunk replies")
    if cut is None or not any(message.startswith(cut) for message in sent - received):
        raise ValueError("missing downstream cut matching a complete peer reply")
    print(f"Complete main multi-chunk replies: {len(large[MAIN])}")
    print(f"Intentional downstream cut: 1 ({CUT} bytes matching a complete peer reply)")


if __name__ == "__main__":
    try:
        check(sys.stdin, int(sys.argv[1]))
    except ValueError as error:
        sys.exit(f"capture check failed: {error}")
