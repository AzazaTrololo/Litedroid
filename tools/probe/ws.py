"""Just enough of a WebSocket client for the checks."""
import base64
import json
import os
import socket
import struct


class Socket:
    def __init__(self, port, path, protocol=None):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=10)
        key = base64.b64encode(os.urandom(16)).decode()
        lines = [f"GET {path} HTTP/1.1", f"Host: 127.0.0.1:{port}", "Connection: Upgrade", "Upgrade: websocket",
                 "Sec-WebSocket-Version: 13", f"Sec-WebSocket-Key: {key}"]
        if protocol:
            lines.append(f"Sec-WebSocket-Protocol: {protocol}")
        self.socket.sendall("\r\n".join([*lines, "", ""]).encode())
        self.stream = self.socket.makefile("rb")
        head = b""
        while not head.endswith(b"\r\n\r\n"):
            head += self.stream.readline()
        assert b" 101 " in head.split(b"\r\n")[0], head.split(b"\r\n")[0]

    def receive(self):
        """The kind of a message (1 text, 2 bytes, 8 the end) and its content."""
        kind, size = self.stream.read(2)
        if size == 126:
            size = struct.unpack(">H", self.stream.read(2))[0]
        elif size == 127:
            size = struct.unpack(">Q", self.stream.read(8))[0]
        return kind & 15, self.stream.read(size)

    def send(self, message):
        text, mask = json.dumps(message).encode(), os.urandom(4)
        if len(text) < 126:
            head = bytes([0x81, 0x80 | len(text)])
        else:
            head = struct.pack(">BBH", 0x81, 0xFE, len(text))
        self.socket.sendall(head + mask + bytes(byte ^ mask[i % 4] for i, byte in enumerate(text)))
