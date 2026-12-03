#!/usr/bin/env bash

# Pushes the image that scripts/build-container.bash built. Log in to ghcr.io
# first. .github/workflows/container.yaml publishes the image automatically.

set -euo pipefail

usage() {
  echo "Usage: $0 [-a | --arm]" >&2
  exit 2
}

case "$#" in
  0)
    arch=amd64
    ;;
  1)
    case "$1" in
      -a | --arm)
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

docker push "$image:latest-$arch"

# The `latest` tag covers the images of all architectures pushed so far.
sources=()
for a in amd64 arm64; do
  if docker manifest inspect "$image:latest-$a" >/dev/null 2>&1; then
    sources+=("$image:latest-$a")
  fi
done
docker buildx imagetools create --tag "$image:latest" "${sources[@]}"
