{
  description = "Media Calendar Manager";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
  };

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "media-calendar-manager";
            version = "0.1.0";
            src = ./.;
            cargoLock.lockFile = ./Cargo.lock;

            # sqlx::query!/query_as! check every query at compile time against a real
            # schema. The Nix sandbox has no database, so build from the offline cache
            # in .sqlx/ instead (kept in sync via `cargo sqlx prepare`, see docs/deployment.md).
            SQLX_OFFLINE = "true";

            # RAW slates: field-label binds the system's LibRaw with bindgen at build time.
            nativeBuildInputs = [
              pkgs.pkg-config
              pkgs.rustPlatform.bindgenHook
            ];
            buildInputs = [ pkgs.libraw ];

            # The time-zone and migration unit tests need a live Postgres (sqlx::test),
            # which the sandbox doesn't have.
            doCheck = false;

            meta = {
              description = "Server-rendered media calendar, access and audit tool";
              license = pkgs.lib.licenses.bsd3;
              mainProgram = "media-calendar-manager";
            };
          };
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.cargo
              pkgs.rustc
              pkgs.rustfmt
              pkgs.clippy
              pkgs.rust-analyzer
              pkgs.postgresql_16
              pkgs.sqlx-cli
              pkgs.pkg-config
              pkgs.libraw
              pkgs.ffmpeg
              # field-label's LibRaw bindings (RAW slates) need this for bindgen: it sets
              # LIBCLANG_PATH and, critically, BINDGEN_EXTRA_CLANG_ARGS with the include
              # paths to glibc's dev headers, the same way packages.default's
              # nativeBuildInputs already does for the real build.
              pkgs.rustPlatform.bindgenHook
            ];

            # Peer-auth local socket, matching docs/deployment.md.
            DATABASE_URL = "postgres:///media_calendar?host=/run/postgresql";
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
          };
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
