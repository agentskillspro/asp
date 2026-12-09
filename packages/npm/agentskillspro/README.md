# agentskillspro

`asp`, the command line for [AgentSkillsPro](https://agentskillspro.com): find,
verify, install and buy Agent Skills from the terminal.

```sh
npx agentskillspro search "contract review"
npm install -g agentskillspro   # then: asp install contract-review
```

This package is a small launcher. The real binary ships in a per-platform
package (`@agentskillspro/cli-linux-x64`, `-linux-arm64`, `-darwin-x64`,
`-darwin-arm64`, `-win32-x64`) that npm installs as an optional dependency.
On any other platform, build from source with `cargo install agentskillspro`.

Documentation, source and issues: <https://github.com/agentskillspro/cli>.
MIT licensed.
