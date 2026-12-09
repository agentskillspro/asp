//! `run` — execute a skill.
//!
//! **On-prem only.** The WASM sandbox lives in the kungfu server, so this POSTs
//! `/v1/skills/execute` and renders the answer. No wasmtime enters this binary:
//! that is what keeps the CLI a small download rather than a second copy of the
//! server.
//!
//! The AgentSkillsPro API has no execute endpoint, deliberately — running
//! arbitrary skills for the public needs a sandbox, a resource budget and an
//! abuse story, all of which an org's own server already has for its own people.
//! Against the cloud core this fails with the capability message rather than a
//! 404, which would be indistinguishable from a typo.

use anyhow::{Context, Result};

use crate::api::Client;
use crate::core::Capability;
use crate::slug::SkillSlug;

/// Exit code when the skill itself failed, as opposed to the CLI failing.
///
/// Separate so a script can tell "the skill said no" from "I could not reach the
/// server" — they call for completely different responses.
pub const EXIT_SKILL_FAILED: i32 = 5;

/// Where a run's JSON arguments come from. `--input` and `--input-file` are
/// mutually exclusive at the clap level, so at most one is set.
pub fn arguments(
    input: Option<&str>,
    input_file: Option<&std::path::Path>,
) -> Result<serde_json::Value> {
    Ok(match (input, input_file) {
        (Some(raw), _) => serde_json::from_str(raw)
            .context("--input must be JSON, e.g. --input '{\"text\":\"hello\"}'")?,
        (None, Some(path)) => {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("read {}", path.display()))?;
            serde_json::from_str(&raw)
                .with_context(|| format!("{} must be JSON", path.display()))?
        }
        (None, None) => serde_json::json!({}),
    })
}

/// A client for a core that can execute, or an explanation of why not.
pub async fn executing_client(core: Option<&str>) -> Result<Client> {
    let mut client = Client::resolve(core)?;
    client.require(Capability::Execute).await?;
    Ok(client)
}

/// The exit code a run's result maps to. The server distinguishes "the skill
/// ran and failed" from "the skill would not run"; surface that rather than
/// flattening both to success.
pub fn exit_code(result: &serde_json::Value) -> i32 {
    match result["status"].as_str() {
        Some("success") | Some("ok") | None => 0,
        _ => EXIT_SKILL_FAILED,
    }
}

/// Print a run's result for a human: the output, then any error on stderr.
pub fn print_result(result: &serde_json::Value) -> Result<()> {
    match result["output"].as_str() {
        Some(text) => println!("{text}"),
        None => {
            if let Some(out) = result.get("output").filter(|v| !v.is_null()) {
                println!("{}", serde_json::to_string_pretty(out)?);
            }
        }
    }
    if let Some(err) = result["error"].as_str() {
        eprintln!("{err}");
    }
    Ok(())
}

pub async fn run(
    core: Option<&str>,
    skill: &SkillSlug,
    input: Option<&str>,
    input_file: Option<&std::path::Path>,
    json: bool,
) -> Result<i32> {
    // Bad arguments are a usage error: report them before any network access.
    let arguments = arguments(input, input_file)?;
    let client = executing_client(core).await?;
    let result = client.execute(skill, arguments).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        print_result(&result)?;
    }
    Ok(exit_code(&result))
}
