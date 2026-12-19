# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) (pre-1.0:
minor versions may break).

## [Unreleased]

The first public release, 0.1.0. Nothing has been published to npm, crates.io
or GitHub Releases before it.

### Added

- Select local skill directories with `--agent`, `ASP_AGENT` or `agent` in
  config.toml. `asp doctor` reports installs per agent.

- `asp`, the AgentSkillsPro CLI: `search`, `show`, `install`, `list`,
  `uninstall`, `upgrade`, `pin`/`unpin`, `deps`, `buy`, `login`/`logout`/
  `whoami`, `new`, `verify`, `scan`, `package`, `test`, `publish`, `run`,
  `doctor` and `core`, against the public marketplace or a self-hosted kungfu
  server. Read commands take `--json`.
- Bundle trust: marketplace installs require a SHA-256 and, when the core
  publishes signing keys, a valid Ed25519 signature (`asp-bundle-v1`). There is
  no override. Receipts record the signing key.
- `asp package --list` shows exactly which files would be published;
  `asp publish --resume` finishes a publish whose upload failed (exit code 6);
  `asp install --switch-source` replaces a same-named skill from another core.
- `ASP_CONFIG_DIR` overrides the config location.
- Versioned publishing. `asp publish` names the version on both bundle calls
  (SKILL.md's `version:`, else the listing's current one), so a published
  version is never replaced. Publishing to a listing you already own publishes a
  new version, which becomes current; re-publishing a version, or publishing
  one older than the current, is refused with what to do (exit 1), as is a slug
  another workspace owns. SKILL.md's `version:` must be SemVer to publish to
  the marketplace. `publish --resume` of a version already published with the
  same bytes is a no-op.
- `asp install <slug>@<version>` installs an earlier published release,
  verified against the digest and signature it was published with, and pins it
  so `upgrade` leaves it alone. Refused on kungfu cores, which keep no releases.
- `asp upgrade` moves unpinned installs to their core's current version by
  SemVer precedence and never backwards; versions that are not SemVer upgrade
  on any change.
- A public integration test suite that drives the real binary against an
  in-process mock core (hostile bundles, redirects, signatures, publish
  contents, exit codes), and README screenshots generated from real runs by
  `scripts/screenshots.sh`.

### Security

- Bundles may contain only regular files and directories. Every path, from a
  tar entry or a kungfu file list, is validated the same way on every platform,
  and the receipt filename is reserved. Downloads and unpacking are size- and
  entry-limited.
- Slugs are validated before any filesystem or network use; replacing or
  removing a skill needs a matching receipt. Installs stage privately, keep the
  old version until the new one is in place, and lock per skill.
- `publish`, `package` and `scan` share one file list that never includes
  dotfiles (`.env`, `.git`, ...), build output or bundle archives, and refuses
  symlinks.
- Cores and bundle URLs must be https (loopback excepted); redirects from a
  core are never followed; credentials are bound to the origin that issued them;
  signed URLs never appear in error messages.
- The config is written atomically, `0600` in a `0700` directory, and a
  symlinked config is refused.

### Packaging

- Linux binaries are fully static (musl) for x86_64 and arm64 and run on
  Alpine; the Windows binary links its C runtime statically. Release archives
  unpack to `asp-<platform>/` with `LICENSE` and `README.md`, and carry build
  provenance attestations; npm packages are published with provenance.
- Minimum supported Rust is 1.89. The npm launcher needs Node 18 or newer and
  says clearly when there is no prebuilt binary for a platform.
- Binary `asp`; crate and npm package `agentskillspro` (platform packages
  `@agentskillspro/asp-<os>-<arch>`); repository `github.com/agentskillspro/asp`.
