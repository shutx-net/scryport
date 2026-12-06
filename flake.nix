{
  description = "scryport - desktop harness";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      lib = nixpkgs.lib;
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: lib.genAttrs systems (system: f system nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (
        system: pkgs:
        let
          scryport = pkgs.rustPlatform.buildRustPackage {
            pname = "scryport";
            version = (lib.importTOML ./Cargo.toml).package.version;
            src = lib.cleanSource ./.;
            cargoLock.lockFile = ./Cargo.lock;
            cargoBuildFlags = [
              "-p"
              "scryport"
            ];
            doCheck = false;
            meta.mainProgram = "scryport";
          };
          raylib-odin = pkgs.stdenv.mkDerivation {
            pname = "scryport-raylib-odin";
            version = "0.1.0";
            src = ./fixtures/raylib-odin;
            nativeBuildInputs = [
              pkgs.odin
              pkgs.makeWrapper
            ];
            buildInputs = [ pkgs.raylib ];
            buildPhase = ''
              runHook preBuild
              export HOME=$TMPDIR
              odin build . -out:scryport-raylib-odin
              runHook postBuild
            '';
            installPhase = ''
              runHook preInstall
              install -Dm755 scryport-raylib-odin $out/bin/scryport-raylib-odin
              wrapProgram $out/bin/scryport-raylib-odin \
                --prefix LD_LIBRARY_PATH : ${
                  lib.makeLibraryPath [
                    pkgs.libglvnd
                    pkgs.mesa
                  ]
                } \
                --set-default LIBGL_DRIVERS_PATH ${pkgs.mesa}/lib/dri \
                --set-default __EGL_VENDOR_LIBRARY_FILENAMES ${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json
              runHook postInstall
            '';
            meta.mainProgram = "scryport-raylib-odin";
          };
        in
        {
          inherit scryport raylib-odin;
          default = scryport;
        }
      );

      devShells = forAll (
        system: pkgs: {
          default = pkgs.mkShell {
            packages = with pkgs; [
              rustc
              cargo
              clippy
              rustfmt
              rust-analyzer
              xorg-server
              xkbcomp
              xkeyboard-config
              mesa
              libglvnd
              odin
              raylib
              SDL2
              sdl3
              jq
              actionlint
              shellcheck
              nixfmt
            ];
            LD_LIBRARY_PATH = lib.makeLibraryPath [
              pkgs.libglvnd
              pkgs.mesa
            ];
            LIBGL_DRIVERS_PATH = "${pkgs.mesa}/lib/dri";
            __EGL_VENDOR_LIBRARY_FILENAMES = "${pkgs.mesa}/share/glvnd/egl_vendor.d/50_mesa.json";
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          };
        }
      );

      checks = forAll (
        system: pkgs: {
          scryport = self.packages.${system}.scryport;
          fmt =
            pkgs.runCommand "scryport-fmt"
              {
                nativeBuildInputs = [ pkgs.rustfmt ];
                src = lib.cleanSource ./.;
              }
              ''
                find $src -name '*.rs' -print0 | xargs -0 rustfmt --check --edition 2024
                touch $out
              '';
          nixfmt =
            pkgs.runCommand "scryport-nixfmt"
              {
                nativeBuildInputs = [ pkgs.nixfmt ];
                src = lib.cleanSource ./.;
              }
              ''
                find $src -name '*.nix' -print0 | xargs -0 -r nixfmt --check
                touch $out
              '';
          actionlint =
            pkgs.runCommand "scryport-actionlint"
              {
                nativeBuildInputs = [
                  pkgs.actionlint
                  pkgs.shellcheck
                ];
                src = lib.cleanSource ./.;
              }
              ''
                cd $src
                actionlint .github/workflows/*.yml
                touch $out
              '';
          shellcheck =
            pkgs.runCommand "scryport-shellcheck"
              {
                nativeBuildInputs = [ pkgs.shellcheck ];
                src = lib.cleanSource ./.;
              }
              ''
                find $src -name '*.sh' -print0 | xargs -0 -r shellcheck
                touch $out
              '';
        }
      );

      formatter = forAll (system: pkgs: pkgs.nixfmt);
    };
}
