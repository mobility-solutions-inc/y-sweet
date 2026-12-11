"""Observe the real binary's TLS hellos through a byte-for-byte CONNECT relay.

Only a HEAD of a random, nonexistent bucket is attempted, using dummy credentials.
No TLS termination, extra trust roots, packet captures, or key logging are used.
"""

import argparse
import hashlib
import json
import os
import select
import socket
import subprocess
import tempfile
import threading
import uuid
from pathlib import Path
from typing import TypedDict, cast


class ProbeResult(TypedDict, total=False):
    endpoint: str
    binary_sha256: str
    method: str
    credentials: str
    trust: str
    tls_termination: bool
    client_supported_groups: list[str]
    client_key_shares: list[str]
    tls: str
    key_exchange: str
    client_tls_bytes_forwarded: int
    server_tls_bytes_forwarded: int
    http_status: int
    binary_exit_code: int
    completed_http: bool


GROUPS = {0x11EC: "X25519MLKEM768", 29: "X25519", 23: "secp256r1", 24: "secp384r1"}
HOST = "s3.dualstack.us-east-2.amazonaws.com"


def u16(data: bytes | bytearray, offset: int) -> int:
    return int.from_bytes(data[offset : offset + 2], "big")


def extensions(hello: bytes | bytearray, *, client: bool) -> dict[int, bytes | bytearray]:
    offset = 35 + hello[34]  # legacy version, random, session ID
    if client:
        offset += 2 + u16(hello, offset)  # cipher suites
        offset += 1 + hello[offset]  # compression methods
    else:
        offset += 3  # cipher suite and compression method
    end = offset + 2 + u16(hello, offset)
    offset += 2
    result: dict[int, bytes | bytearray] = {}
    while offset < end:
        kind, size = u16(hello, offset), u16(hello, offset + 2)
        result[kind] = hello[offset + 4 : offset + 4 + size]
        offset += 4 + size
    assert offset == end == len(hello)
    return result


class HelloObserver:
    def __init__(self, *, client: bool, result: ProbeResult) -> None:
        self.client = client
        self.result = result
        self.records = bytearray()
        self.handshake = bytearray()
        self.done = False

    def feed(self, data: bytes) -> None:
        if self.done:
            return
        self.records.extend(data)
        assert len(self.records) < 131072
        while len(self.records) >= 5:
            size = u16(self.records, 3)
            if len(self.records) < 5 + size:
                return
            kind = self.records[0]
            payload = self.records[5 : 5 + size]
            del self.records[: 5 + size]
            if kind != 22:  # handshake records only; ignore CCS/encrypted records
                continue
            self.handshake.extend(payload)
            if len(self.handshake) < 4:
                continue
            size = int.from_bytes(self.handshake[1:4], "big")
            if len(self.handshake) < 4 + size:
                continue
            assert self.handshake[0] == (1 if self.client else 2)
            ext = extensions(self.handshake[4 : 4 + size], client=self.client)
            if self.client:
                groups = ext[10]
                self.result["client_supported_groups"] = [
                    GROUPS.get(u16(groups, i), hex(u16(groups, i)))
                    for i in range(2, len(groups), 2)
                ]
                shares, offset, offered = ext[51], 2, []
                while offset < len(shares):
                    offered.append(GROUPS.get(u16(shares, offset), hex(u16(shares, offset))))
                    offset += 4 + u16(shares, offset + 2)
                self.result["client_key_shares"] = offered
            else:
                assert ext[43] == b"\x03\x04", "Expected TLS 1.3"
                self.result["tls"] = "TLSv1.3"
                self.result["key_exchange"] = GROUPS.get(u16(ext[51], 0), hex(u16(ext[51], 0)))
            self.done = True
            self.records.clear()
            self.handshake.clear()
            return


def relay(listener: socket.socket, result: ProbeResult, errors: list[str]) -> None:
    try:
        _relay(listener, result)
    except (AssertionError, OSError, KeyError, ValueError) as error:
        errors.append(str(error))


def _relay(listener: socket.socket, result: ProbeResult) -> None:
    client, _ = listener.accept()
    with client:
        client.settimeout(20)
        # Read exactly the CONNECT headers; do not consume any TLS bytes.
        request = bytearray()
        while not request.endswith(b"\r\n\r\n"):
            byte = client.recv(1)
            assert byte
            assert len(request) < 8192
            request.extend(byte)
        assert request.split(b"\r\n", 1)[0] == f"CONNECT {HOST}:443 HTTP/1.1".encode()
        with socket.create_connection((HOST, 443), timeout=20) as upstream:
            client.sendall(b"HTTP/1.1 200 Connection established\r\n\r\n")
            observers = {
                client: HelloObserver(client=True, result=result),
                upstream: HelloObserver(client=False, result=result),
            }
            counts = {client: 0, upstream: 0}
            while True:
                ready, _, _ = select.select([client, upstream], [], [], 20)
                assert ready, "TLS relay timed out"
                for source in ready:
                    data = source.recv(16384)
                    if not data:
                        result["client_tls_bytes_forwarded"] = counts[client]
                        result["server_tls_bytes_forwarded"] = counts[upstream]
                        return
                    observers[source].feed(data)
                    destination = upstream if source is client else client
                    destination.sendall(data)
                    counts[source] += len(data)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="Built native y-sweet binary")
    args = parser.parse_args()
    binary = cast("Path", args.binary).resolve(strict=True)
    result: ProbeResult = {
        "endpoint": HOST,
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "method": "HEAD",
        "credentials": "dummy (no AWS credentials loaded)",
        "trust": "production WebPKI roots; certificate and hostname verification enabled",
        "tls_termination": False,
    }
    errors: list[str] = []
    with socket.socket() as listener, tempfile.TemporaryDirectory(prefix="ysweet-pq-probe-") as cwd:
        listener.bind(("127.0.0.1", 0))
        listener.listen(1)
        listener.settimeout(25)
        worker = threading.Thread(target=relay, args=(listener, result, errors), daemon=True)
        worker.start()
        # Deliberately do not inherit AWS credentials, app authentication,
        # proxy settings, logging directives, or SSLKEYLOGFILE from the host.
        env = {
            "PATH": os.defpath,
            "AWS_ACCESS_KEY_ID": "YSWEETPQPROBE",
            "AWS_SECRET_ACCESS_KEY": "non-secret-pq-tls-probe",
            "AWS_REGION": "us-east-2",
            "AWS_ENDPOINT_URL_S3": f"https://{HOST}",
            "AWS_S3_USE_PATH_STYLE": "true",
            "HTTPS_PROXY": f"http://127.0.0.1:{listener.getsockname()[1]}",
        }
        process = subprocess.run(
            [
                str(binary),
                "serve",
                f"s3://ysweet-pq-probe-{uuid.uuid4().hex}",
                "--host=127.0.0.1",
                "--port=0",
                "--prod",
            ],
            check=False,
            env=env,
            cwd=cwd,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            timeout=30,
        )
        worker.join(timeout=25)
        assert not worker.is_alive(), "Relay did not finish"
        assert not errors, errors
        # These errors are emitted only after a completed TLS handshake and
        # an HTTP response to S3Store::init's HEAD. Do not print signed URLs.
        output = process.stdout + process.stderr
        if b"Received FORBIDDEN from S3-compatible API." in output:
            status = 403
        elif b"Bucket does not exist." in output:
            status = 404
        elif b"Received UNAUTHORIZED from S3-compatible API." in output:
            status = 401
        else:
            msg = "Binary did not report the expected read-only S3 HTTP response"
            raise AssertionError(msg)
        result.update(http_status=status, binary_exit_code=process.returncode, completed_http=True)
        assert process.returncode != 0, "Dummy bucket must not initialize a usable store"
        assert result["client_supported_groups"][0] == "X25519MLKEM768"
        assert result["client_key_shares"][0] == "X25519MLKEM768"
        assert result["key_exchange"] == "X25519MLKEM768"
        assert result["server_tls_bytes_forwarded"] > 0
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
