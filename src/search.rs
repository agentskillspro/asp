//! `search` and `show`.
//!
//! Both work signed out: the catalogue is public, and requiring an account to
//! browse a shop is a good way to have nobody browse it.

use anyhow::{bail, Result};

use crate::api::{Client, Skill};
use crate::hint;
use crate::slug::SkillSlug;

/// Widest description shown in a search result line.
/// Description width when stdout is not a terminal (piped, redirected).
const DESCRIPTION_WIDTH: usize = 70;
/// Never squeeze a description below this, however narrow the terminal.
const MIN_DESCRIPTION_WIDTH: usize = 20;

/// Room left for the description on each row: the terminal's width minus the
/// columns before it, so a row never wraps. Piped output keeps a fixed width.
fn description_width(prefix: usize) -> usize {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return DESCRIPTION_WIDTH;
    }
    terminal_size::terminal_size()
        .map(|(terminal_size::Width(w), _)| usize::from(w).saturating_sub(prefix + 1))
        .unwrap_or(DESCRIPTION_WIDTH)
        .max(MIN_DESCRIPTION_WIDTH)
}

pub async fn search(
    core: Option<&str>,
    query: &str,
    vertical: Option<&str>,
    verified: bool,
    limit: usize,
    json: bool,
) -> Result<()> {
    if query.trim().is_empty() {
        bail!("what should I search for? e.g. `asp search contract review`");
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
    // seal + space + slug column + 2 + price column (8) + 2
    let desc_w = description_width(2 + w + 2 + 8 + 2);
    for s in &hits {
        let seal = if s.verified { "✓" } else { " " };
        println!(
            "{seal} {:<w$}  {:>8}  {}",
            s.slug,
            s.price(),
            one_line(&s.description, desc_w),
        );
    }
    println!();
    // Name the core. With both a cloud and an on-prem profile configured,
    // "nothing matched" is ambiguous unless you know which catalogue was asked.
    println!(
        "{} result(s) from `{}`. Install one with:  {} install <slug>",
        hits.len(),
        client.core_name(),
        hint::asp(core)
    );
    Ok(())
}

/// `text` on one line, cut at a character boundary to at most `max` chars.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

pub async fn show(core: Option<&str>, slug: &SkillSlug, json: bool) -> Result<()> {
    let client = Client::resolve(core)?;
    let s = client.skill(slug).await?;

    if json {
        println!("{}", serde_json::to_string_pretty(&s)?);
        return Ok(());
    }
    print_skill(&s, core);
    Ok(())
}

fn print_skill(s: &Skill, core: Option<&str>) {
    if s.name == s.slug || s.name.is_empty() {
        println!("{}", s.slug);
    } else {
        println!("{}  ({})", s.name, s.slug);
    }
    println!();
    if !s.description.is_empty() {
        println!("{}", s.description);
        println!();
    }
    let or_dash = |v: &str| {
        if v.is_empty() {
            "—".to_string()
        } else {
            v.to_string()
        }
    };
    println!("version    {}", or_dash(&s.version));
    println!("price      {}", s.price());
    println!("vertical   {}", or_dash(&s.vertical));
    println!("category   {}", or_dash(&s.category));
    println!("verified   {}", if s.verified { "yes" } else { "no" });
    match s.quality {
        Some(q) => println!("quality    {q}/100"),
        None => println!("quality    not scored yet"),
    }
    println!();
    let asp = hint::asp(core);
    if s.price_cents == 0 {
        println!("    {asp} install {}", s.slug);
    } else {
        println!("    {asp} buy {}", s.slug);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_flattened_and_truncated_on_a_char_boundary() {
        assert_eq!(one_line("a\n  b", 10), "a b");
        let long = "é".repeat(100);
        let out = one_line(&long, 10);
        assert_eq!(out.chars().count(), 10);
        assert!(out.ends_with('…'));
    }
}
