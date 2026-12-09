# Security policy

## Supported versions

`asp` is pre-1.0. Security fixes are made on the latest release only; please
upgrade before reporting.

<!-- legacy: the last row names the pre-rename package. -->

| Version | Supported |
|---|---|
| latest `0.x` release | yes |
| older releases | no |
| pre-rename `claudeskillspro` builds | no, use `agentskillspro` |

## Reporting a vulnerability

Please **do not** open a public issue, pull request or discussion.

Email **security@agentskillspro.com**, or use GitHub's
[private vulnerability reporting](https://github.com/agentskillspro/cli/security/advisories/new).
Include:

- what you found and its impact,
- steps or a proof of concept to reproduce it,
- the `asp --version` and platform you tested on.

We aim to acknowledge reports within a few working days, will keep you informed
while we investigate, and will agree a disclosure date with you once a fix is
ready. We are happy to credit you in the advisory unless you prefer otherwise.

## Scope

In scope: this CLI and its npm launcher, for example credential handling
(`config.toml`, tokens sent to the wrong host), bundle unpacking (path
traversal, symlinks), integrity checks on downloads, and the local `asp scan`
security scanner.

Vulnerabilities in the AgentSkillsPro service itself (api.agentskillspro.com,
the console) are also welcome at the same address. Issues in
[kungfu](https://github.com/agentskillspro/kungfu) should go to that
repository's security policy.
