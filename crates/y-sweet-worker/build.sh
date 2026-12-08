#!/bin/sh

set -e

# Must match the version of the worker crate in Cargo.toml.
WORKER_BUILD_VERSION=0.9.0

if [ "$(worker-build --version 2>/dev/null)" != "$WORKER_BUILD_VERSION" ]
then
    echo "Installing worker-build $WORKER_BUILD_VERSION..."
    cargo install -q worker-build --version "$WORKER_BUILD_VERSION" --force
    echo "worker-build installed."
fi

if [ "$1" = "--dev" ]
then
    worker-build --dev
else
    worker-build --release
fi
