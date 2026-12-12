# Releasing DarlingLucia

Set the same X.Y.Z in these four files.

- `apps/larp/src/version.rs` supplies the runtime CLI, help and overlay.
- `launcher-tauri/package.json` supplies the npm package version.
- `launcher-tauri/src-tauri/Cargo.toml` supplies the updater user agent.
- `launcher-tauri/src-tauri/tauri.conf.json` supplies the installed launcher version.

From `launcher-tauri/src-tauri`, run `cargo check` to refresh Cargo.lock and review its diff.
Include the generated lockfile in the bump. Run the workspace and launcher checks in CI,
including the launcher test that compares all four versions. Check the runtime with
`DarlingLucia.exe --version`.

After the reviewed commit lands on main, the release maintainer runs `git tag vX.Y.Z`
on that commit and `git push origin vX.Y.Z`. The tag triggers
`.github/workflows/release.yml` to build the runtime, bundle it with the Tauri
launcher in the Windows installer and publish the installer and `SHA256SUMS.txt`.
Verify the installer digest against that file.
