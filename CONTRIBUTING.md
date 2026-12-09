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

You need Rust 1.82 or newer (the MSRV in `Cargo.toml`). Everything works from a
plain clone; no private repository or account is needed.

```bash
git clone https://github.com/agentskillspro/asp
cd cli
cargo build            # target/debug/asp
cargo test
```

The npm launcher in `packages/npm/agentskillspro` needs Node 18 or newer:

```bash
cd packages/npm/agentskillspro && npm install && npm run build
```

## Before opening a pull request

CI runs these, so run them first:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

- Add a unit test for behaviour you change. Tests must not touch the network or
  mutate process-wide state such as environment variables; inject what you need
  (see `config::api_url_with` for the pattern).
- Keep commits focused, with messages that say *why*. We use
  [Conventional Commits](https://www.conventionalcommits.org/) prefixes
  (`feat:`, `fix:`, `docs:`, `test:`...).
- Add a line under **Unreleased** in [CHANGELOG.md](CHANGELOG.md) for anything a
  user would notice.
- User-facing names: the product is **AgentSkillsPro**, the binary `asp`, the
  crate and npm package `agentskillspro`.

### End-to-end tests

`tests/e2e/run.sh` needs the AgentSkillsPro API source, which is not public. You
do not need to run it; a maintainer will if your change warrants it. If you have
a kungfu checkout you can point `KUNGFU_DIR` at it; otherwise those checks are
skipped.

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). By
participating you agree to uphold it.

## License

By contributing you agree that your contributions are licensed under the
[MIT License](LICENSE).
