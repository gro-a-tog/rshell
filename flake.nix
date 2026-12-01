{
  description = "rshell GPUI development environment";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  outputs =
    { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      runtimeLibraryPaths =
        pkgs:
        with pkgs;
        map lib.getLib [
          fontconfig
          freetype
          libdrm
          libgcc
          libx11
          libxcb
          libxkbcommon
          mesa
          openssl
          vulkan-loader
          wayland
        ];
      intelVulkanManifest = pkgs: "${pkgs.mesa}/share/vulkan/icd.d/intel_icd.x86_64.json";
      emojiFont = pkgs: "${pkgs.noto-fonts-color-emoji}/share/fonts/noto/NotoColorEmoji.ttf";
      cargoPackage = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package;
    in
    {
      packages = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
        in
        {
          default = pkgs.rustPlatform.buildRustPackage {
            pname = "rshell";
            version = cargoPackage.version;
            src = pkgs.lib.cleanSourceWith {
              src = ./.;
              filter =
                path: type:
                let
                  name = pkgs.lib.baseNameOf (toString path);
                in
                !(type == "directory" && (name == "target" || name == ".direnv" || name == "result"));
            };
            strictDeps = true;
            cargoLock.lockFile = ./Cargo.lock;
            # GPUI UI tests inspect bounds recorded only with debug assertions.
            checkType = "debug";
            preCheck = ''
              export LD_LIBRARY_PATH="${pkgs.lib.makeLibraryPath (runtimeLibraryPaths pkgs)}"
            '';
            nativeBuildInputs = with pkgs; [
              autoPatchelfHook
              cargo
              rustc
              clang
              cmake
              gnumake
              makeWrapper
              pkg-config
            ];
            buildInputs = with pkgs; [
              fontconfig
              freetype
              libdrm
              libgcc
              libx11
              libxcb
              libxkbcommon
              openssl
              vulkan-loader
              wayland
            ];
            runtimeDependencies = runtimeLibraryPaths pkgs;
            postInstall = ''
              wrapProgram $out/bin/rshell \
                --prefix PATH : ${pkgs.lib.makeBinPath [ pkgs.curl pkgs.ddcutil pkgs.fontconfig.bin pkgs.glib.bin ]} \
                --set-default RSHELL_EMOJI_FONT "${emojiFont pkgs}" \
                --set VK_DRIVER_FILES "${intelVulkanManifest pkgs}"
            '';
            meta = {
              description = "A personal GPUI desktop shell for Hyprland";
              mainProgram = "rshell";
              platforms = systems;
            };
          };
        }
      );

      overlays.default = final: _prev: {
        rshell = self.packages.${final.stdenv.hostPlatform.system}.default;
      };

      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/rshell";
          meta = {
            description = "A personal GPUI desktop shell for Hyprland";
            platforms = systems;
          };
        };
      });

      checks = forAllSystems (system: {
        default = self.packages.${system}.default;
      });

      devShells = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
        in
        {
          default = pkgs.mkShell {
            strictDeps = true;
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer
              clang
              cmake
              gnumake
              git
              pkg-config
              vulkan-tools
              vulkan-headers
            ];
            buildInputs = with pkgs; [
              fontconfig
              freetype
              libdrm
              libgcc
              libx11
              libxcb
              libxkbcommon
              openssl
              vulkan-loader
              wayland
            ];
            RSHELL_EMOJI_FONT = emojiFont pkgs;
            RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath (runtimeLibraryPaths pkgs);
            VK_DRIVER_FILES = intelVulkanManifest pkgs;
            RUST_BACKTRACE = "1";
          };
          model-check = pkgs.mkShell {
            packages = with pkgs; [
              jre_headless
              tlaplus
            ];
            TLA2TOOLS_JAR = "${pkgs.tlaplus}/share/java/tla2tools.jar";
          };
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-tree);
    };
}
