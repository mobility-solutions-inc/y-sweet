#!/usr/bin/env python3
"""Check the resolved native binary graph, rather than Cargo.lock presence."""

import json
from pathlib import Path
import subprocess

CRATES = Path(__file__).resolve().parents[1] / "crates"
host = next(
    line.removeprefix("host: ")
    for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
    if line.startswith("host: ")
)
tree = subprocess.check_output(
    [
        "cargo", "tree", "--color", "never", "--locked", "-p", "y-sweet", "--target", host,
        "--edges", "normal,build", "--prefix", "none", "--format", "{p}|{f}",
    ],
    cwd=CRATES,
    text=True,
)
packages = {}
for line in tree.splitlines():
    package, features = line.removesuffix(" (*)").split("|", 1)
    name, version, *_ = package.split()
    packages.setdefault(name, {})[version] = set(filter(None, features.split(",")))


def require(name, required, forbidden):
    versions = packages[name]
    assert len(versions) == 1, (name, versions)
    version, features = next(iter(versions.items()))
    assert required <= features, (name, "missing", required - features)
    assert not forbidden & features, (name, "forbidden", forbidden & features)
    return {"version": version, "features": sorted(features)}


result = {
    "target": host,
    "rustls": require(
        "rustls", {"aws_lc_rs", "prefer-post-quantum", "std", "tls12"},
        {"ring", "fips"},
    ),
    "reqwest": require(
        "reqwest", {"rustls-tls-webpki-roots-no-provider"},
        {"__rustls-ring", "default-tls", "native-tls"},
    ),
}
assert "aws-lc-rs" in packages and "aws-lc-sys" in packages
assert "webpki-roots" in packages
assert "ring" not in packages, "Unexpected ring dependency in the native binary"
print(json.dumps(result, indent=2))
