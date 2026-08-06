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
claudeskillspro login                    sign in (opens a browser, or shows a code)
claudeskillspro search <query>           search the marketplace
claudeskillspro show <slug>              price, version, quality score
claudeskillspro install <slug>           install into ~/.claude/skills/
claudeskillspro list                     what is installed
claudeskillspro list --purchased         what this workspace has bought
claudeskillspro uninstall <slug>         remove it
claudeskillspro buy <slug> [--crypto]    buy a paid skill (12% off in crypto)
claudeskillspro verify [path]            check a skill before publishing
claudeskillspro publish [path]           list it on the marketplace
```

Every read command takes `--json`, so this is usable from scripts.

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
| 3 | the skill needs buying first — `claudeskillspro buy <slug>` |

3 is separate on purpose: for a marketplace client, "you have not bought this" is
a normal answer, and a script should be able to branch on it without parsing
prose.

## How this relates to the other tools

| | |
|---|---|
| **claudeskillspro** | this — the consumer client for the marketplace |
| [**pruf**](https://pruf.claudeskillspro.com) | the skill linter. `verify` does structural checks; `pruf` answers the harder question of whether a skill actually fires |
| [**kungfu**](https://kungfu.claudeskillspro.com) | the self-hosted skills server for enterprises: WASM sandbox, private registry, security scanning, runs behind your firewall |

They are separate because they are separate jobs. This one stays small enough to
read in a sitting.

## Configuration

| Variable | Purpose |
|---|---|
| `CSP_API_URL` | API base. Defaults to `https://api.claudeskillspro.com`. |
| `CSP_API_KEY` | A key to use instead of `login`. |
| `CLAUDE_SKILLS_DIR` | Where skills install. |

The credential is stored in `~/.config/claudeskillspro/config.toml`, mode `0600`.

## Building

```bash
cargo build --release
cargo test
```

MIT.
