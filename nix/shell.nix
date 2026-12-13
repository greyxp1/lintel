{
  alsa-lib,
  cairo,
  curl,
  gh,
  glib,
  gpu-screen-recorder,
  lib,
  librsvg,
  libxkbcommon,
  makeWrapper,
  openssl,
  pango,
  pipewire,
  pulseaudio,
  wireplumber,
  wl-clipboard,
  wtype,
  pkg-config,
  rustPlatform,
  xdg-utils,
}:
  rustPlatform.buildRustPackage {
    pname = "lintel";
    version = "0.1.0";
    src = lib.cleanSource ../.;
    cargoLock.lockFile = ../Cargo.lock;
    nativeBuildInputs = [makeWrapper pkg-config];
    buildInputs = [alsa-lib curl openssl cairo glib librsvg pango libxkbcommon];
    # cargoBuildHook disables the profile's strip and stdenv only strips debug info by default
    stripAllList = ["bin"];
    postFixup = ''
      wrapProgram "$out/bin/lintel" --prefix PATH : "${lib.makeBinPath [curl gh gpu-screen-recorder pipewire pulseaudio wireplumber wl-clipboard wtype xdg-utils]}"
      ln -s lintel "$out/bin/lintel-pinentry"
    '';
    meta.mainProgram = "lintel";
  }
