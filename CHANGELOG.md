# Changelog

All notable changes to this project are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) (pre-1.0:
minor versions may break).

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
  `agentskillspro`. Machine keys start with `aspk_`.

This is a straight rename with no compatibility layer: sign in again with
`asp login`, set the `ASP_*` variables, and reinstall skills installed by an
earlier build.

### Fixed

- A unit test no longer mutates the process-wide environment, which could race
  other tests running in parallel.

### Added

- Contributor docs: `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`,
  issue and pull request templates, and Dependabot configuration.
- The end-to-end harness can run without a kungfu checkout (those checks are
  skipped).
