# claudeskillspro

The command line for [ClaudeSkillPro](https://www.claudeskillspro.com) — find a
Claude Agent Skill, install it where Claude Code will actually load it, and buy
it if it is paid.

```bash
npx claudeskillspro search "contract review"
npx claudeskillspro install contract-review
```

Or install it properly:

```bash
npm install -g claudeskillspro
cargo install claudeskillspro
```

## What it does

```
  authoring (no account, no network)
claudeskillspro new <name>               scaffold a skill that will actually fire
claudeskillspro verify [path]            structural check
claudeskillspro scan [path]              security scan -- runs locally
claudeskillspro test [path] [--input]    what the model sees; runs it if you ask
claudeskillspro package [path]           build the .tar.zst bundle
claudeskillspro doctor                   where things are and whether they answer

  the catalogue
claudeskillspro login                    sign in (browser, or a code on a headless box)
claudeskillspro search <query>           search
claudeskillspro show <slug>              price, version, quality score
claudeskillspro install <slug>           install into ~/.claude/skills/
claudeskillspro list [--purchased]       what is installed, or what you have bought
claudeskillspro uninstall <slug>         remove it
claudeskillspro publish [path]           list it
claudeskillspro buy <slug> [--crypto]    buy a paid skill (12% off in crypto)

  versions
claudeskillspro pin <slug> / unpin       hold a skill where it is
claudeskillspro upgrade [--dry-run]      bring things up to date, skipping pins
claudeskillspro deps <slug>              packages, tools and skills it needs

  execution
claudeskillspro run <skill> --input '{}' run it (needs a self-hosted core)

  backends
claudeskillspro core list / add / use / remove
```

Every read command takes `--json`, so this is usable from scripts.

## Two backends, one CLI

The thing the CLI talks to is a **core**, and there are two kinds:

- **cloud** — `api.claudeskillspro.com`, the public marketplace.
- **on-prem** — a self-hosted [kungfu](https://kungfu.claudeskillspro.com)
  server, for orgs whose skills never leave their network.

```bash
claudeskillspro core add work https://kungfu.acme.internal --api-key ...
claudeskillspro --core work search payroll
claudeskillspro core use work        # make it the default
```

Same commands, same output. You can evaluate on the public marketplace and move
on-prem without relearning anything or rewriting a script.

They are not identical, and the CLI does not pretend otherwise: it asks each core
what it supports (`GET /v1/capabilities`) and says so plainly. `buy` against your
own server says there is no marketplace to buy from; `run` against the cloud says
to point at a kungfu server. Neither 404s at you.

Credentials are stored per core, because the two authenticate differently — a
`cspk_` token for the marketplace, an `X-API-Key` for kungfu. A cloud token is
never sent to an internal host, and `core add` refuses a credential of the wrong
type for the server it just probed.

One difference worth knowing about. Installing from the marketplace unpacks a
packaged bundle byte for byte. Installing from a kungfu server fetches the files
and **rebuilds SKILL.md**, because the server parses frontmatter away and serves
the instructions separately. `name`, `description` and `version` come back; other
frontmatter keys are not in the response and are lost. The skill fires correctly
either way — but if you need the file preserved exactly, publish it.

## Declaring dependencies

`deps` reports two different things, because the fix differs:

- **runtime** — `python:pandas`, `system:jq`. Found by reading the skill's
  scripts. These must already exist on the machine.
- **skills** — other skills to install, declared by you in the frontmatter.

Declare skill dependencies in the mapping form:

```yaml
dependencies:
  - name: contract-review
    version: "^1.0"
```

Bare strings (`- contract-review`) are read here too, but **a kungfu server will
refuse to load a skill that uses them** — it deserialises this field into a
struct. Use the mapping form if the skill will ever live on a self-hosted core.

## Where skills go

`~/.claude/skills/<slug>/` — which is where Claude Code reads them from. If
`./.claude/skills` exists in the directory you are standing in, that wins, so a
skill installed inside a repo belongs to that repo. Override with `--dir` or
`CLAUDE_SKILLS_DIR`.

Two things this will never do:

- **Overwrite a skill it did not install.** Every install leaves a
  `.claudeskillspro.json` receipt. A directory without one is your own work, and
  `install` and `uninstall` both refuse to touch it.
- **Leave a half-installed skill behind.** Bundles unpack to a staging directory
  and are moved into place atomically. An interrupted download leaves nothing,
  rather than a partial skill that Claude Code would load and act on.

`list` shows skills it did not install too, flagged — because Claude Code will
load those as well, and a listing that hid them would be lying about what is
active.

## Signing in

`login` uses a device-code flow, the same shape as `gh auth login`: it prints a
short code, you approve it in a browser wherever you have one, and the CLI picks
up a key. Nothing secret is ever typed into your shell, so nothing secret ends up
in your history or scrollback — which matters because the machine you are logging
in *from* is often an SSH session with no browser at all.

What you get is a normal API key, listed on the console's keys page and revocable
there like any other. `logout` forgets it locally; it does not revoke it, so
signing out on a laptop cannot break CI.

For CI, where there is no browser:

```bash
claudeskillspro login --with-key cspk_...    # or set CSP_API_KEY
```

Browsing and installing free skills need no account at all.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | fine |
| 1 | something failed |
| 3 | the skill needs buying first — `claudeskillspro buy <slug>` — or a purchase is still pending |
| 4 | `scan` found something critical |
| 5 | the skill ran and failed (as opposed to not running) |

3 is separate on purpose: for a marketplace client, "you have not bought this" is
a normal answer, and a script should be able to branch on it without parsing
prose.

## How this relates to the other tools

| | |
|---|---|
| **claudeskillspro** | this — the consumer client for the marketplace |
| [**pruf**](https://pruf.claudeskillspro.com) | the skill linter. `verify` does structural checks; `pruf` answers the harder question of whether a skill actually fires |
| [**kungfu**](https://kungfu.claudeskillspro.com) | the self-hosted skills *server*: WASM sandbox, private registry, runs behind your firewall. This CLI drives it as an on-prem core; its security scanner is ported here so `scan` works offline |

They are separate because they are separate jobs. This one stays small enough to
read in a sitting.

## Configuration

| Variable | Purpose |
|---|---|
| `CSP_API_URL` | API base. Defaults to `https://api.claudeskillspro.com`. |
| `CSP_API_KEY` | A key to use instead of `login`. |
| `CSP_CORE` | Which backend to use, same as `--core`. |
| `CLAUDE_SKILLS_DIR` | Where skills install. |

The credential is stored in `~/.config/claudeskillspro/config.toml`, mode `0600`.

## Building

```bash
cargo build --release
cargo test
```

End to end, against a local CSP API (Postgres in docker compose) and a kungfu
server, both started and torn down by the script:

```bash
tests/e2e/run.sh        # see the header for API_DIR, KUNGFU_DIR, E2E_S3, KEEP
```

MIT.
