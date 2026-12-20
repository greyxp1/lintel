{
  config,
  lib,
  pkgs,
  utils,
  ...
}: let
  cfg = config.services.lintel;
  recording = cfg.recording;
  replay = recording.replay;
  capturing = recording.enable || replay.enable;
  captureOptions = codec: {
    resolution = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "2560x1440";
      description = "Output resolution, or the captured size when unset.";
    };
    audio = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = "default_output|default_input";
      description = "GPU Screen Recorder audio sources mixed into one track, or none when null.";
    };
    codec = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = codec;
      description = "GPU Screen Recorder video codec, or its default when null.";
    };
    extraArgs = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [];
      example = ["-ffmpeg-opts" "movflags=faststart"];
      description = "Additional GPU Screen Recorder arguments.";
    };
  };
  recordingConfig = pkgs.writeText "lintel-recording.json" (builtins.toJSON {
    inherit (recording) outputDir;
    recording =
      if recording.enable
      then {inherit (recording) resolution audio codec extraArgs;}
      else null;
    replay =
      if replay.enable
      then {inherit (replay) duration quality resolution audio codec extraArgs;}
      else null;
  });
in {
  imports = [./audio.nix];

  options.services.lintel = {
    enable = lib.mkEnableOption "the Wayland desktop shell";
    package = lib.mkPackageOption pkgs "lintel" {
      default = null;
      extraDescription = "The package built by the desktop shell repository.";
    };
    playlists = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = {};
      description = "Pinned playlists keyed by name, with YouTube Music playlist IDs as values.";
    };
    mail = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "Gmail address whose unread inbox is synced with the Email tab, signing in with the app password in {option}`mailPasswordFile`.";
    };
    mailPasswordFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "File holding the Gmail app password.";
    };
    recording =
      {
        enable = lib.mkEnableOption "manual screen recording through the desktop portal, toggled with `lintel record toggle`";
        outputDir = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          description = "Directory for saved recordings and replays, or {file}`~/Videos` when unset.";
        };
        replay =
          {
            enable = lib.mkEnableOption "a replay buffer started with the shell and saved with `lintel record replay`";
            duration = lib.mkOption {
              type = lib.types.ints.between 2 86400;
              default = 120;
              description = "Seconds kept in the replay buffer.";
            };
            quality = lib.mkOption {
              type = lib.types.str;
              default = "40000";
              description = "Constant replay bitrate in kbps.";
            };
          }
          // captureOptions "av1";
      }
      // captureOptions null;
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.mail == null || cfg.mailPasswordFile != null;
        message = "services.lintel.mail requires services.lintel.mailPasswordFile.";
      }
    ];
    environment.systemPackages = [cfg.package];
    xdg.portal.enable = lib.mkIf capturing true;
    systemd.user.services.lintel = {
      description = "Wayland desktop shell";
      wantedBy = ["graphical-session.target"];
      after = ["graphical-session.target"] ++ lib.optional capturing "xdg-desktop-portal.service";
      wants = lib.optional capturing "xdg-desktop-portal.service";
      partOf = ["graphical-session.target"];
      enableDefaultPath = false;
      serviceConfig = {
        ExecStart = utils.escapeSystemdExecArgs (
          [(lib.getExe cfg.package)]
          ++ lib.concatLists (lib.mapAttrsToList (name: id: ["--playlist" "${name}=${id}"]) cfg.playlists)
          ++ lib.optionals (cfg.mail != null) ["--mail" cfg.mail]
          ++ lib.optionals (cfg.mailPasswordFile != null) ["--mail-password-file" cfg.mailPasswordFile]
          ++ lib.optionals capturing ["--recording-config" "${recordingConfig}"]
        );
        Restart = "on-failure";
        # Lintel stops its recorders itself so they can finalize their files.
        KillMode = "mixed";
      };
    };
  };
}
