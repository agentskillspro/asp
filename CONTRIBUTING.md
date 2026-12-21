# Contributing to asp

Thanks for helping. `asp` is deliberately small: a client you can read in one
sitting. Changes that keep it that way are the easiest to accept.

## Before you start

- **Bugs**: open an issue with the bug report template. The output of
  `asp doctor --json` (with anything private removed) saves a round trip.
- **Features**: open an issue first and describe the problem, not just the
  solution. A new dependency or a new command needs a good reason.
- **Security problems**: do not open an issue. Follow [SECURITY.md](SECURITY.md).

## Development setup

You need Rust 1.89 or newer (`rust-version` in `Cargo.toml`, the MSRV CI
tests). Everything works from a plain clone; no private repository or account
is needed.

```bash
git clone https://github.com/agentskillspro/asp
cd asp
cargo build --locked   # target/debug/asp
cargo test --locked
```

The npm launcher in `packages/npm/agentskillspro` needs Node 18 or newer (the
`engines` field; CI tests 18, 20, 22 and 24). Its lockfile is committed:

```bash
cd packages/npm/agentskillspro && npm ci && npm run build
```

## Before opening a pull request

Run what CI runs for the part you changed:

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

If you changed a shell script or a workflow:

```bash
shellcheck -x tests/e2e/*.sh scripts/*.sh
actionlint             # or: docker run --rm -v "$PWD:/repo" -w /repo rhysd/actionlint:1.7.12
```

If you changed the npm launcher, build it (above), then pack it with your
debug binary, install the tarballs into a scratch project and run it, exactly
as CI does (use your platform: `linux-x64`, `darwin-arm64`, `win32-x64`, ...):

```bash
cargo build --locked
scripts/npm-pack.sh npm-out linux-x64=target/debug/asp
```

### What CI checks

[`ci.yml`](.github/workflows/ci.yml) runs on every pull request and push to
`main`:

- **fmt and clippy** with the pinned release toolchain;
- **test**: `cargo test --locked` on Linux, macOS and Windows;
- **MSRV**: `cargo check --locked --all-targets` and `cargo test --locked` with
  exactly the `rust-version` from `Cargo.toml` (raise both together);
- **crate package**: `Cargo.toml` and the launcher's `package.json` and
  `package-lock.json` name the same version (`scripts/release-version.sh`),
  `cargo package --locked` builds, and the `.crate` holds only the Rust source
  and top-level docs;
- **shellcheck and actionlint**;
- **npm launcher**: the packing and smoke install above, on Node 18 to 24.

The release workflow runs this same suite on the release commit before it
publishes anything.

- Add a unit test for behaviour you change. Tests must not touch the network or
  mutate process-wide state such as environment variables; inject what you need
  (see `config::api_url_with` for the pattern).
- Keep commits focused, with messages that say *why*. We use
  [Conventional Commits](https://www.conventionalcommits.org/) prefixes
  (`feat:`, `fix:`, `docs:`, `test:`...).
- Add a line under **Unreleased** in [CHANGELOG.md](CHANGELOG.md) for anything a
  user would notice.
- Do not edit versions by hand; releases use `scripts/set-version.sh`.
- User-facing names: the product is **AgentSkillsPro**, the binary `asp`, the
  crate and npm package `agentskillspro`.

### End-to-end tests

`tests/e2e/run.sh` needs the AgentSkillsPro API source, which is not public. You
do not need to run it; a maintainer will if your change warrants it. If you have
a kungfu checkout you can point `KUNGFU_DIR` at it; otherwise those checks are
skipped.

## Releasing (maintainers)

```bash
scripts/set-version.sh 0.2.0     # Cargo.toml, Cargo.lock, package.json, package-lock.json
# move the Unreleased CHANGELOG entries under a dated 0.2.0 heading, then
# commit and merge to main; then tag the merged commit:
git tag -a v0.2.0 -m v0.2.0 && git push origin v0.2.0
```

The tag starts [`release.yml`](.github/workflows/release.yml). It refuses a tag
that is not `v<SemVer>` or does not match the versions in the repository, runs
CI on the tagged commit, builds every binary on a runner that executes it and
checks it reports the version, then creates the GitHub release (the version's
`CHANGELOG.md` section followed by GitHub's generated notes, archives, `.sha256`
files, build-provenance attestations) and publishes to crates.io and npm. The
release stops before anything is built if `CHANGELOG.md` has no `## [X.Y.Z]`
heading for the version. A version with a pre-release suffix (`v0.2.0-rc.1`)
gets a GitHub pre-release only. To retry a release, re-run its failed jobs, or dispatch the
workflow with the existing tag; versions already on crates.io or npm are
skipped. The `NPM_TOKEN` and `CARGO_REGISTRY_TOKEN` secrets belong in the
`release` environment.

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). By
participating you agree to uphold it.

## License

By contributing you agree that your contributions are licensed under the
[MIT License](LICENSE).

## Finding something to work on

Open work is on the [AgentSkillsPro roadmap board](https://github.com/orgs/agentskillspro/projects/1).
Issues labelled `good first issue` are small and self-contained, `help wanted`
marks work maintainers would welcome, and `agent-ready` issues name the files
involved and say when the work is done. Comment on an issue before you start so
nobody duplicates it.

New to the project? See the [call for contributors](https://github.com/agentskillspro/.github/discussions/3)
and the [Open Source Mentorship Programme](https://github.com/agentskillspro/.github/discussions/2).
Every PR gets a maintainer review, and contributors are credited in the release
notes.

## Security

Never report a security problem in a public issue, pull request or discussion. Open this repository's **Security** tab and choose **Report a vulnerability** ([direct link](https://github.com/agentskillspro/asp/security/advisories/new)). Only the maintainers can see the report. See [SECURITY.md](SECURITY.md) for scope.
