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
        in
        {
          inherit scryport;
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
        }
      );

      formatter = forAll (system: pkgs: pkgs.nixfmt);
    };
}
