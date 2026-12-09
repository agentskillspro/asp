# agentskillspro

`asp`, the command line for [AgentSkillsPro](https://agentskillspro.com): find,
verify, install and buy Agent Skills from the terminal.

```sh
npx agentskillspro search "contract review"
npm install -g agentskillspro   # then: asp install contract-review
```

Requires Node.js 18 or newer.

This package is a small launcher with no install scripts. The real binary ships
in a per-platform package that npm installs as an optional dependency:

| Platform | Package |
|---|---|
| Linux x64 (static, any libc: glibc or musl/Alpine) | `@agentskillspro/asp-linux-x64` |
| Linux arm64 (static, any libc) | `@agentskillspro/asp-linux-arm64` |
| macOS Intel | `@agentskillspro/asp-darwin-x64` |
| macOS Apple silicon | `@agentskillspro/asp-darwin-arm64` |
| Windows x64 | `@agentskillspro/asp-win32-x64` |

On any other platform (Windows on ARM, 32-bit, FreeBSD, ...) the launcher says
so; build from source with `cargo install agentskillspro` instead.

Documentation, source and issues: <https://github.com/agentskillspro/asp>.
MIT licensed.
