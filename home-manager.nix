self:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  cfg = config.programs.maeppchen;
  platform = pkgs.stdenv.hostPlatform;
  packages = self.packages.${platform.system};
  inherit (lib.importJSON ./src-tauri/tauri.conf.json) identifier;
  configDir =
    if platform.isDarwin then
      "${config.home.homeDirectory}/Library/Application Support"
    else
      config.xdg.configHome;
in
{
  options.programs.maeppchen = {
    enable = lib.mkEnableOption "Maeppchen offline pull request review";

    enableRust = lib.mkEnableOption "bundling Rust tools with the default Maeppchen package on macOS";

    package = lib.mkOption {
      type = lib.types.package;
      default =
        if cfg.enableRust && platform.isDarwin then packages.maeppchen-with-rust else packages.default;
      defaultText = lib.literalExpression "if enableRust then packages.maeppchen-with-rust else packages.default";
      description = "The Maeppchen package to install.";
    };

    openai = lib.mkOption {
      default = null;
      description = ''
        Chat Completions provider for AI outlines and file teasers.
        Leave unset to use the provider selected in the app.
      '';
      type = lib.types.nullOr (
        lib.types.submodule {
          options = {
            baseUrl = lib.mkOption {
              type = lib.types.strMatching "https?://.+";
              example = "https://api.openai.com/v1";
              description = "API base URL, without the `/chat/completions` suffix.";
            };
            model = lib.mkOption {
              type = lib.types.nonEmptyStr;
              default = "gpt-4.1-mini";
              description = "Model to request from this endpoint.";
            };
            apiKey = lib.mkOption {
              type = lib.types.str;
              default = "";
              description = ''
                Plaintext bearer token. This puts the key in the Nix store.
                Prefer `apiKeyFile` for secrets. An empty string sends no token
                unless `apiKeyFile` is set.
              '';
            };
            apiKeyFile = lib.mkOption {
              type = lib.types.nullOr (lib.types.strMatching "/.+");
              default = null;
              example = "/run/secrets/maeppchen";
              description = ''
                Absolute path to a file containing the bearer token, read at runtime.
                Use a string outside the Nix store. Mutually exclusive with `apiKey`.
              '';
            };
          };
        }
      );
    };
  };

  config = lib.mkIf cfg.enable {
    assertions = [
      {
        assertion = !cfg.enableRust || platform.isDarwin;
        message = "programs.maeppchen.enableRust requires the macOS sandbox.";
      }
      {
        assertion = cfg.openai == null || cfg.openai.apiKey == "" || cfg.openai.apiKeyFile == null;
        message = "Set only one of programs.maeppchen.openai.apiKey and apiKeyFile.";
      }
    ];
    home.packages = [ cfg.package ];
    home.file."${configDir}/${identifier}/summary.json" = lib.mkIf (cfg.openai != null) {
      text = builtins.toJSON cfg.openai;
    };
  };
}
