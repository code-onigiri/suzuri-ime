{
  description = "suzuri-ime: Ultra-low-latency SKK-hybrid & Standard Japanese IME for Fcitx5";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in {
      packages = forAllSystems (pkgs:
        let
          rustSrc = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
            ];
          };
        in rec {
          suzuri-server = pkgs.stdenv.mkDerivation {
            pname = "suzuri-server";
            version = "1.2.0";
            src = rustSrc;

            nativeBuildInputs = [
              pkgs.cargo
              pkgs.rustc
            ];

            # Pure-Rust workspace with zero external crates: builds 100% offline!
            # Enable AVX2+FMA on x86_64-linux (x86-64-v3) for sub-0.2ms neural inference.
            RUSTFLAGS = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isx86_64 "-C target-cpu=x86-64-v3";

            buildPhase = ''
              runHook preBuild
              cargo build --release --offline --bin suzuri-server --bin suzuri_sim
              runHook postBuild
            '';

            installPhase = ''
              runHook preInstall
              install -Dm755 target/release/suzuri-server "$out/bin/suzuri-server"
              install -Dm755 target/release/suzuri_sim "$out/bin/suzuri_sim"
              runHook postInstall
            '';

            meta = with pkgs.lib; {
              description = "Ultra-low-latency Unix-socket daemon for suzuri-ime";
              platforms = platforms.linux;
              mainProgram = "suzuri-server";
            };
          };

          fcitx5-suzuri = pkgs.stdenv.mkDerivation {
            pname = "fcitx5-suzuri";
            version = "1.2.0";
            src = ./fcitx5-suzuri;

            nativeBuildInputs = [
              pkgs.cmake
              pkgs.pkg-config
            ];

            buildInputs = [
              pkgs.fcitx5
            ];

            meta = with pkgs.lib; {
              description = "Fcitx5 5.x frontend addon for suzuri-ime";
              platforms = platforms.linux;
            };
          };

          suzuri-settings = pkgs.stdenv.mkDerivation {
            pname = "suzuri-settings";
            version = "1.2.0";
            src = ./suzuri-settings;

            nativeBuildInputs = [
              pkgs.cmake
              pkgs.pkg-config
              pkgs.qt6.wrapQtAppsHook
            ];

            buildInputs = [
              pkgs.qt6.qtbase
              pkgs.qt6.qtwayland
            ];

            meta = with pkgs.lib; {
              description = "Qt6 settings & user dictionary GUI for suzuri-ime";
              platforms = platforms.linux;
              mainProgram = "suzuri-settings";
            };
          };

          suzuri-data = pkgs.stdenvNoCC.mkDerivation {
            pname = "suzuri-data";
            version = "1.2.0";

            src = pkgs.fetchurl {
              url = "https://github.com/code-onigiri/suzuri-ime/releases/download/v1.2.0/suzuri-data-v1.2.0.tar.zst";
              hash = "sha256-bO+sYz8+49hW3ljlXVTp0YP+m/pI7p1nJxDCf/Ucmv4=";
            };

            nativeBuildInputs = [ pkgs.zstd ];
            dontUnpack = true;

            installPhase = ''
              runHook preInstall
              mkdir -p "$out/share/suzuri-ime"
              tar --zstd -xf "$src" -C "$out/share/suzuri-ime"
              runHook postInstall
            '';

            meta = with pkgs.lib; {
              description = "Prebuilt dictionary, statistical tables, Ruri-v3 vectors, and neural reranker weights for suzuri-ime";
              platforms = platforms.all;
            };
          };

          default = suzuri-server;
        });

      nixosModules = rec {
        suzuri = import ./nix/module.nix { inherit self; };
        default = suzuri;
      };

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            cmake
            pkg-config
            fcitx5
            python3
          ];
          RUSTFLAGS = "-C target-cpu=native";
        };
      });
    };
}
