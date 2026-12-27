"""Open many relayed connections whose two sides arrive at the same moment, and count the ones that hbbr loses.

Usage: python3 pairs.py <address> <key of the server> <number>   Prints the number of lost pairs. cases.sh runs it.
"""

import select
import socket
import sys
import time
import uuid

PORT = 21117
PATIENCE = 2


def request(key: str) -> bytes:
    """A RendezvousMessage with a RequestRelay, in the frame of hbb_common. All lengths here fit in one byte."""
    fields = b"".join(tag + bytes([len(value)]) + value for tag, value in ((b"\x12", str(uuid.uuid4()).encode()), (b"\x32", key.encode())))
    message = b"\x92\x01" + bytes([len(fields)]) + fields
    return (len(message) << 2 | 1).to_bytes(2, "little") + message


def works(address: str, key: str) -> bool:
    message = request(key)
    with socket.create_connection((address, PORT), PATIENCE) as first, socket.create_connection((address, PORT), PATIENCE) as second:
        for side in (first, second):
            side.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        time.sleep(0.01)  # Both sides are accepted before they ask.
        first.sendall(message)
        second.sendall(message)
        time.sleep(0.02)  # Only after the pair is made does hbbr pass on what it gets.
        try:
            first.sendall(b"ping")
            readable, _, _ = select.select([second], [], [], PATIENCE)
            return bool(readable) and second.recv(4) == b"ping"
        except ConnectionError:
            return False


if __name__ == "__main__":
    server, server_key, number = sys.argv[1], sys.argv[2], int(sys.argv[3])
    print(sum(not works(server, server_key) for _ in range(number)))
