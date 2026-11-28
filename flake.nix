{
  description = "Bevy temporal graph viewer and Rust development shell";

  inputs = {
    harbor-rs.url = "git+https://github.com/caniko/harbor-rs.git?ref=trunk&rev=fbb4f0c146cb70d1f4c7baf1837b2dd6f84c2c2d";
    nixpkgs.follows = "harbor-rs/nixpkgs";
  };

  outputs = {
    harbor-rs,
    nixpkgs,
    ...
  }: let
    eachSystem = nixpkgs.lib.genAttrs ["x86_64-linux" "aarch64-linux"];
    project = eachSystem (system: let
      pkgs = import nixpkgs {inherit system;};
      inherit (harbor-rs.lib.mkToolchain {inherit pkgs;}) craneLib;
      cross = harbor-rs.lib.mkCross {inherit pkgs system;};
      libraries = with pkgs; [vulkan-loader libGL wayland libxkbcommon libx11 libxcursor libxi libxrandr];
      runtimePath = pkgs.lib.makeLibraryPath libraries;
      args = {
        src = craneLib.cleanCargoSource ./.;
        strictDeps = true;
        buildInputs = libraries;
        nativeBuildInputs = with pkgs; [pkg-config makeWrapper];
        cargoExtraArgs = "--locked --features windowed";
      };
      cargoArtifacts = craneLib.buildDepsOnly args;
      webPkgs = import nixpkgs {
        inherit system;
        overlays = [harbor-rs.inputs.rust-overlay.overlays.default];
      };
      wasm = harbor-rs.lib.mkWasmToolchain {pkgs = webPkgs;};
      bindgen = harbor-rs.lib.resolveWasmBindgenCli {
        pkgs = webPkgs;
        inherit (webPkgs) lib;
        cargoLock = ./Cargo.lock;
      };
    in {
      packages.default = craneLib.buildPackage (args
        // {
          inherit cargoArtifacts;
          # The real GPU integration test needs an adapter outside the Nix sandbox.
          doCheck = false;
          postFixup = ''
            wrapProgram "$out/bin/bevy-graph-view" --prefix LD_LIBRARY_PATH : "${runtimePath}"
          '';
        });
      packages.web-widget = wasm.craneLib.buildPackage {
        pname = "bevy-graph-view-web-widget";
        src = webPkgs.lib.cleanSourceWith {
          src = ./.;
          filter = path: type:
            wasm.craneLib.filterCargoSources path type || path == "${toString ./.}/web/index.js";
        };
        strictDeps = true;
        nativeBuildInputs = [bindgen.package webPkgs.binaryen];
        CARGO_PROFILE = "wasm-release";
        cargoExtraArgs = "--locked --target wasm32-unknown-unknown --lib --no-default-features --features web";
        # LTO runs when linking the real widget; there is no second dummy link to cache.
        cargoArtifacts = null;
        doCheck = false;
        installPhaseCommand = ''
          wasm-bindgen --target web --out-dir "$out" --out-name bevy_graph_view \
            "''${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm-release/bevy_graph_view.wasm"
          ${webPkgs.binaryen}/bin/wasm-opt -Oz --enable-bulk-memory \
            --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals \
            "$out/bevy_graph_view_bg.wasm" -o "$out/bevy_graph_view_bg.wasm"
          cp web/index.js "$out/index.js"
        '';
      };
      checks = {
        unit-tests = craneLib.cargoTest (args
          // {
            inherit cargoArtifacts;
            cargoTestExtraArgs = "--lib";
          });
        clippy = craneLib.cargoClippy (args
          // {
            inherit cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
          });
        fmt = craneLib.cargoFmt {inherit (args) src;};
      };
      devShells = harbor-rs.lib.mkDevShells {
        inherit pkgs cross craneLib;
        packages = libraries ++ [pkgs.pkg-config];
        pkgConfigDeps = libraries;
        extraEnv.LD_LIBRARY_PATH = runtimePath;
      };
    });
  in {
    packages = eachSystem (system: project.${system}.packages);
    checks = eachSystem (system: project.${system}.checks);
    devShells = eachSystem (system: project.${system}.devShells);
  };
}
