# Releasing HRLink

Releases are built by GitHub Actions. Pushing a version tag is the only release
action a human performs; if the workflow is green, the release and its assets exist -
if any step fails, nothing is published.

## The pipeline

`.github/workflows/release.yml` runs on a push of a tag matching `v*` and, in one job:

1. refuses anything where the tag is not `v` + the `Cargo.toml` package version;
2. runs `cargo fmt --check`, `cargo clippy --all-targets`, `cargo test` on the tagged
   commit (this run is the public validity proof);
3. builds `cargo build --release --features portable`;
4. packages `hrlink.exe` as `HRLink-v<version>-win-x64.zip` and writes
   `HRLink-v<version>-win-x64.zip.sha512` (`sha512sum`-style text);
5. creates the GitHub release (or updates the existing one) with those two assets and
   the description from `release-notes/<tag>.md`, committed on the tagged commit.
   Without that file the release simply has no description.

There is no CI workflow on branch pushes and no manual/dispatch release run: local
gates (`cargo test`, `cargo clippy --all-targets`, `cargo fmt --check`) cover daily
work, the tag run covers the release.

## Making a release (gitflow)

1. From `dev`, at feature freeze: `git checkout -b release/0.3.x`.
2. Make sure `Cargo.toml` version equals the intended tag minus `v`.
3. Commit the release notes: `release-notes/v0.3.0.md` on the release branch - this
   text becomes the GitHub release description.
4. Annotated tag on the release-branch tip:
   `git tag -a v0.3.0 -m "HRLink v0.3.0: <one line>"`.
5. `release/0.3.x` into `main` with `--no-ff`, then `main` back into `dev`.
6. Push everything (owner-only per repo policy):
   `git push origin dev main release/0.3.x v0.3.0`.
7. Watch Actions -> the Release run -> the `v0.3.0` release with the zip, the checksum
   and the notes.

## When a tag run fails

- **Code failure** (a gate or the build is red): fix on `release/0.3.x`, push the
  branch, then move the tag and push it again - the run is bound to the tag, so the
  tag must point at the fixed commit:

  ```
  git tag -f -a v0.3.0 release/0.3.x
  git push -f origin v0.3.0
  ```

  The re-run replaces the release assets (`--clobber`). If `v0.3.0` was already
  announced or downloaded, do not move the tag - release `v0.3.1` instead.
- **Infrastructure failure** (runner/network/timeout): Actions -> the failed run ->
  "Re-run failed jobs". No tag move, no code change.

## Checking an asset

```powershell
Get-FileHash -Algorithm SHA512 .\HRLink-v0.3.0-win-x64.zip
```

The hex string must match `HRLink-v0.3.0-win-x64.zip.sha512` from the release.

## Breaking changes pending announcement

Record each here, then fold it into the next `release-notes/<tag>.md` at release time:

- **Strict configuration value types**: scalar values are now type-checked — boolean keys
  accept only TOML booleans (`true`/`false`), integer keys only integers, string keys only
  quoted strings. A config carrying a coerced value (`enabled = "yes"`, `max_bpm = "188"`,
  `saved_name = 123`) no longer loads: the app logs a warning naming the offending key and
  the file position, starts on its built-in defaults, and rewrites the file in the strict
  shape (skipped with `-n/--no_save`). Well-typed configs load exactly as before.
