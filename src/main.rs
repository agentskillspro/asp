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

// Commands: clap dispatch lands in one of these, which orchestrate.
mod auth;
mod cores_cmd;
mod exec;
mod install;
mod local;
mod pins;
mod publish;
mod search;

// Shared domain logic the commands are built from.
mod api;
mod bundle;
mod checks;
mod config;
mod core;
mod depscan;
mod frontmatter;
mod hint;
mod manifest;
mod paths;
mod scan;
mod signing;
mod skills_dir;
mod slug;
mod transport;
mod version;

use crate::slug::{SkillSlug, SkillSpec};

#[derive(Parser)]
#[command(
    name = "asp",
    version,
    about = "Install, verify and buy Agent Skills.",
    long_about = "Install, verify and buy Agent Skills from the AgentSkillsPro \
                  marketplace.\n\nSkills install into Claude Code's directory by default. \
                  Use --agent to select another agent or --dir for a custom path."
)]
struct Cli {
    /// Which backend to talk to — a profile from `asp core list`.
    ///
    /// Defaults to the selected core, or the public marketplace.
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
        /// `aspk_` token for an AgentSkillsPro API.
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
    /// Sign in to AgentSkillsPro (the selected core, or the one --core names).
    Login {
        /// Use an API key instead of the browser flow. For CI, where there is
        /// no browser to approve in.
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
    /// Show everything known about one skill, including its current version.
    Show {
        slug: SkillSlug,
        #[arg(long)]
        json: bool,
    },
    /// Install a skill: its current version, or `<slug>@<version>` for a
    /// specific published release.
    ///
    /// Installing a specific version pins it there, so `asp upgrade` leaves it
    /// alone until `asp unpin <slug>`. Either way the bundle must match the
    /// checksum and signature it was published with.
    Install {
        /// The skill, e.g. `release-notes` or `release-notes@1.0.0`.
        #[arg(value_name = "SLUG[@VERSION]")]
        spec: SkillSpec,
        #[command(flatten)]
        target: skills_dir::Target,
        /// Reinstall even if this version is already present.
        #[arg(long)]
        force: bool,
        /// Replace an installed skill of the same name that came from a
        /// different core.
        #[arg(long)]
        switch_source: bool,
    },
    /// List installed skills.
    List {
        /// Show what this workspace has bought instead, including skills that
        /// are entitled but not installed here yet.
        #[arg(long)]
        purchased: bool,
        #[command(flatten)]
        target: skills_dir::Target,
        #[arg(long)]
        json: bool,
    },
    /// Remove an installed skill.
    Uninstall {
        slug: SkillSlug,
        #[command(flatten)]
        target: skills_dir::Target,
    },
    /// Run a skill. Needs a core that executes — a self-hosted kungfu server.
    Run {
        /// Skill name as the server knows it.
        skill: SkillSlug,
        /// JSON arguments, e.g. --input '{"text":"hello"}'.
        #[arg(long, short, conflicts_with = "input_file")]
        input: Option<String>,
        /// Read JSON arguments from a file.
        #[arg(long)]
        input_file: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Hold a skill at its installed version; `upgrade` skips it.
    Pin {
        slug: SkillSlug,
        #[command(flatten)]
        target: skills_dir::Target,
    },
    /// Release a pin.
    Unpin {
        slug: SkillSlug,
        #[command(flatten)]
        target: skills_dir::Target,
    },
    /// Show what a skill depends on.
    Deps {
        slug: SkillSlug,
        #[command(flatten)]
        target: skills_dir::Target,
        #[arg(long)]
        json: bool,
    },
    /// Bring installed skills up to their core's current version. Pinned ones
    /// (including anything installed as `<slug>@<version>`) are skipped.
    Upgrade {
        /// Upgrade only this skill.
        slug: Option<SkillSlug>,
        #[command(flatten)]
        target: skills_dir::Target,
        /// Show what would change without changing it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Buy a paid skill.
    Buy {
        slug: SkillSlug,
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
    /// Show what the model sees, and optionally run the core's copy of it.
    Test {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Also run the skill, as published on a core that executes, with these
        /// JSON arguments. Runs the core's copy, not the local files.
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
        #[arg(long, short, conflicts_with = "list")]
        output: Option<PathBuf>,
        /// Only list the files that would be packaged, and what is left out.
        #[arg(long)]
        list: bool,
    },
    /// Show where skills install, which core is active, and whether it answers.
    /// Exits 1 when something is wrong.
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
    /// Publish a skill, or a new version of one you already publish.
    ///
    /// The bundle is published as the `version:` in SKILL.md (SemVer), or as
    /// the listing's current version when SKILL.md names none. To release an
    /// update, bump `version` and publish again: the marketplace keeps every
    /// published version installable (`asp install <slug>@<version>`), never
    /// replaces one, and refuses a version older than the current one.
    Publish {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Price in cents. 0 (the default) publishes it free.
        #[arg(long, default_value_t = 0)]
        price_cents: i64,
        /// Visible only to your own workspace.
        #[arg(long)]
        private: bool,
        /// Finish an earlier publish whose bundle upload failed: upload the
        /// bundle to the listing you already own instead of creating one. Safe
        /// to repeat: a version already published with these exact bytes is a
        /// no-op.
        #[arg(long, conflicts_with_all = ["price_cents", "private"])]
        resume: bool,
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
    let core = cli.core.as_deref();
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
        } => auth::login(core, with_key, no_browser).await.map(|_| 0),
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
        Commands::Install {
            spec,
            target,
            force,
            switch_source,
        } => {
            let opts = install::Options {
                force,
                switch_source,
            };
            install::install(
                core,
                &spec.slug,
                spec.version.as_deref(),
                &target.resolve()?,
                opts,
            )
            .await
        }
        Commands::List {
            purchased,
            target,
            json,
        } => {
            if purchased {
                install::purchased(core, &target, json).await.map(|_| 0)
            } else {
                install::list(&target.resolve()?, json).map(|_| 0)
            }
        }
        Commands::Uninstall { slug, target } => {
            install::uninstall(&slug, &target.resolve()?).map(|_| 0)
        }
        Commands::Run {
            skill,
            input,
            input_file,
            json,
        } => exec::run(core, &skill, input.as_deref(), input_file.as_deref(), json).await,
        Commands::Pin { slug, target } => pins::pin(&slug, &target.resolve()?, true).map(|_| 0),
        Commands::Unpin { slug, target } => pins::pin(&slug, &target.resolve()?, false).map(|_| 0),
        Commands::Deps { slug, target, json } => {
            pins::deps(&slug, &target.resolve()?, json).map(|_| 0)
        }
        Commands::Upgrade {
            slug,
            target,
            dry_run,
        } => pins::upgrade(core, slug.as_ref(), &target.resolve()?, dry_run).await,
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
        Commands::Package { path, output, list } => {
            local::package(&path, output.as_deref(), list).map(|_| 0)
        }
        Commands::Doctor { json } => local::doctor(core, json).await,
        Commands::Verify { path, json } => publish::verify(&path, json).map(|ok| i32::from(!ok)),
        Commands::Publish {
            path,
            price_cents,
            private,
            resume,
        } => publish::publish(core, &path, price_cents, private, resume).await,
    }
}
