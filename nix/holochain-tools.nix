{ pkgs, system }:
let
  manifest = builtins.fromJSON (builtins.readFile ./holochain-tools.json);
  assets = manifest.platforms.${system};
in
builtins.mapAttrs (name: asset:
  pkgs.stdenvNoCC.mkDerivation {
    pname = "${name}-release";
    inherit (asset) version;
    src = pkgs.fetchurl { inherit (asset) url sha256; };
    dontUnpack = true;
    dontBuild = true;
    dontStrip = true;
    nativeBuildInputs = pkgs.lib.optionals pkgs.stdenv.isLinux [ pkgs.autoPatchelfHook ];
    buildInputs = pkgs.lib.optionals pkgs.stdenv.isLinux [
      pkgs.stdenv.cc.cc.lib
    ];
    installPhase = ''
      runHook preInstall
      install -Dm755 "$src" "$out/bin/${asset.binary}"
      runHook postInstall
    '';
    meta = {
      description = "Official ${asset.binary} release binary for the MAP development shell";
      homepage = manifest.source;
      platforms = builtins.attrNames manifest.platforms;
    };
  }
) assets
