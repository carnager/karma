{
  lib,
  rustPlatform,
  buildNpmPackage,
  importNpmLock,
  nodejs,
  pkg-config,
  sqlite,
}:
let
  version = (lib.importTOML ../Cargo.toml).workspace.package.version;

  # The web UI, which karmad embeds when it compiles.
  web = buildNpmPackage {
    pname = "karma-web";
    inherit version nodejs;
    src = lib.fileset.toSource {
      root = ../web;
      fileset = lib.fileset.difference ../web (
        lib.fileset.unions [
          (lib.fileset.maybeMissing ../web/node_modules)
          (lib.fileset.maybeMissing ../web/dist)
        ]
      );
    };
    npmDeps = importNpmLock { npmRoot = ../web; };
    npmConfigHook = importNpmLock.npmConfigHook;
    installPhase = ''
      runHook preInstall
      cp -r dist $out
      runHook postInstall
    '';
  };
in
rustPlatform.buildRustPackage {
  pname = "karmad";
  inherit version;

  src = lib.fileset.toSource {
    root = ./..;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../clippy.toml
      ../crates
      ../contrib
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # libsqlite3-sys links the system's SQLite here instead of its bundled copy.
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [ sqlite ];

  preBuild = ''
    mkdir -p web
    cp -r ${web} web/dist
  '';

  cargoBuildFlags = [
    "-p"
    "karmad"
  ];
  cargoTestFlags = [ "--workspace" ];

  postInstall = ''
    install -Dm644 crates/karma-config/config.example.toml $out/share/doc/karma/config.example.toml
    install -Dm644 contrib/karmad.service $out/lib/systemd/user/karmad.service
    substituteInPlace $out/lib/systemd/user/karmad.service \
      --replace-fail '%h/.cargo/bin/karmad' "$out/bin/karmad"
  '';

  passthru = { inherit web; };

  meta = {
    description = "Soulseek client: a daemon with an HTTP/WebSocket API and a web UI";
    homepage = "https://github.com/carnager/karma";
    license = lib.licenses.gpl3Plus;
    mainProgram = "karmad";
    platforms = lib.platforms.linux;
  };
}
