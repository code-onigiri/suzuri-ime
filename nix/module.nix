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
  effectiveDataDir =
    if cfg.dataDir != null then cfg.dataDir else "${cfg.dataPackage}/share/suzuri-ime";
  wrappedServer = pkgs.symlinkJoin {
    name = "suzuri-server-wrapped";
    paths = [ cfg.package ];
    nativeBuildInputs = [ pkgs.makeWrapper ];
    postBuild = ''
      wrapProgram "$out/bin/suzuri-server" \
        --set-default SUZURI_DATA_DIR "${effectiveDataDir}"
    '';
  };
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

    settingsPackage = lib.mkOption {
      type = lib.types.package;
      default = pkgsForSystem.suzuri-settings;
      description = "The Qt6 suzuri-settings GUI application package.";
    };

    enableSettings = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Install suzuri-settings GUI alongside suzuri-server.";
    };

    dataPackage = lib.mkOption {
      type = lib.types.package;
      default = pkgsForSystem.suzuri-data;
      description = "Prebuilt dictionary & neural model data package fetched from GitHub Releases.";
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
        Optional custom directory containing suzuri-skk runtime artifacts.
        When null (default), automatically uses `services.suzuri.dataPackage` fetched via Nix.
      '';
    };

    enableFcitx5Addon = lib.mkOption {
      type = lib.types.bool;
      default = true;
      description = "Automatically register fcitx5-suzuri in i18n.inputMethod.fcitx5.addons.";
    };
  };

  config = lib.mkIf cfg.enable {
    environment.systemPackages = [
      wrappedServer
    ] ++ lib.optional cfg.enableSettings cfg.settingsPackage;

    i18n.inputMethod.fcitx5.addons = lib.mkIf cfg.enableFcitx5Addon [
      cfg.addonPackage
    ];

    systemd.user.services.suzuri-server = {
      description = "suzuri-ime ultra-low-latency neural kana-kanji conversion daemon";
      wantedBy = [ "graphical-session.target" ];
      partOf = [ "graphical-session.target" ];
      after = [ "graphical-session.target" ];
      serviceConfig = {
        ExecStart = "${wrappedServer}/bin/suzuri-server --style ${cfg.defaultStyle}";
        Restart = "on-failure";
        RestartSec = 2;
      };
    };
  };
}
