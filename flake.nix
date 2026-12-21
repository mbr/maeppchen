{
  description = "Offline GitHub pull request review with Maeppchen";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-26.05";
    # Keep Intel macOS support alongside the last nixpkgs release that has it.
    crane.url = "github:ipetkov/crane/v0.23.4";
  };

  outputs =
    {
      self,
      nixpkgs,
      crane,
      ...
    }:
    let
      inherit (nixpkgs) lib;
      eachSystem = lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
        "x86_64-darwin"
        "aarch64-darwin"
      ];
      project = eachSystem (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          inherit (pkgs.stdenv.hostPlatform) isLinux isDarwin;
          craneLib = crane.mkLib pkgs;
          config = lib.importJSON ./src-tauri/tauri.conf.json;
          linuxTools = lib.optionals isLinux [
            pkgs.git
            pkgs.gh
            pkgs.xdg-utils
          ];
          common = {
            src = ./src-tauri;
            strictDeps = true;
            cargoExtraArgs = "--locked --features tauri/custom-protocol";
            nativeBuildInputs = lib.optionals isLinux [ pkgs.pkg-config ];
            buildInputs = lib.optionals isLinux [
              pkgs.gtk3
              pkgs.webkitgtk_4_1
            ];
          };
          cargoArtifacts = craneLib.buildDepsOnly (
            common
            // {
              doCheck = false;
              buildPhaseCargoCommand = "cargoWithProfile build ${common.cargoExtraArgs}";
            }
          );
          infoPlist = pkgs.writeText "Info.plist" (
            lib.generators.toPlist { escape = true; } {
              CFBundleDisplayName = config.productName;
              CFBundleExecutable = "maeppchen";
              CFBundleIconFile = "maeppchen.icns";
              CFBundleIdentifier = config.identifier;
              CFBundleInfoDictionaryVersion = "6.0";
              CFBundleName = config.productName;
              CFBundlePackageType = "APPL";
              CFBundleShortVersionString = config.version;
              CFBundleVersion = config.version;
              NSHighResolutionCapable = true;
            }
          );
          desktop = pkgs.makeDesktopItem {
            name = "maeppchen";
            desktopName = config.productName;
            comment = "Review GitHub pull requests offline";
            exec = "maeppchen";
            icon = "maeppchen";
            startupWMClass = "Maeppchen";
            categories = [ "Development" ];
          };
          binary = craneLib.buildPackage (
            common
            // {
              inherit cargoArtifacts;
              nativeCheckInputs = [ pkgs.git ];
              # The integration tests serve mock GitHub responses on loopback.
              __darwinAllowLocalNetworking = isDarwin;
              postUnpack = ''
                cp -r ${./frontend} frontend
              '';
            }
          );
        in
        {
          # Keep the desktop hooks out of Cargo's `PKG_CONFIG_PATH` so that
          # the GTK crates built by `buildDepsOnly` can be reused.
          package = pkgs.stdenv.mkDerivation {
            inherit (binary) pname version;
            inherit (common) buildInputs;
            dontUnpack = true;
            nativeBuildInputs =
              lib.optionals isLinux [
                pkgs.wrapGAppsHook3
                pkgs.copyDesktopItems
                pkgs.imagemagick
              ]
              ++ lib.optionals isDarwin [ pkgs.rcodesign ];
            desktopItems = lib.optionals isLinux [ desktop ];
            installPhase = ''
              runHook preInstall
              install -Dm755 ${binary}/bin/maeppchen "$out/bin/maeppchen"
              runHook postInstall
            '';
            postInstall =
              if isDarwin then
                ''
                  app="$out/Applications/${config.productName}.app/Contents"
                  mkdir -p "$app/MacOS" "$app/Resources"
                  mv "$out/bin/maeppchen" "$app/MacOS/"
                  ln -s "$app/MacOS/maeppchen" "$out/bin/maeppchen"
                  cp ${infoPlist} "$app/Info.plist"
                  cp ${./src-tauri/icons/maeppchen.icns} "$app/Resources/maeppchen.icns"
                ''
              else
                ''
                  icons="$out/share/icons/hicolor/512x512/apps"
                  mkdir -p "$icons"
                  magick ${./src-tauri/icons/maeppchen.png} -resize 512x512 -strip "$icons/maeppchen.png"
                '';
            preFixup = lib.optionalString isLinux ''
              appendToVar gappsWrapperArgs --prefix PATH : ${lib.makeBinPath linuxTools}
            '';
            postFixup = lib.optionalString isDarwin ''
              rcodesign sign "$out/Applications/${config.productName}.app"
            '';
            meta = {
              mainProgram = "maeppchen";
              license = lib.licenses.mit;
            };
          };
          shell = pkgs.mkShell {
            inherit (common) buildInputs;
            nativeBuildInputs =
              common.nativeBuildInputs
              ++ linuxTools
              ++ (with pkgs; [
                cargo
                rustc
                rustfmt
                clippy
                nodejs
                nixfmt
              ]);
          };
        }
      );
    in
    {
      homeManagerModules.default = import ./home-manager.nix self;
      homeModules.default = self.homeManagerModules.default;
      packages = eachSystem (system: {
        default = project.${system}.package;
        maeppchen = project.${system}.package;
      });
      devShells = eachSystem (system: {
        default = project.${system}.shell;
      });
    };
}
