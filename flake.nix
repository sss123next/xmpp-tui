{
  description = "xmpp-tui — terminal XMPP client (Rust + ratatui + tokio-xmpp)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs =
    {
      self,
      nixpkgs,
      flake-utils,
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          config = { };
        };

        # Cargo workspace members (none yet, single crate)
        # inherit (pkgs) rustPlatform;

        # Build-time dependencies for aws-lc-sys, ring, etc.
        nativeBuildInputs = with pkgs; [
          cargo
          rustc
          gcc              # cc linker для aws-lc-sys / ring
          cmake
          pkg-config
        ];

        # Runtime dependencies
        buildInputs = with pkgs; [
          sqlite
        ];

        # Shell inputs: dev tools + build deps
        shellInputs = nativeBuildInputs ++ (with pkgs; [
          sqlite
          rustfmt
          clippy
          cargo-edit
          cargo-audit
          bacon          # cargo watch TUI
          hunspell       # словари для zspell
          hunspellDicts.en_US
        ]);

      in
      {
        # --- Пакет xmpp-tui ---
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "xmpp-tui";
          version = "0.1.0";
          src = ./.;

          cargoLock = {
            lockFile = ./Cargo.lock;
            allowBuiltinFetchGit = true;
          };

          # Debug: find where cargo put the build artifacts
          inherit nativeBuildInputs buildInputs;

          # aws-lc-sys: не пытаться скачать Go, не падать на тестах,
          # строить из исходов (системный AWS-LC не найден).
          AWS_LC_SYS_NO_ASM = "1";
          AWS_LC_SYS_NO_PREFIX = "1";
          AWS_LC_SYS_USE_SYSTEM = "0";

          # Проверки
          doCheck = false; # пока нет тестов, отключено
          doDocCheck = false;

          meta = with nixpkgs.lib; {
            description = "Terminal XMPP client — ratatui + tokio-xmpp";
            homepage = "https://gitlab.com/xmpp-rs/xmpp-rs";
            license = licenses.gpl3Only;
            mainProgram = "xmpp-tui";
            platforms = platforms.linux;
          };
        };

        # --- devShell для разработки ---
        devShells.default = pkgs.mkShell {
          inherit nativeBuildInputs;
          buildInputs = shellInputs;

          # /home смонтирован noexec, поэтому target — на tmpfs
          CARGO_TARGET_DIR = "/tmp/xmpp-tui-target";

          shellHook = ''
            echo "❄️  xmpp-tui devShell (${
              builtins.substring 0 7 self.lastModifiedDate or "dirty"
            })"
            echo "   Rust:  $(rustc --version)"
            echo "   Cargo: $(cargo --version)"
            echo "   GCC:   $(gcc --version | head -1)"
            echo "   Target: $CARGO_TARGET_DIR"
            echo ""
            echo "   Commands:"
            echo "     cargo check   — проверить компиляцию"
            echo "     cargo build   — собрать debug"
            echo "     cargo clippy  — линтер"
            echo "     bacon         — TUI-мониторинг сборки"
          '';
        };
      }
    );
}
