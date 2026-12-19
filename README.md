# asp: the AgentSkillsPro CLI

[![CI](https://github.com/agentskillspro/asp/actions/workflows/ci.yml/badge.svg)](https://github.com/agentskillspro/asp/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

`asp` is the command line for [AgentSkillsPro](https://agentskillspro.com), a
marketplace for Agent Skills (`SKILL.md` folders). It finds a skill, installs it
where Claude Code will actually load it, checks it is the bundle the publisher
signed, and buys it if it is paid. It also scaffolds, checks, security-scans and
publishes your own skills, and talks to a self-hosted
[kungfu](https://github.com/agentskillspro/kungfu) server the same way it talks
to the public marketplace.

```bash
npx agentskillspro search "release notes"
npx agentskillspro install release-notes
```

One static binary with no runtime dependencies. Status: pre-1.0, so commands and
output may still change between minor versions (see [CHANGELOG.md](CHANGELOG.md)).

## A real session

Every image below is the actual output of the command it shows. They come from
`scripts/screenshots.sh`, which runs `asp` against a local AgentSkillsPro stack
and records the terminal. Nothing is drawn by hand.

**Find a skill, read it, install it.** Installs verify the bundle's SHA-256 and
the publisher's signature before anything lands in `~/.claude/skills`.

![asp search note](docs/screenshots/search.svg)

![asp show release-notes](docs/screenshots/show.svg)

![asp install release-notes](docs/screenshots/install.svg)

![asp list](docs/screenshots/list.svg)

**Sign in from the terminal.** A device code, approved in any browser. No
secret is typed into your shell.

![asp login](docs/screenshots/login.svg)

**Write, check and publish your own.**

![asp new release-notes](docs/screenshots/new.svg)

![asp verify ./release-notes](docs/screenshots/verify.svg)

![asp scan ./release-notes](docs/screenshots/scan.svg)

![asp publish ./release-notes](docs/screenshots/publish.svg)

## Install

> **Not published yet.** No release has been cut, so the npm, Cargo and GitHub
> Releases commands below (and `npx agentskillspro` above) will work once 0.1.0
> ships ([#15](https://github.com/agentskillspro/asp/issues/15)). Until then,
> build from source: `cargo install --locked --git https://github.com/agentskillspro/asp`
> (Rust 1.89 or newer), or `brew install agentskillspro/tap/asp`.

Pick one. Each gives you an `asp` command.

**npm** (Node 18 or newer). Prebuilt binaries for linux-x64 and linux-arm64
(static, so glibc and musl/Alpine both work), darwin-x64, darwin-arm64 and
win32-x64:

```bash
npm install -g agentskillspro    # or once, without installing: npx agentskillspro <command>
```

**Cargo** (any platform, Rust 1.89 or newer):

```bash
cargo install agentskillspro
```

**GitHub Releases**: download the archive for your platform from
[Releases](https://github.com/agentskillspro/asp/releases), check it, and put
`asp` on your `PATH`:

```bash
curl -LO https://github.com/agentskillspro/asp/releases/latest/download/asp-linux-x86_64.tar.gz
curl -LO https://github.com/agentskillspro/asp/releases/latest/download/asp-linux-x86_64.tar.gz.sha256
sha256sum -c asp-linux-x86_64.tar.gz.sha256        # macOS: shasum -a 256 -c ...
gh attestation verify asp-linux-x86_64.tar.gz --repo agentskillspro/asp   # optional: build provenance
tar -xzf asp-linux-x86_64.tar.gz && sudo mv asp-linux-x86_64/asp /usr/local/bin/
```

Archives: `asp-linux-x86_64.tar.gz`, `asp-linux-arm64.tar.gz`,
`asp-darwin-x86_64.tar.gz`, `asp-darwin-arm64.tar.gz` and
`asp-windows-x86_64.zip`. Each unpacks to `asp-<platform>/` with the binary,
`LICENSE` and this README. Other platforms (Windows on ARM, for example) can use
`cargo install`.

## Quickstart

```bash
asp search "release notes"         # browse; no account needed
asp show release-notes             # version, price, quality score, description
asp install release-notes          # verified, then into ~/.claude/skills/release-notes/
asp install release-notes@1.0.0    # an earlier release, pinned there
asp list                           # what is installed, where from, and what is not ours
asp upgrade --dry-run              # what would change; `asp upgrade` to do it

asp login                          # needed for paid skills and for publishing
asp buy credit-analyst             # prints a checkout link; install once it is paid
```

Publishing your own:

```bash
asp new release-notes              # scaffold ./release-notes/SKILL.md
$EDITOR release-notes/SKILL.md     # write the description and the steps (required:
                                   #   publish refuses the scaffold's placeholder)
asp verify ./release-notes         # structure and frontmatter
asp scan ./release-notes           # security scan, offline
asp package ./release-notes --list # exactly which files would be published
asp publish ./release-notes        # list it on the marketplace

# later: bump `version:` in SKILL.md (say 1.0.0 -> 1.1.0), then
asp publish ./release-notes        # publishes 1.1.0; 1.0.0 stays installable
```

Browsing and installing free skills need no account at all.

## Commands

```
  authoring (offline)
asp new <name>                     scaffold a skill
asp verify [path]                  structural and frontmatter check
asp scan [path]                    security scan of exactly what would be packaged
asp package [path] [--list]        build the .tar.zst bundle, or list its contents
asp test [path] [--input JSON]     what the model sees; with --input, run the
                                   core's published copy (needs a kungfu core)

  the catalogue
asp login / logout / whoami        sign in (device code, or --with-key for CI)
asp search <query>                 search
asp show <slug>                    version, price, quality, description
asp install <slug>[@<version>]     verify and install into the selected skills directory,
                                   with @<version>, that release, pinned
asp list [--purchased]             what is installed, or what you have bought
asp uninstall <slug>               remove a skill asp installed
asp publish [path] [--resume]      list it, or publish a new version of your listing;
                                   --resume finishes an interrupted upload
asp buy <slug> [--crypto]          buy a paid skill (12% off in crypto)

  versions
asp pin <slug> / unpin <slug>      hold a skill at its installed version
asp upgrade [--dry-run]            move skills to their newest version, skipping pins
asp deps <slug>                    packages, tools and skills it needs

  execution and backends
asp run <slug> --input '{}'        run it (needs a self-hosted kungfu core)
asp core list / add / use / remove
asp doctor                         where things are, and whether the core answers
```

Read commands take `--json`, so `asp` is usable from scripts.
`asp <command> --help` documents each one.

## Where skills go

Use `asp install release-notes --agent codex` to target Codex. To use the
same directory for later commands such as `asp list` and `asp upgrade`,
set `ASP_AGENT=codex` or add `agent = "codex"` at the top of `config.toml`.

`--agent` overrides `ASP_AGENT`, then the config default (Claude if unset).
An existing project directory wins over the user directory. An explicit
`--dir` overrides everything, followed by `CLAUDE_SKILLS_DIR` for any agent.

| Agent | Project | User |
| --- | --- | --- |
| `claude` | `.claude/skills` | `~/.claude/skills` |
| `codex` | `.agents/skills` | `~/.agents/skills` |
| `opencode` | `.opencode/skills` | `~/.config/opencode/skills` |
| `gemini` | `.gemini/skills` | `~/.gemini/skills` |
| `cursor` | `.cursor/skills` | `~/.cursor/skills` |

Run `asp doctor` to see which directories exist and how many skills have
a matching asp receipt in each. Other agents may also read `.agents/skills`.

Every install leaves a `.agentskillspro.json` receipt beside the skill, recording
the version, the core and server it came from, and the key that signed it. `asp`
relies on it:

- **It never touches a skill it did not install.** A directory without a
  matching receipt is your own work; `install`, `uninstall` and `upgrade` refuse
  to replace or delete it.
- **It never leaves a half-installed skill.** Bundles unpack into a private
  staging directory. The old version is kept until the new one is in place, and
  restored if anything fails. Concurrent installs of the same skill wait for
  each other.
- **It does not quietly switch sources.** Installing a skill of the same name
  from a different core needs `--switch-source`.

`list` also shows skills it did not install, flagged, because Claude Code loads
those too.

## Versions

Every bundle on the marketplace is a numbered release. `asp publish` publishes
the `version:` in SKILL.md, which must be SemVer (`1.2.0`; a leading `v` is
dropped). With no `version:`, it publishes the listing's current version, by
number all the same.

- **A new release** is a bump and a publish: change `version: 1.0.0` to
  `1.1.0` and run `asp publish` again. Publishing to a listing your workspace
  already owns adds a version to it, and the new version becomes current.
  Price and visibility are set when the listing is created; `--price-cents` and
  `--private` do not change an existing listing.
- **A published version is never replaced.** Publishing 1.1.0 again is refused
  (``"`release-notes` 1.1.0 is already published; bump `version` in SKILL.md"``),
  so everyone who installs 1.1.0 gets the same bytes, verified against the same
  digest and signature.
- **Releases only move forward.** A version older than the current one is
  refused (`1.0.5 is older than the published 1.1.0`), so `upgrade` never offers
  anyone a downgrade.
- **Earlier releases stay installable.** `asp install release-notes@1.0.0`
  fetches 1.0.0 with the digest and signature it was published with, verified
  exactly like a current install, and **pins** it there: `asp upgrade` skips it
  until `asp unpin release-notes`. A version that was never published is an
  error, not a fallback to the current one. kungfu servers keep no releases, so
  `@<version>` is refused there.
- **`asp upgrade`** asks each skill's core for its current version and moves
  every unpinned install that is behind to it, comparing by SemVer precedence
  (an install newer than the core's current version is reported and left
  alone). `asp show <slug>` shows the current version.

A publish that fails after its upload began can always be retried:
`asp publish <path> --resume` uploads to the listing you already own, and if the
version turns out to be published already with exactly these bytes (the
confirmation was lost on the way back), it says so and exits 0.

## Trust and safety

What `asp` checks before a skill reaches Claude Code:

- **Integrity and origin.** A marketplace download must come with a SHA-256,
  and the bytes must match it. When the core publishes signing keys
  (`/.well-known/asp-pubkey.json`), the bundle must carry a valid Ed25519
  signature from one of them, or the install is refused. There is no override.
  If a core publishes no keys, `asp` installs and says plainly that the bundle
  is unsigned.
- **Safe unpacking.** Bundles may contain only regular files and directories:
  no symlinks, hard links or devices. Every path is validated identically on
  every platform (no `..`, absolute paths, `\` or drive letters). Downloads are
  capped at 64 MiB, and unpacking at 256 MiB, 10,000 files and 64 MiB per file.
- **Transport.** Cores and bundle URLs must be `https://` (only `localhost`,
  `127.0.0.0/8` and `::1` may use plain http). `asp` never follows a redirect
  from a core, and never sends a credential to a different origin.
- **Publishing.** `asp publish`, `package` and `scan` work on one file list:
  dotfiles and dot-directories (`.env`, `.git`, ...), `target/`, `node_modules/`,
  `dist/`, `__pycache__/` and bundle archives are never included, and a symlink
  is an error rather than something to follow. `asp package --list` shows
  exactly what would be uploaded. Limits: 1,000 files, 50 MiB unpacked and
  10 MiB packed.
- **The scan** (`asp scan`) flags dangerous patterns, prompt injection and
  hidden characters in every text file it would publish, and reports binaries it
  could not inspect. A scan that could not read everything says `Incomplete`,
  not `Clean`.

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

`asp` keeps one file, `config.toml`, in an `agentskillspro` directory under your
platform's config directory:

| Platform | Path |
|---|---|
| Linux | `$XDG_CONFIG_HOME/agentskillspro/config.toml` (usually `~/.config/...`) |
| macOS | `~/Library/Application Support/agentskillspro/config.toml` |
| Windows | `%APPDATA%\agentskillspro\config.toml` |

On Unix the file is `0600` and its directory `0700`; looser permissions are
tightened, a symlinked config is refused, and every write is atomic. It holds
your cores and, for each one, the credential that core issued. A credential is
bound to the server it came from: if a core's URL changes, `asp` stops sending
its credential and asks you to sign in again.

| Variable | Purpose |
|---|---|
| `ASP_API_URL` | API base for the cloud core. Defaults to `https://api.agentskillspro.com`. |
| `ASP_API_KEY` | Key for `asp login` to use instead of the browser flow (same as `--with-key`). |
| `ASP_CORE` | Which backend to use, same as `--core`. |
| `ASP_CONFIG_DIR` | Use this directory for `config.toml` instead of the platform default. |
| `ASP_AGENT` | Default agent for local skills. |
| `CLAUDE_SKILLS_DIR` | Override the skills directory for all agents. |

## Cores: cloud or self-hosted

The thing `asp` talks to is a **core**, and there are two kinds:

- **cloud**: `api.agentskillspro.com`, the public marketplace. This is the
  default.
- **self-hosted**: a [kungfu](https://github.com/agentskillspro/kungfu) server
  (MIT, [kungfu.agentskillspro.com](https://kungfu.agentskillspro.com)), for
  organisations whose skills never leave their network. It adds sandboxed
  execution (`asp run`).

```bash
asp core add work https://kungfu.example.com --api-key ...
asp --core work search payroll
asp core use work        # make it the default
asp core use cloud       # and back
```

Same commands, same output. They are not identical, and `asp` does not pretend
otherwise: it asks each core what it supports (`GET /v1/capabilities`) and says
so plainly. `buy` against your own server says there is no marketplace to buy
from; `run` against the cloud says to point at a kungfu server;
`search --verified` and `--vertical` are refused on kungfu rather than silently
ignored.

Credentials are stored per core, because the two authenticate differently: an
`aspk_` key for the marketplace, an `X-API-Key` for kungfu. Each is sent only to
the server that issued it.

Installing from the marketplace unpacks the signed bundle byte for byte.
Installing from a kungfu server fetches the files and **rebuilds `SKILL.md`**,
because the server serves the frontmatter and the instructions separately:
`name`, `description` and `version` come back, other frontmatter keys are lost.
A file the server lists but will not serve fails the install rather than
leaving a partial skill. If you need the file preserved exactly, publish it.

## Declaring dependencies

`asp deps` reports two different things, because the fix differs:

- **runtime**: `python:pandas`, `system:jq`. Found by reading the skill's
  scripts. These must already exist on the machine.
- **skills**: other skills to install, declared by you in the frontmatter. `asp
  deps` prints one `asp install` command for each one that is missing.

Declare skill dependencies in the mapping form:

```yaml
dependencies:
  - name: contract-review
    version: "^1.0"
```

## Exit codes

| Code | Meaning |
|---|---|
| 0 | fine |
| 1 | something failed (including an `upgrade` where anything failed, an unhealthy `doctor`, an incomplete `scan`, or a `publish` of a version that is already published or older than the current one) |
| 2 | usage error: bad arguments, an invalid slug or `@<version>`, conflicting flags |
| 3 | not allowed yet: the skill needs buying (`asp buy <slug>`), a purchase is still pending, or you need to sign in |
| 4 | `scan` found something critical |
| 5 | the skill ran and failed (as opposed to not running) |
| 6 | `publish` created the listing (or was `--resume`d) but the bundle did not land; finish with `asp publish <path> --resume`. A new version of an existing listing that did not land exits 1: publish again |

3 is separate on purpose: for a marketplace client, "you have not bought this"
is a normal answer, and a script should be able to branch on it without parsing
prose.

## Related tools

| | |
|---|---|
| **asp** | this: the client for the marketplace and for self-hosted cores |
| [**kungfu**](https://github.com/agentskillspro/kungfu) | the self-hosted skills *server*: WASM sandbox, private registry, runs behind your firewall. Its security scanner is ported here so `asp scan` works offline |
| [**pruf**](https://github.com/agentskillspro/pruf) | the skill linter. `asp verify` does structural checks; `pruf` answers the harder question of whether a skill actually fires |
| [**serum**](https://github.com/agentskillspro/serum) | behavioural testing for the model behind the skill |

## Development

You need Rust 1.89 or newer. Everything below works from a plain clone of this
repository; nothing private is required.

```bash
cargo build                                   # target/debug/asp
cargo test                                    # unit tests + integration tests against a mock core
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

The integration tests (`tests/*.rs`) drive the real binary against an
in-process mock core, so hostile bundles, redirects, signatures and publish
contents are all tested without a network.

The npm launcher lives in `packages/npm/agentskillspro`:

```bash
cd packages/npm/agentskillspro && npm ci && npm run build
```

See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request.

### Maintainers: end-to-end tests and screenshots

`tests/e2e/run.sh` drives the real binary against a local AgentSkillsPro API
(Postgres and MinIO in Docker, bundle signing on) and, if a checkout is present,
a kungfu server. `scripts/screenshots.sh` uses the same stack to regenerate the
images in this README. The API source is not public, so both are for
maintainers who have it; contributors do not need them, and CI does not run
them.

```bash
API_DIR=/path/to/api KUNGFU_DIR=/path/to/kungfu tests/e2e/run.sh
API_DIR=/path/to/api scripts/screenshots.sh
```

The script headers document the other knobs (`PG_PORT`, `E2E_S3`, `E2E_SIGN`,
`KEEP`, `SKIP_BUILD`).

## Security

Please report vulnerabilities privately; see [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE) © AgentSkillsPro
