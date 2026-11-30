{
  config,
  lib,
  pkgs,
  utils,
  ...
}: let
  cfg = config.services.lintel;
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
      description = "Gmail address whose unread inbox is synced with the Email tab, signing in with the `App Password` field of its `accounts.google.com` rbw entry.";
    };
    mailPasswordFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "File holding the Gmail app password, read instead of rbw so mail syncs while the vault is locked.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [cfg.package];
    systemd.user.services.lintel = {
      description = "Wayland desktop shell";
      wantedBy = ["graphical-session.target"];
      after = ["graphical-session.target"];
      partOf = ["graphical-session.target"];
      enableDefaultPath = false;
      serviceConfig = {
        ExecStart = utils.escapeSystemdExecArgs (
          [(lib.getExe cfg.package)]
          ++ lib.concatLists (lib.mapAttrsToList (name: id: ["--playlist" "${name}=${id}"]) cfg.playlists)
          ++ lib.optionals (cfg.mail != null) ["--mail" cfg.mail]
          ++ lib.optionals (cfg.mailPasswordFile != null) ["--mail-password-file" cfg.mailPasswordFile]
        );
        Restart = "on-failure";
      };
    };
  };
}
