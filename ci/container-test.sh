#!/usr/bin/env bash
# Runs the integration tests as a non-root user in a plain ubuntu container with no GPU and no
# host display, using the host's /nix/store. Verifies A1 (no GPU/display needed) and S4 (non-root).
# Run from the repo root on a machine with Nix and Docker.
set -euo pipefail

cd "$(dirname "$0")/.."
image=ubuntu:24.04
uid="$(id -u):$(id -g)"

# S4 evidence: the uid the tests run under.
echo "container uid:"
docker run --rm --user "$uid" "$image" id -u

nix develop -c cargo build --workspace

# Test executables built by the Nix toolchain.
mapfile -t exes < <(
  nix develop -c cargo test --workspace --no-run --message-format=json |
    nix develop -c jq -r 'select(.profile.test == true and .executable != null) | .executable'
)
if [ "${#exes[@]}" -eq 0 ]; then
  echo "no test executables found" >&2
  exit 1
fi

envfile="$(mktemp)"
trap 'rm -f "$envfile"' EXIT
{
  for var in PATH LD_LIBRARY_PATH LIBGL_DRIVERS_PATH __EGL_VENDOR_LIBRARY_FILENAMES; do
    echo "$var=$(nix develop -c printenv "$var")"
  done
  if [ -n "${SCRYPORT_TEST_ARTIFACTS:-}" ]; then
    echo "SCRYPORT_TEST_ARTIFACTS=$SCRYPORT_TEST_ARTIFACTS"
  fi
  echo "HOME=/tmp"
} >"$envfile"

failed=0
for exe in "${exes[@]}"; do
  echo "=== $exe"
  if ! docker run --rm --user "$uid" --env-file "$envfile" \
    -v /nix/store:/nix/store:ro -v "$PWD:$PWD" -w "$PWD" \
    "$image" "$exe"; then
    echo "FAILED: $exe" >&2
    failed=1
  fi
done
exit "$failed"
