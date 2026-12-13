{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.suzuri;
  pkgsForSystem = self.packages.${pkgs.stdenv.hostPlatform.system};
in
{
  options.services.suzuri = {
    enable = lib.mkEnableOption "suzuri-ime (ultra-low-latency SKK-hybrid & Standard Japanese IME for Fcitx5)";

    package = lib.mkOption {
      type = lib.types.package;
      default = pkgsForSystem.suzuri-server;
      description = "The suzuri-server daemon package.";
    };

    addonPackage = lib.mkOption {
      type = lib.types.package;
      default = pkgsForSystem.fcitx5-suzuri;
      description = "The fcitx5-suzuri addon package.";
    };

    defaultStyle = lib.mkOption {
      type = lib.types.enum [
        "skk_hybrid"
        "standard"
      ];
      default = "skk_hybrid";
      description = "Default input style for suzuri-server (switchable at runtime with Ctrl+Shift+M).";
    };

    dataDir = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = ''
        Optional explicit directory containing suzuri-skk runtime artifacts
        (merged_v8_modern.szdk, ngram_v7.szng, colloc_v3.szcl, sem_ruri_v1.szsm, skk_reranker_v9.szsk).
        When null, suzuri-server automatically looks in $XDG_DATA_HOME/suzuri-ime (~/.local/share/suzuri-ime).
      '';
    };

    enableFcitx5Addon = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Automatically register fcitx5-suzuri in i18n.inputMethod.fcitx5.addons.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];

    i18n.inputMethod.fcitx5.addons = lib.mkIf cfg.enableFcitx5Addon [
      cfg.addonPackage
    ];

    systemd.user.services.suzuri-server = {
      description = "suzuri-ime ultra-low-latency neural kana-kanji conversion daemon";
      wantedBy = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      serviceConfig = {
        ExecStart = "${cfg.package}/bin/suzuri-server --style ${cfg.defaultStyle}";
        Restart = "on-failure";
        RestartSec = 2;
      };
      environment = lib.optionalAttrs (cfg.dataDir != null) {
        SUZURI_DATA_DIR = cfg.dataDir;
      };
    };
  };
}
