#!/usr/bin/env python3
"""Independent same-UID and cross-UID Native Messaging endpoint witness."""

import argparse
import errno
import json
import os
from pathlib import Path
import socket
import sys


def read_exact(connection: socket.socket, length: int) -> bytes:
    data = bytearray()
    while len(data) < length:
        chunk = connection.recv(length - len(data))
        if not chunk:
            raise EOFError("truncated endpoint response")
        data.extend(chunk)
    return bytes(data)


def probe(mode: str, directory: Path) -> None:
    expected_uid = 1000 if mode == "same" else 1001
    if os.getuid() != expected_uid or os.geteuid() != expected_uid:
        raise RuntimeError("wrong independent client UID")
    request = b'{"type":"status"}'
    frame = len(request).to_bytes(4, sys.byteorder) + request
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(3)
        if mode == "filesystem":
            try:
                connection.connect(str(directory / "agent.sock"))
            except OSError as error:
                if error.errno in (errno.EACCES, errno.EPERM):
                    print("independent UID 1001 denied by private socket directory")
                    return
                raise
            raise RuntimeError("different UID opened the private socket")
        connection.connect(str(directory / "agent.sock"))
        if mode == "kernel-peer":
            try:
                connection.sendall(frame)
                if connection.recv(1) == b"":
                    print("independent UID 1001 reached widened socket; endpoint closed without response")
                    return
            except (BrokenPipeError, ConnectionResetError):
                print("independent UID 1001 reached widened socket; endpoint rejected the peer")
                return
            raise RuntimeError("different UID received an endpoint response")
        connection.sendall(frame)
        length = int.from_bytes(read_exact(connection, 4), sys.byteorder)
        if not 1 <= length <= 16 * 1024:
            raise RuntimeError("invalid endpoint response length")
        status = json.loads(read_exact(connection, length))
        if status.get("type") != "status" or status.get("agent_id") != "fixture-agent":
            raise RuntimeError("same UID did not receive fixture Agent status")
        print("independent UID 1000 received fixture Agent status")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("same", "filesystem", "kernel-peer"))
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    probe(args.mode, args.directory)
