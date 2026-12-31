{ lib, rustPlatform, sqlite }:

rustPlatform.buildRustPackage {
  pname = "tend";
  version = (lib.importTOML ./Cargo.toml).workspace.package.version;

  # Only the files the build needs, so target/ never lands in the store.
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./crates ];
  };
  cargoLock = {
    lockFile = ./Cargo.lock;
    # Git dependencies; bump a hash when Cargo.lock moves to a new commit of that crate.
    outputHashes = {
      "flowmap-0.1.0" = "sha256-B8NLbsk0De4JOXUukzisUzLBqODXMPrs4FxUvVekbeU=";
      "palette-0.1.0" = "sha256-iteWSdkUANybyW2zzNaSdl/VhajT8/ytewPYMU298wo=";
    };
  };

  # taskchampion (in jot) links its own cdylib against sqlite even with the bundled copy.
  buildInputs = [ sqlite ];

  # The dispatcher drives Taskwarrior through the host's own `task` (the one its taskrc and sync
  # settings belong to), so none is bundled; the NixOS module puts it on the service's PATH.
  # The tests run `task` in a sandbox and skip when it's missing.

  meta = {
    description = "Lists that become tasks, and the actions that prepare them";
    mainProgram = "tend";
    platforms = lib.platforms.linux;
  };
}
