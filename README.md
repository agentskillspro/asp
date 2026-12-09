# asp — the AgentSkillsPro CLI

[![CI](https://github.com/agentskillspro/cli/actions/workflows/ci.yml/badge.svg)](https://github.com/agentskillspro/cli/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

`asp` is the command line for [AgentSkillsPro](https://agentskillspro.com), a
marketplace for Agent Skills (`SKILL.md` folders). It finds a skill, installs it
where Claude Code will actually load it, and buys it if it is paid. It also
scaffolds, checks and publishes your own skills, and talks to a self-hosted
[kungfu](https://github.com/agentskillspro/kungfu) server the same way it talks
to the public marketplace.

```bash
npx agentskillspro search "contract review"
npx agentskillspro install contract-review
```

It is a single static binary with no runtime dependencies. Status: pre-1.0, so
commands and output may still change between minor versions (see
[CHANGELOG.md](CHANGELOG.md)).

## Install

Pick one. Each gives you an `asp` command.

**Cargo** (any platform with a Rust toolchain, 1.82 or newer):

```bash
cargo install agentskillspro
```

**npm** (prebuilt binaries for linux-x64, linux-arm64, darwin-x64, darwin-arm64
and win32-x64):

```bash
npm install -g agentskillspro    # or run it once with: npx agentskillspro <command>
```

**GitHub Releases**: download the archive for your platform from
[Releases](https://github.com/agentskillspro/cli/releases), check it against the
`.sha256` file published beside it, and put `asp` on your `PATH`:

```bash
curl -LO https://github.com/agentskillspro/cli/releases/latest/download/asp-linux-x86_64.tar.gz
curl -LO https://github.com/agentskillspro/cli/releases/latest/download/asp-linux-x86_64.tar.gz.sha256
sha256sum -c asp-linux-x86_64.tar.gz.sha256      # macOS: shasum -a 256 -c ...
tar -xzf asp-linux-x86_64.tar.gz && sudo mv asp /usr/local/bin/
```

Archives: `asp-linux-x86_64.tar.gz`, `asp-linux-arm64.tar.gz`,
`asp-darwin-x86_64.tar.gz`, `asp-darwin-arm64.tar.gz`, `asp-windows-x86_64.zip`.

## Quickstart

```bash
asp search "meeting notes"            # browse; no account needed
asp show meeting-notes                # price, version, quality score
asp install meeting-notes             # into ~/.claude/skills/meeting-notes/
asp list                              # what is installed (and what is not ours)
asp upgrade --dry-run                 # what would change; `asp upgrade` to do it

asp login                             # needed for paid skills and publishing
asp buy credit-analyst                # opens a checkout; installs once it is paid

asp new "my skill"                    # scaffold your own
asp verify my-skill && asp scan my-skill
asp publish my-skill                  # list it on the marketplace
```

Browsing and installing free skills need no account at all.

## Commands

```
  authoring (no account, no network)
asp new <name>               scaffold a skill that will actually fire
asp verify [path]            structural check
asp scan [path]              security scan, runs locally
asp test [path] [--input]    what the model sees; runs it if you ask
asp package [path]           build the .tar.zst bundle
asp doctor                   where things are and whether they answer

  the catalogue
asp login                    sign in (browser, or a code on a headless box)
asp logout / whoami
asp search <query>           search
asp show <slug>              price, version, quality score
asp install <slug>           install into ~/.claude/skills/
asp list [--purchased]       what is installed, or what you have bought
asp uninstall <slug>         remove it
asp publish [path]           list it
asp buy <slug> [--crypto]    buy a paid skill (12% off in crypto)

  versions
asp pin <slug> / unpin       hold a skill where it is
asp upgrade [--dry-run]      bring things up to date, skipping pins
asp deps <slug>              packages, tools and skills it needs

  execution
asp run <skill> --input '{}' run it (needs a self-hosted core)

  backends
asp core list / add / use / remove
```

Every read command takes `--json`, so `asp` is usable from scripts.
`asp <command> --help` documents each one.

## Where skills go

`~/.claude/skills/<slug>/`, which is where Claude Code reads them from. If
`./.claude/skills` exists in the directory you are standing in, that wins, so a
skill installed inside a repo belongs to that repo. Override with `--dir` or
`CLAUDE_SKILLS_DIR`.

Two things `asp` will never do:

- **Overwrite a skill it did not install.** Every install leaves a
  `.agentskillspro.json` receipt beside the skill. A directory without one is
  your own work, and `install` and `uninstall` both refuse to touch it.
- **Leave a half-installed skill behind.** Bundles unpack to a staging directory
  and are moved into place atomically. An interrupted download leaves nothing,
  rather than a partial skill that Claude Code would load and act on.

`list` shows skills it did not install too, flagged, because Claude Code will
load those as well.

## Signing in

`asp login` uses a device-code flow, the same shape as `gh auth login`: it
prints a short code, you approve it in a browser wherever you have one, and the
CLI picks up a key. Nothing secret is typed into your shell, so nothing secret
ends up in your history or scrollback.

What you get is a normal API key (`aspk_...`), listed on the console's keys page
and revocable there like any other. `asp logout` forgets it locally; it does not
revoke it, so signing out on a laptop cannot break CI.

For CI, where there is no browser:

```bash
asp login --with-key aspk_...    # or set ASP_API_KEY and run `asp login`
```

## Configuration

`asp` keeps one file, `config.toml`, in an `agentskillspro` directory under
your platform's config directory, written with mode `0600`:

| Platform | Path |
|---|---|
| Linux | `$XDG_CONFIG_HOME/agentskillspro/config.toml` (usually `~/.config/...`) |
| macOS | `~/Library/Application Support/agentskillspro/config.toml` |
| Windows | `%APPDATA%\agentskillspro\config.toml` |

It holds your signed-in key and any cores you have added. Environment variables:

| Variable | Purpose |
|---|---|
| `ASP_API_URL` | API base for the cloud core. Defaults to `https://api.agentskillspro.com`. |
| `ASP_API_KEY` | Key for `asp login` to use instead of the browser flow (same as `--with-key`). |
| `ASP_CORE` | Which backend to use, same as `--core`. |
| `CLAUDE_SKILLS_DIR` | Where skills install. |

<!-- legacy: this section names the pre-rename CLI, env vars and paths on purpose. -->
### Upgrading from the `claudeskillspro` CLI

This tool used to be called `claudeskillspro`. Nothing you set up with it needs
redoing:

- The old `CSP_API_URL`, `CSP_API_KEY` and `CSP_CORE` variables are still read
  when the `ASP_*` one is unset.
- A config in the old `claudeskillspro/` directory is still read. The first
  time `asp` writes its config it moves the file to `agentskillspro/` and says
  so once on stderr.
- Skills installed by the old CLI (with a `.claudeskillspro.json` receipt) are
  still recognised by `list`, `upgrade`, `pin` and `uninstall`; the receipt is
  renamed the next time it is rewritten.
- Existing `cspk_` keys keep working alongside new `aspk_` ones.

## Cores: cloud or self-hosted

The thing `asp` talks to is a **core**, and there are two kinds:

- **cloud**: `api.agentskillspro.com`, the public marketplace. This is the
  default.
- **self-hosted**: a [kungfu](https://github.com/agentskillspro/kungfu) server
  (MIT, [kungfu.agentskillspro.com](https://kungfu.agentskillspro.com)), for
  organisations whose skills never leave their network. It adds sandboxed
  execution (`asp run`).

```bash
asp core add work https://kungfu.acme.internal --api-key ...
asp --core work search payroll
asp core use work        # make it the default
asp core use cloud       # and back
```

Same commands, same output. You can evaluate on the public marketplace and move
on-prem without relearning anything or rewriting a script.

They are not identical, and `asp` does not pretend otherwise: it asks each core
what it supports (`GET /v1/capabilities`) and says so plainly. `buy` against
your own server says there is no marketplace to buy from; `run` against the
cloud says to point at a kungfu server.

Credentials are stored per core, because the two authenticate differently: an
`aspk_` key for the marketplace, an `X-API-Key` for kungfu. A cloud key is never
sent to an internal host, and `core add` refuses a credential of the wrong type
for the server it just probed.

Installing from the marketplace unpacks a packaged bundle byte for byte.
Installing from a kungfu server fetches the files and **rebuilds SKILL.md**,
because the server parses frontmatter away and serves the instructions
separately. `name`, `description` and `version` come back; other frontmatter
keys are lost. If you need the file preserved exactly, publish it.

## Declaring dependencies

`asp deps` reports two different things, because the fix differs:

- **runtime**: `python:pandas`, `system:jq`. Found by reading the skill's
  scripts. These must already exist on the machine.
- **skills**: other skills to install, declared by you in the frontmatter.

Declare skill dependencies in the mapping form:

```yaml
dependencies:
  - name: contract-review
    version: "^1.0"
```

Bare strings (`- contract-review`) are read here too, but **a kungfu server
will refuse to load a skill that uses them**. Use the mapping form if the skill
will ever live on a self-hosted core.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | fine |
| 1 | something failed |
| 3 | the skill needs buying first (`asp buy <slug>`), or a purchase is still pending |
| 4 | `scan` found something critical |
| 5 | the skill ran and failed (as opposed to not running) |

3 is separate on purpose: for a marketplace client, "you have not bought this"
is a normal answer, and a script should be able to branch on it without parsing
prose.

## Related tools

| | |
|---|---|
| **asp** | this: the client for the marketplace and for self-hosted cores |
| [**kungfu**](https://github.com/agentskillspro/kungfu) | the self-hosted skills *server*: WASM sandbox, private registry, runs behind your firewall. Its security scanner is ported here so `asp scan` works offline |
| [**pruf**](https://pruf.agentskillspro.com) | the skill linter. `asp verify` does structural checks; `pruf` answers the harder question of whether a skill actually fires |

## Development

You need Rust 1.82 or newer. Everything below works from a plain clone of this
repository; nothing private is required.

```bash
cargo build                                   # target/debug/asp
cargo test                                    # unit tests, no network
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The npm launcher lives in `packages/npm/agentskillspro`:

```bash
cd packages/npm/agentskillspro && npm install && npm run build
```

See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

### End-to-end tests (optional, maintainers)

`tests/e2e/run.sh` drives the real binary against a local AgentSkillsPro API
(Postgres in Docker) and, if a checkout is present, a kungfu server. The API
source is not public, so this suite is for maintainers who have it; contributors
do not need it, and CI does not run it. The unit tests cover the CLI's own logic.

```bash
API_DIR=/path/to/api KUNGFU_DIR=/path/to/kungfu tests/e2e/run.sh
```

If `KUNGFU_DIR` (default `/tmp/kungfu-e2e`) does not exist, the kungfu checks
are skipped rather than failed. The script header documents
the other knobs (`PG_PORT`, `E2E_S3`, `KEEP`, `SKIP_BUILD`).

## Security

Please report vulnerabilities privately; see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © AgentSkillsPro
