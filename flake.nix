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
          # The fixture is built from a fileset of its own sources and the Odin adapter, so that
          # `import sp "scryport:scryport"` resolves through the collection flag.
          mkRaylibOdin =
            {
              pname,
              odinFlags ? [ ],
            }:
            pkgs.stdenv.mkDerivation {
              inherit pname;
              version = "0.1.0";
              src = lib.fileset.toSource {
                root = ./.;
                fileset = lib.fileset.unions [
                  ./fixtures/raylib-odin
                  ./adapters/odin
                ];
              };
              nativeBuildInputs = [
                pkgs.odin
                pkgs.makeWrapper
              ];
              buildInputs = [ pkgs.raylib ];
              buildPhase = ''
                runHook preBuild
                export HOME=$TMPDIR
                odin build fixtures/raylib-odin -collection:scryport=adapters/odin ${lib.escapeShellArgs odinFlags} -out:scryport-raylib-odin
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
          raylib-odin = mkRaylibOdin { pname = "scryport-raylib-odin"; };
          # The same fixture with the adapter compiled out (no socket code at all).
          raylib-odin-noadapter = mkRaylibOdin {
            pname = "scryport-raylib-odin-noadapter";
            odinFlags = [ "-define:SCRYPORT_ADAPTER=false" ];
          };
          # The C adapter (adapters/c): libscryport.a and scryport.h. `make check` runs its C unit
          # tests, the C++ program and the check of the compiled-out object in the build sandbox.
          # The glibc locales let the test of number output under a decimal-comma locale run too.
          c-adapter = pkgs.stdenv.mkDerivation {
            pname = "scryport-c-adapter";
            version = "0.1.0";
            src = lib.fileset.toSource {
              root = ./adapters/c;
              fileset = ./adapters/c;
            };
            nativeCheckInputs = [ pkgs.glibcLocales ];
            doCheck = true;
            checkTarget = "check";
            installFlags = [ "PREFIX=$(out)" ];
            meta.description = "scryport Debug Adapter for C and C++ applications (libscryport.a and scryport.h)";
          };
        in
        {
          inherit
            scryport
            raylib-odin
            raylib-odin-noadapter
            c-adapter
            ;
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
              libx11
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
          c-adapter = self.packages.${system}.c-adapter;
          # The Odin adapter (adapters/odin/scryport): `odin check -vet` with the adapter enabled and
          # compiled out, and its unit tests, so that the required `test` job verifies it (the raylib
          # fixture that embeds it only runs in a continue-on-error job).
          odin-adapter =
            pkgs.runCommand "scryport-odin-adapter-test"
              {
                nativeBuildInputs = [ pkgs.odin ];
                src = lib.fileset.toSource {
                  root = ./.;
                  fileset = ./adapters/odin;
                };
              }
              ''
                export HOME=$TMPDIR
                cd $src
                odin check adapters/odin/scryport -collection:scryport=adapters/odin -no-entry-point -vet
                odin check adapters/odin/scryport -collection:scryport=adapters/odin -no-entry-point -vet -define:SCRYPORT_ADAPTER=false
                odin test adapters/odin/scryport -collection:scryport=adapters/odin -define:ODIN_TEST_FANCY=false -out:$TMPDIR/scryport_test
                touch $out
              '';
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
