# Security policy

## Supported versions

`asp` is pre-1.0. Security fixes are released as a new patch version of the
current minor line; please upgrade to the latest release before reporting.

| Version | Supported |
|---|---|
| 0.1.x | yes |

## Reporting a vulnerability

Please **do not** open a public issue, pull request or discussion.

Report it privately through GitHub's
[private vulnerability reporting](https://github.com/agentskillspro/asp/security/advisories/new)
for this repository, or email **security@agentskillspro.com**. Include:

- what you found and its impact,
- steps or a proof of concept to reproduce it,
- the `asp --version` and platform you tested on.

We aim to acknowledge reports within a few working days, will keep you informed
while we investigate, and will agree a disclosure date with you once a fix is
ready. We are happy to credit you in the advisory unless you prefer otherwise.

## Verifying a release

Every release archive on GitHub has a `.sha256` file beside it and a signed
build-provenance attestation tying it to the workflow run and commit that
built it:

```bash
gh attestation verify asp-linux-x86_64.tar.gz --repo agentskillspro/asp
```

The npm packages are published with npm provenance (`npm audit signatures`).

## Scope

In scope: this CLI and its npm launcher, for example credential handling
(`config.toml`, tokens sent to the wrong host), bundle unpacking (path
traversal, symlinks), integrity checks on downloads, and the local `asp scan`
security scanner.

Vulnerabilities in the AgentSkillsPro service itself (api.agentskillspro.com,
the console) are also welcome at the same address. Issues in
[kungfu](https://github.com/agentskillspro/kungfu) should go to that
repository's security policy.
