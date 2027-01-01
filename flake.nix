{
  description = "Flake for Holochain app development with rust client and nodejs";

  inputs = {
    # Release-era Holonix pins Holochain 0.7.2, Kitsune 0.5.4 and Lair 0.9.0.
    holonix.url = "github:holochain/holonix/52717b953d9df5e79fc44bfee8ba46c33b77d5bd";

    nixpkgs.follows = "holonix/nixpkgs";
    flake-parts.follows = "holonix/flake-parts";
  };

  outputs = inputs@{ flake-parts, ... }: flake-parts.lib.mkFlake { inherit inputs; } {
    systems = builtins.attrNames inputs.holonix.devShells;
    perSystem = { inputs', pkgs, system, ... }: let
      # Holonix's release revision still defaults to 1.95; match the conductor tag.
      releaseRust = (pkgs.extend (import inputs.holonix.inputs.rust-overlay)).rust-bin.stable."1.96.1".minimal.override {
        extensions = [ "rustfmt" "clippy" ];
        targets = [ "wasm32-unknown-unknown" ];
      };
      # Release assets avoid compiling tools missing from the Holonix cache.
      releaseTools = import ./nix/holochain-tools.nix { inherit pkgs system; };
      shellTools = (builtins.attrValues releaseTools) ++ [
        inputs'.holonix.packages.hc-scaffold
        inputs'.holonix.packages.hn-introspect
      ];
    in {
      packages.holochain-tools = pkgs.symlinkJoin {
        name = "map-holochain-tools-0.7.2";
        paths = shellTools;
      };
      formatter = pkgs.nixpkgs-fmt;

        devShells.default = pkgs.mkShell {

          # 1. Tools needed at build time (running the build)
          nativeBuildInputs = [
            pkgs.pkg-config # Helper to find libraries (OpenSSL)
            pkgs.cmake      # Helper to build C dependencies
          ] ++ (pkgs.lib.optionals pkgs.stdenv.isLinux [
             # Linux-specific build tools
             pkgs.libclang
             pkgs.rustPlatform.bindgenHook
          ]);

          # 2. Libraries needed for linking (the actual code)
          buildInputs = [
            pkgs.openssl    # Shared: Pre-built OpenSSL (saves compilation time on Mac too)
            pkgs.libsodium  # Shared: Holochain crypto dependency
          ] ++ pkgs.lib.optionals pkgs.stdenv.isLinux [
            pkgs.glib
            pkgs.gtk3         # Fix for unit:test: gdk-3.0.pc for gdk-sys
            pkgs.gdk-pixbuf   # Optional, safe to include
            pkgs.webkitgtk_4_1 # Fix: provides javascriptcoregtk-4.1.pc
          ] ++ pkgs.lib.optionals pkgs.stdenv.isDarwin [
             # Mac-specific system frameworks
             pkgs.bzip2
             pkgs.libiconv
             pkgs.llvmPackages.libunwind # Essential for wasmer (Holochain) to work properly on macOS
          ];

          packages = with pkgs; [
            releaseRust
            nodejs_24
            binaryen
            cargo-nextest # Per-test timing and hang timeouts for the CI heavy tier (.config/nextest.toml)
          ] ++ shellTools;

          # Env vars
          LIBCLANG_PATH = "${pkgs.libclang.lib}/lib";

          shellHook = ''
             export PS1='\[\033[1;34m\][holonix:\w]\$\[\033[0m\] '
          '';
        };
    };
  };
}