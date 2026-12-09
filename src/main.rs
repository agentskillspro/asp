//! `asp` — the AgentSkillsPro command line.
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
mod core;
mod cores_cmd;
mod depscan;
mod exec;
mod install;
mod local;
mod pins;
mod publish;
mod scan;
mod search;
mod skills_dir;

#[derive(Parser)]
#[command(
    name = "asp",
    version,
    about = "Install, verify and buy Agent Skills.",
    long_about = "Install, verify and buy Agent Skills from the AgentSkillsPro \
                  marketplace.\n\nSkills install into ~/.claude/skills/ (or ./.claude/skills \
                  when that exists), which is where Claude Code loads them from."
)]
struct Cli {
    /// Which backend to talk to — a profile from `asp core list`.
    ///
    /// Defaults to the selected core, or the public marketplace.
    /// The legacy `CSP_CORE` is still read when `ASP_CORE` is unset.
    #[arg(long, global = true, value_name = "NAME", env = "ASP_CORE")]
    core: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum CoreCmd {
    /// Show configured backends.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Add a backend. Probed on add, so a wrong URL fails now rather than later.
    Add {
        /// Profile name, e.g. `work`.
        name: String,
        /// Base URL of an AgentSkillsPro API or a kungfu server.
        url: String,
        /// `X-API-Key` for a kungfu server.
        #[arg(long)]
        api_key: Option<String>,
        /// `aspk_` token for an AgentSkillsPro API (legacy `cspk_` tokens still work).
        #[arg(long)]
        token: Option<String>,
    },
    /// Select the backend used when `--core` is not given.
    Use { name: String },
    /// Forget a backend.
    Remove { name: String },
}

#[derive(Subcommand)]
enum Commands {
    /// Manage backends: the public marketplace, or your own kungfu server.
    Core {
        #[command(subcommand)]
        command: CoreCmd,
    },
    /// Sign in to AgentSkillsPro.
    Login {
        /// Use an API key instead of the browser flow. For CI, where there is
        /// no browser to approve in.
        /// The legacy `CSP_API_KEY` is still read when `ASP_API_KEY` is unset.
        #[arg(long, value_name = "aspk_...", env = "ASP_API_KEY")]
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
        /// Only skills carrying an ASP Verified seal.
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
    /// Run a skill. Needs a core that executes — a self-hosted kungfu server.
    Run {
        /// Skill name as the server knows it.
        skill: String,
        /// JSON arguments, e.g. --input '{"text":"hello"}'.
        #[arg(long, short)]
        input: Option<String>,
        /// Read JSON arguments from a file.
        #[arg(long)]
        input_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Hold a skill at its installed version.
    Pin {
        slug: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Release a pin.
    Unpin {
        slug: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Show what a skill depends on.
    Deps {
        slug: String,
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Bring installed skills up to date. Pinned ones are skipped.
    Upgrade {
        /// Upgrade only this skill.
        slug: Option<String>,
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Show what would change without changing it.
        #[arg(long)]
        dry_run: bool,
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
    /// Scaffold a new skill.
    New {
        /// Skill name, e.g. "contract review".
        name: String,
        /// Where to create it. Defaults to the current directory.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Security-scan a skill. Runs locally; nothing is uploaded.
    Scan {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Show every finding, not just the summary.
        #[arg(long, short)]
        verbose: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show what the model sees, and optionally run the skill.
    Test {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Run it with these JSON arguments (needs a core that executes).
        #[arg(long, short)]
        input: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Package a skill into the bundle format the marketplace serves.
    Package {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Where to write the .tar.zst.
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Show where skills install, which core is active, and whether it answers.
    Doctor {
        #[arg(long)]
        json: bool,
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
    // clap reads ASP_CORE / ASP_API_KEY itself; these fall back to the
    // legacy: pre-rename CSP_* names, when neither flag nor new variable is set.
    let core = cli.core.or_else(|| config::env_var("CORE"));
    let core = core.as_deref();
    match cli.command {
        Commands::Core { command } => match command {
            CoreCmd::List { json } => cores_cmd::list(json).map(|_| 0),
            CoreCmd::Add {
                name,
                url,
                api_key,
                token,
            } => cores_cmd::add(&name, &url, api_key, token).await.map(|_| 0),
            CoreCmd::Use { name } => cores_cmd::use_core(&name).map(|_| 0),
            CoreCmd::Remove { name } => cores_cmd::remove(&name).map(|_| 0),
        },
        Commands::Login {
            with_key,
            no_browser,
        } => {
            let with_key = with_key.or_else(|| config::env_var("API_KEY"));
            auth::login(with_key, no_browser).await.map(|_| 0)
        }
        Commands::Logout => auth::logout().map(|_| 0),
        Commands::Whoami { json } => auth::whoami(core, json).await.map(|_| 0),
        Commands::Search {
            query,
            vertical,
            verified,
            limit,
            json,
        } => search::search(
            core,
            &query.join(" "),
            vertical.as_deref(),
            verified,
            limit,
            json,
        )
        .await
        .map(|_| 0),
        Commands::Show { slug, json } => search::show(core, &slug, json).await.map(|_| 0),
        Commands::Install { slug, dir, force } => {
            install::install(core, &slug, dir.as_deref(), force).await
        }
        Commands::List {
            purchased,
            dir,
            json,
        } => {
            if purchased {
                install::purchased(core, json).await.map(|_| 0)
            } else {
                install::list(dir.as_deref(), json).map(|_| 0)
            }
        }
        Commands::Uninstall { slug, dir } => install::uninstall(&slug, dir.as_deref()).map(|_| 0),
        Commands::Run {
            skill,
            input,
            input_file,
            json,
        } => exec::run(core, &skill, input.as_deref(), input_file.as_deref(), json).await,
        Commands::Pin { slug, dir } => pins::pin(&slug, dir.as_deref(), true).map(|_| 0),
        Commands::Unpin { slug, dir } => pins::pin(&slug, dir.as_deref(), false).map(|_| 0),
        Commands::Deps { slug, dir, json } => pins::deps(&slug, dir.as_deref(), json).map(|_| 0),
        Commands::Upgrade { slug, dir, dry_run } => {
            pins::upgrade(core, slug.as_deref(), dir.as_deref(), dry_run).await
        }
        Commands::Buy {
            slug,
            crypto,
            no_install,
        } => publish::buy(core, &slug, crypto, no_install).await,
        Commands::New { name, output } => local::new(&name, output.as_deref()).map(|_| 0),
        Commands::Scan {
            path,
            verbose,
            json,
        } => local::scan(&path, verbose, json),
        Commands::Test { path, input, json } => {
            local::test(core, &path, input.as_deref(), json).await
        }
        Commands::Package { path, output } => local::package(&path, output.as_deref()).map(|_| 0),
        Commands::Doctor { json } => local::doctor(core, json).await.map(|_| 0),
        Commands::Verify { path, json } => publish::verify(&path, json).map(|ok| i32::from(!ok)),
        Commands::Publish {
            path,
            price_cents,
            private,
        } => publish::publish(core, &path, price_cents, private)
            .await
            .map(|_| 0),
    }
}
