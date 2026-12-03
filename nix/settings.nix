# What the NixOS and Home Manager modules share: the `settings` and
# `passwordFile` options, and the script that writes config.toml.
{ lib, pkgs }:
let
  toml = pkgs.formats.toml { };
in
{
  options = {
    settings = lib.mkOption {
      type = toml.type;
      default = { };
      example = lib.literalExpression ''
        {
          soulseek.username = "your-username";
          downloads.directory = "~/Downloads/karma";
          shares.directories = [ "~/Music" ];
        }
      '';
      description = ''
        karmad's config.toml, see config.example.toml in the package's
        share/doc/karma. If set, it replaces the config file at every start,
        so changes made in the web UI last only until then. Left empty, the
        file is not touched and the web UI keeps its changes.

        Put the password in `passwordFile`: this ends up in the Nix store.
      '';
    };

    passwordFile = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      example = "/run/secrets/soulseek";
      description = ''
        File with the Soulseek password on its first line. It sets
        `soulseek.password_command`, so it is read when karmad logs in, not
        copied to the Nix store.
      '';
    };
  };

  # `passwordCommand` is how the service reaches passwordFile.
  configFile =
    cfg: passwordCommand:
    toml.generate "karma-config.toml" (
      lib.recursiveUpdate cfg.settings (
        lib.optionalAttrs (cfg.passwordFile != null) {
          soulseek.password_command = passwordCommand;
        }
      )
    );

  # Copies the generated file to `path`, private, since it may hold the
  # password.
  installScript =
    name: file: path:
    pkgs.writeShellScript name ''
      set -eu
      install -D -m 600 ${file} "${path}"
    '';
}
