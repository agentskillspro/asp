#!/usr/bin/env node
/**
 * Launcher for the native `asp` binary (the AgentSkillsPro CLI).
 *
 * The binary ships as five per-platform npm packages listed in
 * `optionalDependencies` (added at release time by scripts/npm-pack.sh); npm
 * installs only the one matching the host's `os` and `cpu` and skips the rest.
 * This file finds it and execs it.
 *
 * Why optionalDependencies rather than downloading in a `postinstall` script:
 * npm does the platform resolution itself, so there is no network call at
 * install time, no GitHub API rate limit to hit, and it works behind a registry
 * mirror and in air-gapped CI. The cost is five extra published packages per
 * release, which CI generates.
 */

import { spawnSync } from "child_process";
import { existsSync } from "fs";
import { dirname, join } from "path";

/**
 * Every platform a release publishes a binary for, keyed by Node's
 * `${process.platform}-${process.arch}`. This is the whole support matrix: a
 * host that is not listed has no package to install, whatever its OS and CPU
 * are separately. The Linux binaries are static (musl), so they run on glibc
 * and musl distributions alike (Debian, Ubuntu, Alpine, ...).
 *
 * Keep in step with the release workflow (.github/workflows/release.yml) and
 * scripts/npm-pack.sh.
 */
const SUPPORTED: Readonly<Record<string, string>> = {
  "linux-x64": "@agentskillspro/asp-linux-x64",
  "linux-arm64": "@agentskillspro/asp-linux-arm64",
  "darwin-x64": "@agentskillspro/asp-darwin-x64",
  "darwin-arm64": "@agentskillspro/asp-darwin-arm64",
  "win32-x64": "@agentskillspro/asp-win32-x64",
};

function resolvePackage(packageName: string): string | null {
  try {
    return require.resolve(`${packageName}/package.json`);
  } catch {
    return null;
  }
}

function getBinaryPath(): string {
  const host = `${process.platform}-${process.arch}`;
  const packageName = SUPPORTED[host];

  if (!packageName) {
    console.error(`asp has no prebuilt binary for ${host}.`);
    console.error(`Prebuilt binaries exist for: ${Object.keys(SUPPORTED).join(", ")}.`);
    console.error("");
    console.error("Build from source instead (needs a Rust toolchain):");
    console.error("  cargo install agentskillspro");
    process.exit(1);
  }

  const binaryName = process.platform === "win32" ? "asp.exe" : "asp";

  const packagePath = resolvePackage(packageName);
  if (packagePath) {
    const binPath = join(dirname(packagePath), "bin", binaryName);
    if (existsSync(binPath)) return binPath;
  }

  // Layouts `require.resolve` misses. This file is
  // <node_modules>/agentskillspro/dist/index.js, so the platform package is
  // either nested under the launcher or a sibling in the same node_modules
  // (npm hoisting, and pnpm's .pnpm/<pkg>/node_modules).
  const alternatives = [
    join(__dirname, "..", "node_modules", packageName, "bin", binaryName),
    join(__dirname, "..", "..", packageName, "bin", binaryName),
  ];
  for (const p of alternatives) {
    if (existsSync(p)) return p;
  }

  console.error(`No asp binary found for ${host} (expected the ${packageName} package).`);
  console.error("");
  console.error("The platform package did not install. This usually means installation ran with");
  console.error("--no-optional / --omit=optional, or node_modules was copied from a machine with a");
  console.error("different OS or CPU. Reinstall:");
  console.error("");
  console.error("  npm uninstall -g agentskillspro && npm install -g agentskillspro");
  console.error("");
  console.error("Or build from source:");
  console.error("  cargo install agentskillspro");
  process.exit(1);
}

function main(): void {
  const binaryPath = getBinaryPath();

  // `stdio: inherit` so the child owns the terminal: progress output, prompts
  // and Ctrl-C all behave as if the binary had been run directly.
  const result = spawnSync(binaryPath, process.argv.slice(2), {
    stdio: "inherit",
    shell: false,
  });

  if (result.error) {
    const code = (result.error as NodeJS.ErrnoException).code;
    if (code === "ENOENT") {
      console.error(`Could not execute ${binaryPath}: not found.`);
    } else if (code === "EACCES") {
      console.error(`Could not execute ${binaryPath}: permission denied.`);
      console.error("The package may have been extracted without the executable bit.");
    } else {
      console.error(`Could not execute ${binaryPath}: ${result.error.message}`);
    }
    process.exit(1);
  }

  // Killed by a signal: exit 128+n, the way a shell reports it. Without this a
  // Ctrl-C during a download would surface as a bare 1, indistinguishable from
  // the install having genuinely failed.
  if (result.signal) {
    const SIGNALS: Record<string, number> = { SIGINT: 2, SIGQUIT: 3, SIGKILL: 9, SIGTERM: 15 };
    process.exit(128 + (SIGNALS[result.signal] ?? 0));
  }

  process.exit(result.status ?? 1);
}

main();
