#!/usr/bin/env bash

# Builds the builder image with Nix, and loads it into Docker. Uses a nixos/nix
# container if the host has no Nix.

set -euo pipefail

usage() {
  echo "Usage: $0 [-a | --arm]" >&2
  exit 2
}

case "$#" in
  0)
    system=x86_64-linux
    arch=amd64
    ;;
  1)
    case "$1" in
      -a | --arm)
        system=aarch64-linux
        arch=arm64
        ;;
      *)
        usage
        ;;
    esac
    ;;
  *)
    usage
    ;;
esac

# shellcheck source=scripts/container-image.bash
source "$(dirname "$(realpath "${BASH_SOURCE[0]}")")/container-image.bash"
cd "$project_root"

attr="./nix#packages.$system.kidneyos-builder"
out=build/kidneyos-builder-$arch.tar.gz
mkdir -p build

if command -v nix >/dev/null; then
  # The host must be able to build for the selected system.
  nix --extra-experimental-features 'nix-command flakes' \
    build --out-link "$out" "$attr"
else
  # The named volume keeps the Nix store for the next build.
  echo "nix not found; building inside a nixos/nix container" >&2
  docker run --rm --platform "linux/$arch" \
    -v "kidneyos-nix-store-$arch:/nix" \
    -v "$project_root:/KidneyOS" \
    -w /KidneyOS \
    nixos/nix:latest \
    sh -euc '
      git config --global --add safe.directory /KidneyOS
      nix --extra-experimental-features "nix-command flakes" \
        --option filter-syscalls false \
        build --no-link --print-out-paths "$1" > /tmp/out
      cp "$(cat /tmp/out)" "$2"
    ' sh "$attr" "$out"
fi

# scripts/push-container.bash pushes this tag.
docker load -i "$out"
docker tag "$image:latest" "$image:latest-$arch"
