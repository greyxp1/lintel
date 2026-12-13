{
  config,
  lib,
  ...
}: let
  cfg = config.services.lintel.musicMic;
  loopback = capture: playback: {
    name = "libpipewire-module-loopback";
    args = {
      "audio.position" = ["FL" "FR"];
      "capture.props" = capture;
      "playback.props" = playback;
    };
  };
  target = name: object: {
    "node.name" = name;
    "target.object" = object;
    "node.dont-fallback" = true;
    "node.linger" = true;
    "node.passive" = true;
  };
in {
  options.services.lintel.musicMic = {
    enable = lib.mkEnableOption "a stereo microphone combining voice and desktop shell music";
    sourceName = lib.mkOption {
      type = lib.types.str;
      default = "desktop_shell_mic";
      description = "PipeWire node name exposed to applications as the regular microphone.";
    };
    voiceSource = lib.mkOption {
      type = lib.types.str;
      description = "PipeWire node name of the microphone that feeds the mix.";
    };
  };

  config = lib.mkIf cfg.enable {
    systemd.user.services.lintel.environment.LINTEL_MUSIC_MIX = "1";
    services.pipewire.alsa.enable = true;
    # The microphone mix already carries this stream during screenshares.
    services.pipewire.extraConfig.client."92-lintel-music"."stream.rules" = [
      {
        matches = [{"target.object" = "desktop_shell_music_sink";}];
        actions.update-props."node.virtual" = true;
      }
    ];
    services.pipewire.extraConfig.pipewire."92-desktop-shell-music-mic"."context.modules" = [
      (loopback {
          "node.name" = "desktop_shell_music_sink";
          "media.class" = "Audio/Sink/Internal";
          "node.virtual" = true;
          "priority.session" = 0;
        } {
          "node.name" = "desktop_shell_music_listen";
          "node.passive" = true;
        })
      (loopback {
        "node.name" = "desktop_shell_music_send_capture";
        "node.autoconnect" = false;
        "node.passive" = true;
      } (target "desktop_shell_music_send" "desktop_shell_mix_sink"))
      (loopback {
          "node.name" = "desktop_shell_mix_sink";
          "node.description" = "Microphone mix";
          "media.class" = "Audio/Sink/Internal";
          "node.virtual" = true;
        } {
          "node.name" = cfg.sourceName;
          "node.description" = "Microphone";
          "media.class" = "Audio/Source";
          "node.virtual" = true;
          "priority.session" = 2000;
        })
      (loopback (target "desktop_shell_voice_capture" cfg.voiceSource) (target "desktop_shell_voice_playback" "desktop_shell_mix_sink"))
    ];
  };
}
