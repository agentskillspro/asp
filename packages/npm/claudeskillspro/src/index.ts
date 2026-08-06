#!/usr/bin/env node
/**
 * Launcher for the native `claudeskillspro` binary.
 *
 * The binary ships as five per-platform npm packages listed in
 * `optionalDependencies`; npm installs only the one matching the host's `os` and
 * `cpu` and skips the rest. This file finds it and execs it.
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

const PLATFORMS: Record<string, string> = {
  darwin: "darwin",
  linux: "linux",
  win32: "win32",
};

const ARCHS: Record<string, string> = {
  x64: "x64",
  arm64: "arm64",
};

function resolvePackage(packageName: string): string | null {
  try {
    return require.resolve(`${packageName}/package.json`);
  } catch {
    return null;
  }
}

function getBinaryPath(): string {
  const platform = PLATFORMS[process.platform];
  const arch = ARCHS[process.arch];

  if (!platform || !arch) {
    console.error(`Unsupported platform: ${process.platform}-${process.arch}`);
    console.error("Prebuilt binaries exist for: linux-x64, linux-arm64, darwin-x64, darwin-arm64, win32-x64");
    console.error("");
    console.error("Build from source instead:");
    console.error("  cargo install claudeskillspro");
    process.exit(1);
  }

  const packageName = `@claudeskillspro/cli-${platform}-${arch}`;
  const binaryName = process.platform === "win32" ? "claudeskillspro.exe" : "claudeskillspro";

  const packagePath = resolvePackage(packageName);
  if (packagePath) {
    const binPath = join(dirname(packagePath), "bin", binaryName);
    if (existsSync(binPath)) return binPath;
  }

  // Layouts `require.resolve` misses — notably some hoisting arrangements and
  // pnpm's nested store.
  const alternatives = [
    join(__dirname, "..", "node_modules", packageName, "bin", binaryName),
    join(__dirname, "..", "..", "..", packageName, "bin", binaryName),
  ];
  for (const p of alternatives) {
    if (existsSync(p)) return p;
  }

  console.error(`No binary found for ${platform}-${arch}.`);
  console.error("");
  console.error("The platform package did not install. This usually means installation ran with");
  console.error("--no-optional, or the package was copied between machines with different");
  console.error("architectures. Reinstall:");
  console.error("");
  console.error("  npm uninstall -g claudeskillspro && npm install -g claudeskillspro");
  console.error("");
  console.error("Or build from source:");
  console.error("  cargo install claudeskillspro");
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
