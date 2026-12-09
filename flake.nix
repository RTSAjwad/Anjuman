{
  description = "Anjuman — Anki-inspired spaced repetition platform (monorepo)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";

    # Rust toolchain (stable, with wasm target) via rust-overlay, shared across
    # both the client and the server so there is exactly one Rust in the shell.
    rust-overlay.url = "github:oxalica/rust-overlay";

    # flake-parts is the structural framework (used by services-flake /
    # process-compose-flake).
    flake-parts.url = "github:hercules-ci/flake-parts";

    # Development services (Postgres) via flake-parts.
    process-compose-flake.url = "github:Platonic-Systems/process-compose-flake";
    services-flake.url = "github:juspay/services-flake";
  };

  outputs = inputs @ {flake-parts, ...}:
    flake-parts.lib.mkFlake {inherit inputs;} {
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];

      imports = [
        inputs.process-compose-flake.flakeModule
      ];

      perSystem = {system, ...}: let
        # Apply the rust-overlay to our pkgs so `pkgs.rust-bin` is available.
        pkgs = import inputs.nixpkgs {
          inherit system;
          overlays = [(import inputs.rust-overlay)];
        };

        rust-toolchain = pkgs.rust-bin.stable.latest.default.override {
          targets = ["wasm32-unknown-unknown"];
          extensions = ["rust-src" "rust-analyzer" "clippy" "rustfmt"];
        };

        # Native build inputs for the Linux (libadwaita) shell.
        linux-native-inputs = with pkgs; [
          pkg-config
          gtk4
          libadwaita
          glib
        ];

        # BoltFFI CLI, built from crates.io (not yet in nixpkgs). Built with our
        # rust-overlay toolchain because boltffi_cli needs edition 2024.
        boltffi-cli = let
          rust-platform = pkgs.makeRustPlatform {
            rustc = rust-toolchain;
            cargo = rust-toolchain;
          };
        in
          rust-platform.buildRustPackage rec {
            pname = "boltffi_cli";
            version = "0.30.1";

            src = pkgs.fetchCrate {
              inherit pname version;
              hash = "sha256-FtD5ZPq0tY+c30VE8H0Qx+VpB/RbdfVUPBUWwTHfgIQ=";
            };

            cargoHash = "sha256-DdfG8Z1joV1ftyIw9UIF0GVYalxMC1gYZtxIWeF8O/E=";

            doCheck = false;
          };

        # --- Client (Crux cross-platform app) dependencies ---
        client-packages = with pkgs; [
          rust-toolchain

          # `cargo rustc` is invoked by `boltffi pack wasm` to emit binding
          # metadata; `shared` compiles to a `cdylib`/`staticlib` and needs a C
          # linker. The dev shell inherits one from `stdenv`, but the `nix run
          # .#client` app and the process-compose `frontend` process run pnpm
          # outside `mkShell`, so it must be listed explicitly.
          stdenv.cc

          # Web (React) shell tooling. Both are consumed by `boltffi pack wasm`
          # (the shared step for *every* web shell, not a Leptos-only concern):
          # `wasm-bindgen-cli` generates the JS bindings glue, and `binaryen`
          # provides `wasm-opt`, which boltffi runs to optimize the emitted WASM
          # when `boltffi.toml` sets `profile = "release"`.
          wasm-bindgen-cli
          binaryen

          # TypeScript type generation (facet) shells out to pnpm.
          pnpm
          nodejs
          # `tsc` typechecks BoltFFI's generated TS bindings at the end of
          # `boltffi pack wasm` (React shell). Not otherwise on $PATH.
          typescript

          # FFI bindings + type generation for native shells.
          boltffi-cli

          # General Rust workflow.
          cargo-watch
          cargo-edit
        ];

        # --- Server (Axum backend) dependencies ---
        server-packages = with pkgs; [
          rust-toolchain

          rust-analyzer
          sqlx-cli
          postgresql

          # `cc` is a build-time dependency of `ring` (via `jsonwebtoken`). The
          # dev shell inherits a C compiler from `stdenv`, but the bare `nix run
          # .#server` app and the process-compose `server` process run `cargo`
          # outside `mkShell`, so it must be listed explicitly.
          stdenv.cc

          pkg-config
          openssl

          just
        ];

        # Pre-flight guard for the `.#anjuman` group: fail fast with a clear
        # message if something else (e.g. a leftover manual Postgres in
        # /tmp/anjpg) already holds 127.0.0.1:5432, so the stack never silently
        # connects to the wrong database. Uses bash's /dev/tcp, no extra dep.
        db-port-preflight = pkgs.writeShellScriptBin "anjuman-db-port-preflight" ''
          if (exec 3<>/dev/tcp/127.0.0.1/5432) 2>/dev/null; then
            echo "error: 127.0.0.1:5432 is already in use by another Postgres." >&2
            echo "Stop it (e.g. 'pg_ctl -D /tmp/anjpg stop'), then retry 'nix run .#anjuman'." >&2
            echo "Aborting so the dev stack does not silently reuse the wrong database." >&2
            exit 1
          fi
        '';
      in {
        formatter = pkgs.alejandra;

        packages = {
          inherit boltffi-cli;
          default = boltffi-cli;
        };

        # One-command runners for the individual dev processes (complementary to
        # the process-compose group below, which runs the whole stack at once).
        apps = {
          # `nix run .#server` — run the Axum backend (Postgres must already be
          # up; see `nix run .#anjuman`). Builds offline from `server/.sqlx`, and
          # migrates the target DB at startup (via `main.rs`) — unchanged. This is
          # a dev convenience that may point at any DATABASE_URL, so it does NOT
          # run a separate migrate step; only the `.#anjuman` group does that.
          server = {
            type = "app";
            program = let
              run = pkgs.writeShellApplication {
                name = "anjuman-server";
                runtimeInputs = server-packages;
                text = ''
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  export SQLX_OFFLINE="''${SQLX_OFFLINE:-true}"
                  exec cargo run --manifest-path server/Cargo.toml -- "$@"
                '';
              };
            in "${run}/bin/anjuman-server";
            meta.description = "Run the Anjuman Axum backend on 127.0.0.1:3000";
          };

          # `nix run .#seed` — seed a simulated school + one year of study
          # (stage 12 Phase 6). Runs against DATABASE_URL (default: the dev DB).
          seed = {
            type = "app";
            program = let
              run = pkgs.writeShellApplication {
                name = "anjuman-seed";
                runtimeInputs = server-packages;
                text = ''
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  export ANJUMAN_MEDIA_DIR="''${ANJUMAN_MEDIA_DIR:-data/media}"
                  export SQLX_OFFLINE="''${SQLX_OFFLINE:-true}"
                  exec cargo run --manifest-path server/Cargo.toml --bin seed_sim -- "$@"
                '';
              };
            in "${run}/bin/anjuman-seed";
            meta.description = "Seed a simulated school + one year of study (pass --reset to rebuild)";
          };

          # `nix run .#seed-smoke` — seed the smoke-test fixture: deck 1
          # ("Biology 101") + ~75 days of Alice's FSRS history for the stats
          # smoke suite (separate from the full `.#seed` simulation).
          seed-smoke = {
            type = "app";
            program = let
              run = pkgs.writeShellApplication {
                name = "anjuman-seed-smoke";
                runtimeInputs = server-packages;
                text = ''
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  export SQLX_OFFLINE="''${SQLX_OFFLINE:-true}"
                  exec cargo run --manifest-path server/Cargo.toml --bin seed_smoke -- "$@"
                '';
              };
            in "${run}/bin/anjuman-seed-smoke";
            meta.description = "Seed the smoke-test fixture (Biology 101 + Alice's reviews)";
          };

          # `nix run .#prepare` — regenerate `server/.sqlx` offline query data.
          # Run from the repository root. Forced online (it queries the live
          # schema) even though the dev shells export `SQLX_OFFLINE=true`, and it
          # does not migrate.
          prepare = {
            type = "app";
            program = let
              run = pkgs.writeShellApplication {
                name = "anjuman-prepare";
                runtimeInputs = server-packages;
                text = ''
                  cd server
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  export SQLX_OFFLINE=false
                  exec cargo sqlx prepare -- --all-targets "$@"
                '';
              };
            in "${run}/bin/anjuman-prepare";
            meta.description = "Regenerate server/.sqlx offline query data (online; no auto-migrate) — run from the repo root";
          };

          # `nix run .#prepare-check` — verify `server/.sqlx` is up to date.
          prepare-check = {
            type = "app";
            program = let
              run = pkgs.writeShellApplication {
                name = "anjuman-prepare-check";
                runtimeInputs = server-packages;
                text = ''
                  cd server
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  export SQLX_OFFLINE=false
                  exec cargo sqlx prepare --check -- --all-targets "$@"
                '';
              };
            in "${run}/bin/anjuman-prepare-check";
            meta.description = "Verify server/.sqlx is current (online; no auto-migrate) — run from the repo root";
          };

          # `nix run .#client` — serve the React shell. Installs deps, rebuilds
          # the generated WASM + TS bindings (they change whenever the core's
          # Event/ViewModel/Effect or a shell-facing `*View` changes), clears
          # Vite's stale dep cache, then starts the React Router dev server on
          # http://127.0.0.1:5173.
          client = {
            type = "app";
            program = let
              serve = pkgs.writeShellApplication {
                name = "anjuman-client";
                runtimeInputs = client-packages;
                text = ''
                  cd client/shells/react
                  if [ ! -d node_modules ]; then
                    pnpm install
                  fi
                  # TODO: skip the wasm/types rebuild when the core hasn't
                  # changed (stamp the shared/ source hash vs. a cached marker);
                  # correctness over speed for now.
                  pnpm run wasm:build
                  pnpm run types:build
                  rm -rf node_modules/.vite
                  exec pnpm run dev "$@"
                '';
              };
            in "${serve}/bin/anjuman-client";
            meta.description = "Serve the Anjuman React shell (127.0.0.1:5173)";
          };
        };

        devShells = {
          default = pkgs.mkShell {
            name = "anjuman";

            packages = client-packages ++ server-packages;

            nativeBuildInputs = linux-native-inputs;

            RUST_SRC_PATH = "${rust-toolchain}/lib/rustlib/src/rust/library";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath linux-native-inputs;

            shellHook = ''
              export DATABASE_URL=''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}
              # Build against the committed `server/.sqlx` offline data so
              # `cargo build`/`cargo test` don't need a live DB. Refresh it with
              # `SQLX_OFFLINE=false cargo sqlx prepare --manifest-path server/Cargo.toml --all-targets`.
              export SQLX_OFFLINE=''${SQLX_OFFLINE:-true}

              echo "Anjuman dev shell (rust $(rustc --version | awk '{print $2}'))"
              echo "  wasm target:  $(rustup target list --installed 2>/dev/null | grep wasm32 || echo 'via toolchain')"
              echo "  Postgres:     run 'nix run .#anjuman' in another terminal"
            '';
          };

          client = pkgs.mkShell {
            name = "anjuman-client";

            packages = client-packages;

            nativeBuildInputs = linux-native-inputs;

            RUST_SRC_PATH = "${rust-toolchain}/lib/rustlib/src/rust/library";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath linux-native-inputs;

            shellHook = ''
              echo "Anjuman client dev shell (rust $(rustc --version | awk '{print $2}'))"
            '';
          };

          server = pkgs.mkShell {
            name = "anjuman-server";

            packages = server-packages;

            shellHook = ''
              export DATABASE_URL=''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}
              # Build against the committed `server/.sqlx` offline data so
              # `cargo build`/`cargo test` don't need a live DB. Refresh it with
              # `SQLX_OFFLINE=false cargo sqlx prepare --manifest-path server/Cargo.toml --all-targets`.
              export SQLX_OFFLINE=''${SQLX_OFFLINE:-true}

              echo "Anjuman server dev shell (rust $(rustc --version | awk '{print $2}'))"
              echo "  Postgres: run 'nix run .#anjuman' in another terminal"
            '';
          };
        };

        # The "anjuman" process-compose service group — brings up the full
        # dev stack (Postgres + server + frontend). Run it with
        # `nix run .#anjuman`; process-compose shows a TUI with all three logs.
        process-compose."anjuman" = {
          imports = [
            inputs.services-flake.processComposeModules.default
          ];

          services.postgres."pg" = {
            enable = true;
            initialDatabases = [
              {name = "anjuman";}
              # Separate DB for `server/tests/` integration tests.
              {name = "anjuman_test";}
            ];
          };

          settings.processes = {
            # Fail fast if the port is already taken (see `db-port-preflight`).
            # `migrate` waits for this, so a stray Postgres can never let the
            # stack serve against the wrong database.
            preflight = {
              command = "${db-port-preflight}/bin/anjuman-db-port-preflight";
            };

            # Bring the dev database up to date before the server starts. Run as
            # an explicit step (not inside `cargo run`) so the server never races
            # pending migrations, and so a broken migration fails fast and alone.
            migrate = {
              command = pkgs.writeShellApplication {
                name = "anjuman-migrate";
                runtimeInputs = server-packages;
                text = ''
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  exec sqlx migrate run --source server/migrations
                '';
              };
              depends_on = {
                preflight.condition = "process_completed_successfully";
                pg.condition = "process_healthy";
              };
            };

            # Run the Axum backend. Postgres (above) is started by this group, so
            # `DATABASE_URL` points at the group's own Postgres. Wait for the
            # `migrate` step to finish successfully first (which itself waits for
            # Postgres to be healthy), so the server's startup never races an
            # unmigrated database. `cargo run` itself is unchanged.
            server = {
              command = pkgs.writeShellApplication {
                name = "anjuman-server";
                runtimeInputs = server-packages;
                text = ''
                  export DATABASE_URL="''${DATABASE_URL:-postgres://127.0.0.1:5432/anjuman}"
                  export SQLX_OFFLINE="''${SQLX_OFFLINE:-true}"
                  exec cargo run --manifest-path server/Cargo.toml
                '';
              };
              depends_on = {
                pg.condition = "process_healthy";
                migrate.condition = "process_completed_successfully";
              };
            };

            # Serve the React shell: install deps, rebuild the generated WASM +
            # TS bindings, clear Vite's stale dep cache, then run the React
            # Router dev server on 127.0.0.1:5173.
            frontend = {
              command = pkgs.writeShellApplication {
                name = "anjuman-react";
                runtimeInputs = client-packages;
                text = ''
                  if [ ! -d node_modules ]; then
                    pnpm install
                  fi
                  pnpm run wasm:build
                  pnpm run types:build
                  rm -rf node_modules/.vite
                  exec pnpm run dev
                '';
              };
              working_dir = "client/shells/react";
            };
          };
        };
      };
    };
}
