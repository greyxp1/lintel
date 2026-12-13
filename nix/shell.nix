{
  adwaita-icon-theme,
  alsa-lib,
  cairo,
  curl,
  curlMinimal,
  gh,
  glib,
  gtk4,
  gpu-screen-recorder,
  lib,
  librsvg,
  libxkbcommon,
  makeWrapper,
  makeDesktopItem,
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
    buildInputs = [alsa-lib cairo glib gtk4 librsvg pango libxkbcommon (curlMinimal.override {
      gssSupport = false;
      scpSupport = false;
    })];
    env.NIX_LDFLAGS = "-z pack-relative-relocs";
    # cargoBuildHook disables the profile's strip and stdenv only strips debug info by default
    stripAllList = ["bin"];
    postInstall = ''
      mkdir -p "$out/share/applications"
      cp ${makeDesktopItem {
        name = "org.lintel.Music";
        desktopName = "Lintel Music";
        exec = "lintel music open";
        icon = "audio-x-generic";
        categories = ["AudioVideo" "Audio" "Music" "Player"];
      }}/share/applications/*.desktop "$out/share/applications/"
    '';
    postFixup = ''
      wrapProgram "$out/bin/lintel" --prefix PATH : "${lib.makeBinPath [curl gh gpu-screen-recorder pipewire pulseaudio wireplumber wl-clipboard wtype xdg-utils]}"
      wrapProgram "$out/bin/lintel-music" --prefix XDG_DATA_DIRS : "${adwaita-icon-theme}/share" --prefix PATH : "${lib.makeBinPath [curl]}"
      ln -s lintel "$out/bin/lintel-pinentry"
    '';
    meta.mainProgram = "lintel";
  }
