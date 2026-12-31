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
  configPath = "${cfg.dataDir}/config.toml";
  managed = cfg.settings != { } || cfg.passwordFile != null;
  listenPort = cfg.settings.network.listen_port or 2234;
in
{
  options.services.karmad = {
    enable = lib.mkEnableOption "karmad, the Karma Soulseek daemon";

    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.karmad;
      defaultText = lib.literalExpression "karma.packages.\${system}.karmad";
      description = "The karmad package.";
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "karma";
      description = ''
        User karmad runs as. The user `karma` is created; another must exist
        and be able to read the shared folders.
      '';
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "karma";
      description = "Group karmad runs as. The group `karma` is created.";
    };

    dataDir = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/karma";
      description = ''
        Home of the service: config.toml, the database, the API token, and
        `~/` in the settings.
      '';
    };

    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = ''
        Whether to open the port peers connect to (`network.listen_port`,
        2234 unless set). The web UI's port stays closed. With
        `network.nat_pmp_gateway` the VPN picks another port: open the
        VPN's interface in `networking.firewall.interfaces` for that.
      '';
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

    environment.systemPackages = [ cfg.package ];

    users.users = lib.mkIf (cfg.user == "karma") {
      karma = {
        isSystemUser = true;
        group = cfg.group;
        home = cfg.dataDir;
      };
    };
    users.groups = lib.mkIf (cfg.group == "karma") { karma = { }; };

    systemd.tmpfiles.rules = [ "d '${cfg.dataDir}' 0700 ${cfg.user} ${cfg.group} - -" ];

    networking.firewall.allowedTCPPorts = lib.mkIf cfg.openFirewall [ listenPort ];

    systemd.services.karmad = {
      description = "Karma Soulseek daemon";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ];
      environment.HOME = cfg.dataDir;
      # password_command runs in sh.
      path = [ pkgs.bash ];
      serviceConfig = {
        User = cfg.user;
        Group = cfg.group;
        WorkingDirectory = cfg.dataDir;
        ExecStartPre = lib.mkIf managed (
          common.installScript "karma-config"
            (common.configFile cfg ''cat "$CREDENTIALS_DIRECTORY/password"'')
            configPath
        );
        ExecStart = "${lib.getExe cfg.package} --config ${configPath} --db ${cfg.dataDir}/karma.db";
        LoadCredential = lib.mkIf (cfg.passwordFile != null) [ "password:${cfg.passwordFile}" ];
        Restart = "on-failure";
        RestartSec = 10;
        LimitNOFILE = 65536;
        UMask = "0077";
        NoNewPrivileges = true;
        PrivateTmp = true;
        PrivateDevices = true;
        ProtectSystem = "full";
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        RestrictSUIDSGID = true;
        LockPersonality = true;
      };
    };
  };
}
