# Nix

The Nix devshell contains every tool that KidneyOS needs. It works on
`x86_64-linux` and `aarch64-linux` hosts, and on Windows inside
[WSL](https://learn.microsoft.com/en-us/windows/wsl). On macOS, use
[Docker](./docker.md) or the [macOS instructions](./macos.md).

## Install Nix

Nix works next to your system's package manager. The
[Determinate Nix Installer](https://docs.determinate.systems/) installs it
with flakes enabled:

```sh
curl -fsSL https://install.determinate.systems/nix | sh -s -- install
```

You can also use the [official installer](https://nixos.org/download). In that
case, enable flakes with this line in `~/.config/nix/nix.conf`:

```text
experimental-features = nix-command flakes
```

## Start the devshell

```sh
nix develop ./nix
```

The first start downloads the tools and takes a while. Run the command again
in each new terminal.

## Load the devshell automatically

This step is optional. [direnv](https://github.com/direnv/direnv) with
[nix-direnv](https://github.com/nix-community/nix-direnv) loads the devshell
when you enter the repository. Install both, then run:

```sh
direnv allow
```

An IDE with a direnv extension, such as
[the one for VS Code](https://marketplace.visualstudio.com/items?itemName=mkhl.direnv),
uses the same environment.
