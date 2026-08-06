//! `search` and `show`.
//!
//! Both work signed out: the catalogue is public, and requiring an account to
//! browse a shop is a good way to have nobody browse it.

use anyhow::{bail, Result};

use crate::api::Client;

pub async fn search(
    core: Option<&str>,
    query: &str,
    vertical: Option<&str>,
    verified: bool,
    limit: usize,
    json: bool,
) -> Result<()> {
    if query.trim().is_empty() {
        bail!("what should I search for? e.g. `claudeskillspro search contract review`");
    }

    let client = Client::resolve(core)?;
    let hits = client.search(query, vertical, verified, limit).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&hits)?);
        return Ok(());
    }

    if hits.is_empty() {
        println!("Nothing matched \"{query}\" on `{}`.", client.core_name());
        return Ok(());
    }

    // Width the slug column to the longest slug, so the columns line up without
    // truncating names people need to copy.
    let w = hits
        .iter()
        .map(|s| s.slug.len())
        .max()
        .unwrap_or(20)
        .min(40);
    for s in &hits {
        let seal = if s.verified { "✓" } else { " " };
        println!("{seal} {:<w$}  {:>8}  {}", s.slug, s.price(), s.name, w = w);
    }
    println!();
    // Name the core. With both a cloud and an on-prem profile configured,
    // "nothing matched" is ambiguous unless you know which catalogue was asked.
    println!(
        "{} result(s) from `{}`. Install one with:  claudeskillspro install <slug>",
        hits.len(),
        client.core_name()
    );
    Ok(())
}

pub async fn show(core: Option<&str>, slug: &str, json: bool) -> Result<()> {
    let client = Client::resolve(core)?;
    let s = client.skill(slug).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&s)?);
        return Ok(());
    }

    println!("{}  ({})", s.name, s.slug);
    println!();
    if !s.description.is_empty() {
        println!("{}", s.description);
        println!();
    }
    println!("version    {}", s.version);
    println!("price      {}", s.price());
    println!("vertical   {}", s.vertical);
    println!("category   {}", s.category);
    println!("verified   {}", if s.verified { "yes" } else { "no" });
    println!("quality    {}/100", s.quality);
    println!();
    if s.price_cents == 0 {
        println!("    claudeskillspro install {}", s.slug);
    } else {
        println!("    claudeskillspro buy {}", s.slug);
    }
    Ok(())
}
