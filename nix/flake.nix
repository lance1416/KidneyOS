{
  description = "KidneyOS";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    # After a change of the channel in rust-toolchain.toml, run `nix flake
    # update rust-overlay --flake ./nix`.
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      # The name of the published builder image. scripts/*-container.* read it
      # from this line, so keep its form.
      builderImage = "ghcr.io/lance1416/kidneyos-builder";

      # Only Linux: nixpkgs has no GRUB for Darwin.
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f {
            inherit system;
            pkgs = import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            };
          }
        );
    in
    {
      # Run with `nix fmt` in the nix directory.
      formatter = forAllSystems ({ pkgs, ... }: pkgs.nixfmt-tree);

      # Run with `nix flake check ./nix`.
      checks = forAllSystems (
        { system, pkgs }:
        let
          # The files tracked by Git.
          src = ../.;
          lint =
            name: nativeBuildInputs: script:
            pkgs.runCommand name { inherit nativeBuildInputs; } ''
              cp -r --no-preserve=mode ${src} src
              cd src
              ${script}
              touch $out
            '';
        in
        {
          # Build the devShells, which `nix flake check` only evaluates.
          devShell-build = self.devShells.${system}.build;
          devShell-default = self.devShells.${system}.default;

          nix-fmt = lint "nix-fmt" [ self.formatter.${system} ] ''
            treefmt --ci --tree-root .
          '';

          shellcheck = lint "shellcheck" [ pkgs.shellcheck ] ''
            shellcheck scripts/*.bash
          '';

          actionlint = lint "actionlint" [ pkgs.actionlint pkgs.shellcheck ] ''
            actionlint .github/workflows/*.yaml
          '';
        }
      );

      packages = forAllSystems (
        { system, pkgs }: {
          # A Docker image with the `build` devShell.
          # .github/workflows/container.yaml publishes it.
          kidneyos-builder = pkgs.dockerTools.buildNixShellImage {
            name = builderImage;
            tag = "latest";
            drv = self.devShells.${system}.build;
          };
        }
      );

      devShells = forAllSystems (
        { system, pkgs }:
        let
          inherit (pkgs)
            actionlint
            bochs
            gdb
            git
            gnumake
            grcov
            gzip
            mdbook
            mdsh
            mkShell
            mtools
            qemu
            rust-bin
            shellcheck
            xorriso
            xxd
            xz
            ;
          rust = rust-bin.fromRustupToolchainFile ../rust-toolchain.toml;
          # On other hosts, the user programs and the host tests need a cross
          # toolchain, and the tests run in QEMU's user-mode emulation.
          x86_64-native = system == "x86_64-linux";
          x86_64-pkgs = pkgs.pkgsCross.gnu64;
          x86_64-cc = x86_64-pkgs.stdenv.cc;
          # The ISO needs the GRUB modules for BIOS (i386-pc). Only the GRUB
          # package for x86_64 has them.
          grub2 =
            if x86_64-native then
              pkgs.grub2
            else
              pkgs.runCommand "grub2-mkrescue-x86_64-cross"
                {
                  nativeBuildInputs = [ pkgs.makeWrapper ];
                }
                ''
                  makeWrapper ${pkgs.grub2}/bin/grub-mkrescue $out/bin/grub-mkrescue \
                    --add-flags "--directory=${x86_64-pkgs.grub2}/lib/grub/i386-pc"
                '';
        in
        {
          # The shell that CI and the builder image use.
          build = mkShell (
            {
              packages = [
                actionlint
                # scripts/check-mdsh.bash and CI's generated-files check use git.
                git
                gnumake
                grcov
                grub2
                gzip
                mdbook
                mdsh
                mtools
                qemu
                rust
                shellcheck
                xorriso
                xz
              ]
              ++ pkgs.lib.optional (!x86_64-native) x86_64-cc;

              shellHook = ''
                export CARGO_TARGET_DIR="$PWD/build/target"
              '';
            }
            // pkgs.lib.optionalAttrs (!x86_64-native) {
              CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER = "${x86_64-cc.targetPrefix}cc";
              CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER = "${qemu}/bin/qemu-x86_64";
            }
          );

          default = self.devShells.${system}.build.overrideAttrs (oldAttrs: {
            nativeBuildInputs = oldAttrs.nativeBuildInputs ++ [
              bochs
              gdb
              xxd
            ];
          });
        }
      );
    };
}
