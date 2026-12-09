//! Follow-up commands printed for the user to run next.
//!
//! A suggestion is only useful if pasting it does what was meant. When the user
//! chose a core with `--core` (or `ASP_CORE`), the suggestion must name the
//! same core: `asp install x` would otherwise go to a different catalogue.

/// `asp`, or `asp --core <name>` when a core was chosen explicitly.
pub fn asp(core: Option<&str>) -> String {
    match core {
        Some(c) => format!("asp --core {c}"),
        None => "asp".to_string(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_explicit_core_is_preserved() {
        assert_eq!(super::asp(None), "asp");
        assert_eq!(super::asp(Some("work")), "asp --core work");
    }
}
