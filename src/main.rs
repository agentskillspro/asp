//! `claudeskillspro` — the ClaudeSkillPro command line.
//!
//! Find a skill, install it where Claude Code will load it, buy it if it is paid.
//!
//! Deliberately small. `kungfu` is the self-hosted enterprise skills server and
//! `pruf` is the skill linter; this is the consumer client for the marketplace,
//! and it stays a thin thing you can read in one sitting.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod api;
mod auth;
mod config;
mod install;
mod publish;
mod search;
mod skills_dir;

#[derive(Parser)]
#[command(
    name = "claudeskillspro",
    version,
    about = "Install, verify and buy Claude Agent Skills.",
    long_about = "Install, verify and buy Claude Agent Skills from the ClaudeSkillPro \
                  marketplace.\n\nSkills install into ~/.claude/skills/ (or ./.claude/skills \
                  when that exists), which is where Claude Code loads them from."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Sign in to ClaudeSkillPro.
    Login {
        /// Use an API key instead of the browser flow. For CI, where there is
        /// no browser to approve in.
        #[arg(long, value_name = "cspk_...", env = "CSP_API_KEY")]
        with_key: Option<String>,
        /// Print the plain approval URL without the code embedded.
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget the credential stored on this machine.
    Logout,
    /// Show who the stored credential belongs to.
    Whoami {
        #[arg(long)]
        json: bool,
    },
    /// Search the marketplace.
    Search {
        /// What to search for.
        query: Vec<String>,
        /// Restrict to an industry vertical (legal, finance, healthcare…).
        #[arg(long)]
        vertical: Option<String>,
        /// Only skills carrying a CSP Verified seal.
        #[arg(long)]
        verified: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    /// Show everything known about one skill.
    Show {
        slug: String,
        #[arg(long)]
        json: bool,
    },
    /// Install a skill.
    Install {
        slug: String,
        /// Install somewhere other than the default skills directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Reinstall even if this version is already present.
        #[arg(long)]
        force: bool,
    },
    /// List installed skills.
    List {
        /// Show what this workspace has bought instead, including skills that
        /// are entitled but not installed here yet.
        #[arg(long)]
        purchased: bool,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Remove an installed skill.
    Uninstall {
        slug: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Buy a paid skill.
    Buy {
        slug: String,
        /// Pay in crypto through Telegram — 12% off the list price.
        #[arg(long)]
        crypto: bool,
        /// Do not install after purchase.
        #[arg(long)]
        no_install: bool,
    },
    /// Check a skill directory before publishing it.
    Verify {
        /// Directory containing SKILL.md.
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Publish a skill to the marketplace.
    Publish {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Price in cents. 0 (the default) publishes it free.
        #[arg(long, default_value_t = 0)]
        price_cents: i64,
        /// Visible only to your own workspace.
        #[arg(long)]
        private: bool,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            // `{:#}` prints the whole anyhow context chain, which is where the
            // useful part of a failure usually lives.
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<i32> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Login {
            with_key,
            no_browser,
        } => auth::login(with_key, no_browser).await.map(|_| 0),
        Commands::Logout => auth::logout().map(|_| 0),
        Commands::Whoami { json } => auth::whoami(json).await.map(|_| 0),
        Commands::Search {
            query,
            vertical,
            verified,
            limit,
            json,
        } => search::search(&query.join(" "), vertical.as_deref(), verified, limit, json)
            .await
            .map(|_| 0),
        Commands::Show { slug, json } => search::show(&slug, json).await.map(|_| 0),
        Commands::Install { slug, dir, force } => {
            install::install(&slug, dir.as_deref(), force).await
        }
        Commands::List {
            purchased,
            dir,
            json,
        } => {
            if purchased {
                install::purchased(json).await.map(|_| 0)
            } else {
                install::list(dir.as_deref(), json).map(|_| 0)
            }
        }
        Commands::Uninstall { slug, dir } => install::uninstall(&slug, dir.as_deref()).map(|_| 0),
        Commands::Buy {
            slug,
            crypto,
            no_install,
        } => publish::buy(&slug, crypto, no_install).await,
        Commands::Verify { path, json } => publish::verify(&path, json).map(|ok| i32::from(!ok)),
        Commands::Publish {
            path,
            price_cents,
            private,
        } => publish::publish(&path, price_cents, private)
            .await
            .map(|_| 0),
    }
}
