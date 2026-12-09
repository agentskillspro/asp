# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) (pre-1.0:
minor versions may break).

<!-- legacy: the compatibility notes below name the pre-rename CLI on purpose. -->

## [Unreleased]

### Changed

- **Renamed to AgentSkillsPro.** The binary is now `asp`; the crate and npm
  package are `agentskillspro` (npm platform packages `@agentskillspro/cli-*`),
  and the repository is `github.com/agentskillspro/cli`. Release archives are
  named `asp-<platform>`.
- Default API is `https://api.agentskillspro.com`; console links point at
  `console.agentskillspro.com`. The user agent is `asp/<version>`.
- Environment variables are `ASP_API_URL`, `ASP_API_KEY` and `ASP_CORE`.
- Config lives in `<config dir>/agentskillspro/config.toml`; install receipts
  are `.agentskillspro.json`; the cloud core kind is stored as
  `agentskillspro`. New machine keys from the API start with `aspk_`.
- "CSP Verified" is now "ASP Verified" in `asp search --help`.

### Compatibility

Nothing set up with a pre-rename `claudeskillspro` build needs redoing:

- `CSP_API_URL`, `CSP_API_KEY` and `CSP_CORE` are still read when the `ASP_*`
  variable is unset (`ASP_*` wins when both are set).
- A config in the old `claudeskillspro/` directory is still read. The first write
  moves it to `agentskillspro/` (mode `0600`), removes the old copy so no second
  credential lingers, and says so once on stderr.
- Profiles stored with kind `claude-skill-pro` still parse.
- `.claudeskillspro.json` receipts are still recognised by `list`, `install`,
  `upgrade`, `pin`, `unpin` and `uninstall`, and are replaced by
  `.agentskillspro.json` the next time the receipt is written.
- `cspk_` machine keys keep working alongside `aspk_`.

### Fixed

- A unit test no longer mutates the process-wide environment, which could race
  other tests running in parallel.

### Added

- Contributor docs: `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`,
  issue and pull request templates, and Dependabot configuration.
- The end-to-end harness can run without a kungfu checkout (those checks are
  skipped) and covers the back-compat paths above.
