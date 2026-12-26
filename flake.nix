{
  description = "Kanaemi, a cross-platform Japanese input method";

  # Where CI pushes the packages it builds on main (.github/workflows/ci.yml).
  nixConfig = {
    extra-substituters = [ "https://kanaemi.cachix.org" ];
    extra-trusted-public-keys = [
      "kanaemi.cachix.org-1:TIkDbHQ6HmPzHQBXdOVhLSTff2LiCWJOJhKdIUWC238="
    ];
  };

  inputs = {
    nixpkgs.url = "https://channels.nixos.org/nixos-unstable/nixexprs.tar.xz";
    rust-overlay = {
      url = "git+https://github.com/oxalica/rust-overlay?shallow=1";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    crane.url = "github:ipetkov/crane";
    nix-github-release = {
      url = "github:lambdalisue/nix-github-release/v0.1.0";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
      crane,
      nix-github-release,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f system);
      pkgsFor =
        system:
        import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          inherit (pkgs) lib;
          inherit (pkgs.stdenv.hostPlatform) isDarwin;
          rust = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
          craneLib = (crane.mkLib pkgs).overrideToolchain (_: rust);
          # The tag this flake was fetched at, from VERSION; see
          # github:lambdalisue/nix-github-release.
          version = nix-github-release.lib.version { inherit self; };
          build = {
            pname = "kanaemi";
            # Cargo.toml's placeholder, so the dependency layer stays cached
            # across releases; the package itself is built as the version.
            version = "0.0.0";
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./apps
                ./crates
              ];
            };
            strictDeps = true;
            # The tests run in CI and with `just test`.
            doCheck = false;
          }
          // (
            if isDarwin then
              {
                cargoExtraArgs = "-p kanaemi-macos -p kanaemi-settings";
                buildInputs = [ pkgs.libiconv ];
              }
            else
              {
                cargoExtraArgs = "-p kanaemi-ibus -p kanaemi-fcitx5 -p kanaemi-settings";
                nativeBuildInputs = [ pkgs.pkg-config ];
                # What the Dioxus desktop renderer (wry) links against.
                buildInputs = [
                  pkgs.webkitgtk_4_1
                  pkgs.gtk3
                  pkgs.libsoup_3
                  pkgs.glib
                  pkgs.openssl
                  pkgs.xdotool
                  # What the Fcitx5 add-on's C++ layer builds against.
                  pkgs.fcitx5
                ];
              }
          );
          install =
            if isDarwin then
              {
                # What apps/macos/bundle.sh runs.
                nativeBuildInputs = [
                  pkgs.librsvg
                  pkgs.perl
                ];
                # iconutil and codesign come with macOS, outside the store; Nix
                # builds on macOS reach them, as they run without a sandbox by
                # default. The codesign in the store signs a binary but does not
                # seal a bundle.
                installPhaseCommand = ''
                  mkdir -p macos-tools
                  ln -s /usr/bin/codesign /usr/bin/iconutil macos-tools/
                  PATH=$PWD/macos-tools:$PATH bash apps/macos/bundle.sh target/release
                  mkdir -p $out/Applications
                  cp -R target/bundle.noindex/Kanaemi.app $out/Applications/
                '';
                # Stripping would break the bundle's signature.
                dontStrip = true;
                # Removing the references to the vendored sources rewrites the
                # binaries after the install and signs them alone, so the bundle
                # is sealed again.
                postFixup = ''
                  app=$out/Applications/Kanaemi.app
                  /usr/bin/codesign --force --sign - $app/Contents/Resources/KanaemiSettings.app
                  /usr/bin/codesign --force --sign - $app
                '';
              }
            else
              {
                nativeBuildInputs = build.nativeBuildInputs ++ [ pkgs.wrapGAppsHook3 ];
                installPhaseCommand = ''
                  lib=$out/lib/kanaemi
                  install -Dm755 target/release/kanaemi-ibus $lib/kanaemi-ibus
                  # The engine opens the settings app from beside itself.
                  install -Dm755 target/release/kanaemi-settings $lib/kanaemi-settings
                  install -Dm644 apps/macos/assets/logo/kanaemi-icon.svg $lib/kanaemi.svg
                  install -Dm644 apps/macos/assets/logo/kanaemi-icon.svg \
                    $out/share/icons/hicolor/scalable/apps/kanaemi.svg
                  # StartupWMClass is the program name GTK takes from argv[0],
                  # which the wrapper keeps; tao gives the window no app id.
                  mkdir -p $out/share/applications
                  cat > $out/share/applications/kanaemi-settings.desktop <<EOF
                  [Desktop Entry]
                  Type=Application
                  Name=Kanaemi Settings
                  Name[ja]=かなえみ設定
                  Exec=$lib/kanaemi-settings
                  Icon=kanaemi
                  Categories=Settings;
                  StartupWMClass=kanaemi-settings
                  EOF
                  # Where NixOS finds the engines given to i18n.inputMethod.ibus.engines.
                  mkdir -p $out/share/ibus/component
                  substitute apps/ibus/kanaemi.xml $out/share/ibus/component/kanaemi.xml \
                    --replace-fail @LIBDIR@ $lib --replace-fail @VERSION@ ${version}
                  install -Dm644 target/release/libkanaemi_fcitx5.so $lib/kanaemi-fcitx5.so
                  # Where NixOS finds the add-ons given to i18n.inputMethod.fcitx5.addons.
                  # The add-on opens the settings app from beside the file its link names.
                  mkdir -p $out/lib/fcitx5
                  ln -s $lib/kanaemi-fcitx5.so $out/lib/fcitx5/kanaemi.so
                  mkdir -p $out/share/fcitx5/addon $out/share/fcitx5/inputmethod
                  substitute apps/fcitx5/addon.conf $out/share/fcitx5/addon/kanaemi.conf \
                    --replace-fail @VERSION@ ${version}
                  substitute apps/fcitx5/inputmethod.conf $out/share/fcitx5/inputmethod/kanaemi.conf \
                    --replace-fail @LIBDIR@ $lib
                '';
                # The settings app is not in bin, where the hook looks.
                dontWrapGApps = true;
                postFixup = ''
                  wrapGApp $out/lib/kanaemi/kanaemi-settings
                '';
              };
          kanaemi = craneLib.buildPackage (
            build
            // install
            // {
              inherit version;
              # What crates/core/build.rs reports instead of `git describe`.
              KANAEMI_BUILD_VERSION = version;
              cargoArtifacts = craneLib.buildDepsOnly build;
              # The install above takes what it needs from target/release.
              doNotPostBuildInstallCargoBinaries = true;
            }
          );
        in
        {
          inherit kanaemi;
          default = kanaemi;
        }
      );

      devShells = forAllSystems (
        system:
        let
          pkgs = pkgsFor system;
          rust = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
        in
        {
          # Compile and link Apple silicon targets on Linux; execution and
          # platform packaging stay in the manual native workflow.
          cross = pkgs.mkShell {
            packages = [
              (rust.override { targets = [ "aarch64-apple-darwin" ]; })
              pkgs.cargo-zigbuild
              pkgs.just
              # What apps/macos/check-minimum-macos.sh runs.
              pkgs.llvm
              pkgs.perl
            ];
            # LSMinimumSystemVersion of the apps (apps/macos/assets/bundle).
            MACOSX_DEPLOYMENT_TARGET = "13.0";
            SDKROOT = pkgs.runCommand "macos-sdk-26.1" { } ''
              mkdir -p "$out"
              tar -xJf ${
                pkgs.fetchurl {
                  url = "https://github.com/joseluisq/macosx-sdks/releases/download/26.1/MacOSX26.1.sdk.tar.xz";
                  sha256 = "beee7212d265a6d2867d0236cc069314b38d5fb3486a6515734e76fa210c784c";
                }
              } --strip-components=1 -C "$out"
            '';
          };
          default = pkgs.mkShell {
            packages = [
              rust
              pkgs.just
            ]
            ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isDarwin [
              pkgs.libiconv
              # Renders the input source icon from the logo SVG (apps/macos/install.sh).
              pkgs.librsvg
            ]
            # What the Dioxus desktop renderer (wry) links against on Linux.
            ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
              pkgs.pkg-config
              pkgs.webkitgtk_4_1
              pkgs.gtk3
              pkgs.libsoup_3
              pkgs.glib
              pkgs.openssl
              pkgs.xdotool
              # What the Fcitx5 add-on's C++ layer builds against.
              pkgs.fcitx5
            ];
          };
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
