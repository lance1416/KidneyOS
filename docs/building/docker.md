# Docker

The builder image, `ghcr.io/lance1416/kidneyos-builder`, contains the build
tools. It is available for `amd64` and `arm64`, so it runs without emulation
on Apple Silicon too.

## Install Docker

On Linux, install [Docker Engine](https://docs.docker.com/engine/install/). On
other hosts, install Docker Desktop for
[macOS](https://docs.docker.com/desktop/setup/install/mac-install/) or
[Windows](https://docs.docker.com/desktop/setup/install/windows-install/).

## Install the host tools

The container can't show windows, so install these packages on the host (on
macOS, with `brew install qemu bochs`):

- [`qemu`](https://repology.org/project/qemu/versions)
- [`bochs`](https://repology.org/project/bochs/versions), which is optional
  (see [Useful Tools](../useful-tools.md#bochs))

## Start the container

On Linux or macOS:

```sh
scripts/run-container.bash
```

On Windows:

```powershell
scripts/run-container.ps1
```

The script pulls the image if you don't have it, and starts a shell with the
repository at `/KidneyOS`. Run `make` there.

- If `docker` is Podman on your system, pass `--podman`. Your user then owns
  the files that the container creates.
- To choose an architecture, set `KIDNEYOS_PLATFORM`, for example to
  `linux/amd64`.
- If the pull fails with `denied` or `manifest unknown`, the image is not
  published. Build it with `scripts/build-container.bash` (on ARM hosts, add
  `--arm`).

## Maintainers

The image is the `kidneyos-builder` package in `nix/flake.nix`, which contains
the `build` devshell that CI uses. Its name is `builderImage` in the same
file, and the scripts read it from there.

The
[`container.yaml`](https://github.com/lance1416/KidneyOS/blob/main/.github/workflows/container.yaml)
workflow publishes the image when `nix/**` or `rust-toolchain.toml` changes on
`main`, or when you start it from the Actions tab. It pushes the tags
`latest-amd64` and `latest-arm64`, and the multi-architecture tag `latest`.
The package must be public on GitHub, so that `docker pull` works without a
login.

To build and push the image yourself:

```sh
scripts/build-container.bash        # amd64
scripts/build-container.bash --arm  # arm64
scripts/push-container.bash
scripts/push-container.bash --arm
```

`build-container.bash` uses the Nix of the host, or a `nixos/nix` container if
the host has none. `push-container.bash` needs a login to `ghcr.io`
(`docker login ghcr.io`) with a token that has the `write:packages` scope.
