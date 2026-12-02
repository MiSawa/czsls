{
  description = "A language server for cargo -Zscripts";
  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixpkgs-unstable";
    flake-parts = {
      url = "github:hercules-ci/flake-parts";
      inputs.nixpkgs-lib.follows = "nixpkgs";
    };
    systems.url = "github:nix-systems/default";
    devshell = {
      url = "github:numtide/devshell";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    fenix = {
      url = "github:nix-community/fenix/monthly";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };
  outputs =
    inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      systems = import inputs.systems;
      imports = [
        inputs.devshell.flakeModule
        inputs.treefmt-nix.flakeModule
      ];
      perSystem =
        {
          pkgs,
          inputs',
          self',
          ...
        }:
        {
          packages = rec {
            default = czsls;
            czsls = pkgs.rustPlatform.buildRustPackage {
              pname = "czsls";
              inherit ((fromTOML (builtins.readFile ./Cargo.toml)).package) version;
              src = ./.;
              cargoLock.lockFile = ./Cargo.lock;
            };
          };
          checks.clippy = self'.packages.default.overrideAttrs (old: {
            pname = "czsls-clippy";
            nativeBuildInputs = old.nativeBuildInputs ++ [ pkgs.clippy ];
            buildPhase = "cargo clippy --all-targets --offline -- --deny warnings";
            doCheck = false;
            installPhase = "touch $out";
          });
          treefmt = {
            projectRootFile = "flake.nix";
            programs.nixfmt.enable = true;
            programs.rustfmt.enable = true;
            programs.nixf-diagnose.enable = true;
            programs.statix.enable = true;
          };
          devshells.default = {
            packages = [
              pkgs.clang
              pkgs.cargo-release
              # Nightly, because cargo scripts need `cargo -Zscript`.
              inputs'.fenix.packages.complete.toolchain
            ];
            commands = [
              {
                name = "release";
                category = "development";
                help = "release to crates.io";
                command = ''cargo release "$@"'';
              }
            ];
          };
        };
    };
}
