self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.services.karmad;
  common = import ./settings.nix { inherit lib pkgs; };
  managed = cfg.settings != { } || cfg.passwordFile != null;
in
{
  options.services.karmad = {
    enable = lib.mkEnableOption "karmad, the Karma Soulseek daemon, as a user service";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.karmad;
      defaultText = lib.literalExpression "karma.packages.\${system}.karmad";
      description = "The karmad package.";
    };
  }
  // common.options;

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = !(cfg.settings ? soulseek && cfg.settings.soulseek ? password);
        message = "services.karmad.settings.soulseek.password must not be set because it would be written to the world-readable Nix store; use services.karmad.passwordFile instead.";
      }
    ];

    home.packages = [ cfg.package ];

    systemd.user.services.karmad = {
      Unit = {
        Description = "Karma Soulseek daemon";
        Wants = [ "network-online.target" ];
        After = [ "network-online.target" ];
      };
      Service = {
        # The default paths: ~/.config/karma/config.toml and
        # ~/.local/state/karma, so `karmad token` finds them too.
        ExecStartPre = lib.mkIf managed (
          common.installScript "karma-config"
            (common.configFile cfg "cat ${lib.escapeShellArg cfg.passwordFile}")
            "${config.xdg.configHome}/karma/config.toml"
        );
        ExecStart = lib.getExe cfg.package;
        Restart = "on-failure";
        RestartSec = 10;
        UMask = "0077";
      };
      Install.WantedBy = [ "default.target" ];
    };
  };
}
