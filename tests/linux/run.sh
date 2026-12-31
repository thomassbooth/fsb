#!/bin/sh
# Runs the tests on Linux, in a container that is thrown away: tests/linux/run.sh [FILTER]
# Needs Docker and: rustup target add aarch64-unknown-linux-musl (or x86_64)
set -eu
cd "$(dirname "$0")/../.."
target="$(uname -m | sed 's/arm64/aarch64/')-unknown-linux-musl"
docker build -q -t fsb-linux-test tests/linux >/dev/null
tests=$(cargo test --no-run --target "$target" 2>&1 | tee /dev/stderr | sed -n 's/.*Executable.*(\(.*\))/\1/p')
# The sandbox makes namespaces and mounts of its own, which Docker keeps programs from.
docker run --rm -v "$PWD:$PWD:ro" -w "$PWD" \
    --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
    --security-opt systempaths=unconfined \
    fsb-linux-test sh -ec 'filter=$1; shift; for test; do "$test" $filter; done' sh "${1:-}" $tests
