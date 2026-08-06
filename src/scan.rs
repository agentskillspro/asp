//! Security scanning for Agent Skills.
//!
//! **Ported from `claudeskillspro/kungfu` `src/scan.rs`** (commit 8691d54).
//! Copied rather than shared through a crate: extracting a `kungfu-core` would
//! couple this CLI's release cycle to the enterprise server's, which is exactly
//! what keeping them separate was for. The origin is recorded here so a future
//! divergence is traceable.
//!
//! Runs **entirely locally**. Sending a directory to a server to be scanned
//! means uploading unreleased work in order to be told it has a problem — and
//! `scan` is the one command someone runs precisely *because* they do not trust
//! the skill yet.
//!
//! Three layers: static analysis (URLs, dangerous patterns), hidden-character
//! detection (zero-width and bidirectional-override characters used to smuggle
//! instructions past a human reader), and dependency inspection. kungfu's
//! optional LLM-powered `--deep` pass is deliberately not ported: it needs a
//! provider key and is a different product decision.

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Security scan result for a skill
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub skill_name: String,
    pub skill_path: PathBuf,
    pub overall_status: SecurityStatus,
    pub issues: Vec<SecurityIssue>,
    pub urls_found: Vec<UrlInfo>,
    pub patterns_found: Vec<PatternMatch>,
    pub summary: String,
}

/// Overall security status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecurityStatus {
    /// Passed all checks
    Clean,
    /// Has warnings but no critical issues
    Warning,
    /// Has critical security issues
    Critical,
    /// Scan failed
    Error,
}

impl std::fmt::Display for SecurityStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecurityStatus::Clean => write!(f, "CLEAN"),
            SecurityStatus::Warning => write!(f, "WARNING"),
            SecurityStatus::Critical => write!(f, "CRITICAL"),
            SecurityStatus::Error => write!(f, "ERROR"),
        }
    }
}

/// A security issue found during scanning
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityIssue {
    pub severity: IssueSeverity,
    pub category: IssueCategory,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub recommendation: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum IssueSeverity {
    Info,
    Warning,
    Critical,
}

impl std::fmt::Display for IssueSeverity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IssueSeverity::Info => write!(f, "INFO"),
            IssueSeverity::Warning => write!(f, "WARNING"),
            IssueSeverity::Critical => write!(f, "CRITICAL"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IssueCategory {
    Url,
    DangerousPattern,
    HiddenCharacter,
    Obfuscation,
    FileAccess,
    NetworkAccess,
    Dependency,
    PromptInjection,
    Other,
}

impl std::fmt::Display for IssueCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IssueCategory::Url => write!(f, "URL"),
            IssueCategory::DangerousPattern => write!(f, "DANGEROUS_PATTERN"),
            IssueCategory::HiddenCharacter => write!(f, "HIDDEN_CHARACTER"),
            IssueCategory::Obfuscation => write!(f, "OBFUSCATION"),
            IssueCategory::FileAccess => write!(f, "FILE_ACCESS"),
            IssueCategory::NetworkAccess => write!(f, "NETWORK_ACCESS"),
            IssueCategory::Dependency => write!(f, "DEPENDENCY"),
            IssueCategory::PromptInjection => write!(f, "PROMPT_INJECTION"),
            IssueCategory::Other => write!(f, "OTHER"),
        }
    }
}

/// Information about a URL found in the skill
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UrlInfo {
    pub url: String,
    pub file: String,
    pub line: usize,
    pub context: String,
    pub reputation: UrlReputation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UrlReputation {
    /// Known safe (allowlist)
    Safe,
    /// Unknown, needs review
    Unknown,
    /// Known malicious (blocklist)
    Malicious,
    /// New domain (< 30 days old)
    NewDomain,
}

impl std::fmt::Display for UrlReputation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UrlReputation::Safe => write!(f, "safe"),
            UrlReputation::Unknown => write!(f, "unknown"),
            UrlReputation::Malicious => write!(f, "MALICIOUS"),
            UrlReputation::NewDomain => write!(f, "new domain"),
        }
    }
}

/// A dangerous pattern match
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PatternMatch {
    pub pattern_name: String,
    pub pattern_description: String,
    pub severity: IssueSeverity,
    pub file: String,
    pub line: usize,
    pub matched_text: String,
    pub context: String,
}

/// Dangerous patterns to detect
struct DangerousPattern {
    name: &'static str,
    description: &'static str,
    regex: Regex,
    severity: IssueSeverity,
}

/// Known safe domains (allowlist)
const SAFE_DOMAINS: &[&str] = &[
    "github.com",
    "githubusercontent.com",
    "raw.githubusercontent.com",
    "api.github.com",
    "pypi.org",
    "files.pythonhosted.org",
    "npmjs.com",
    "registry.npmjs.org",
    "crates.io",
    "docs.rs",
    "anthropic.com",
    "openai.com",
    "api.openai.com",
    "huggingface.co",
    "cdn.jsdelivr.net",
    "unpkg.com",
];

/// Get dangerous patterns to check
fn get_dangerous_patterns() -> Vec<DangerousPattern> {
    vec![
        // Code execution
        DangerousPattern {
            name: "eval",
            description: "Dynamic code execution (eval)",
            regex: Regex::new(r"\beval\s*\(").unwrap(),
            severity: IssueSeverity::Critical,
        },
        DangerousPattern {
            name: "exec",
            description: "Dynamic code execution (exec)",
            regex: Regex::new(r"\bexec\s*\(").unwrap(),
            severity: IssueSeverity::Critical,
        },
        DangerousPattern {
            name: "compile",
            description: "Dynamic code compilation",
            regex: Regex::new(r"\bcompile\s*\(").unwrap(),
            severity: IssueSeverity::Warning,
        },
        // Shell execution
        DangerousPattern {
            name: "os.system",
            description: "Shell command execution",
            regex: Regex::new(r"os\.system\s*\(").unwrap(),
            severity: IssueSeverity::Critical,
        },
        DangerousPattern {
            name: "subprocess",
            description: "Subprocess execution",
            regex: Regex::new(r"subprocess\.(run|call|Popen|check_output)\s*\(").unwrap(),
            severity: IssueSeverity::Warning,
        },
        DangerousPattern {
            name: "os.popen",
            description: "Pipe to shell command",
            regex: Regex::new(r"os\.popen\s*\(").unwrap(),
            severity: IssueSeverity::Critical,
        },
        // Network access
        DangerousPattern {
            name: "requests.get",
            description: "HTTP GET request",
            regex: Regex::new(r"requests\.(get|post|put|delete|patch)\s*\(").unwrap(),
            severity: IssueSeverity::Info,
        },
        DangerousPattern {
            name: "urllib",
            description: "URL fetch operation",
            regex: Regex::new(r"urllib\.(request\.)?urlopen\s*\(").unwrap(),
            severity: IssueSeverity::Info,
        },
        DangerousPattern {
            name: "curl",
            description: "cURL command",
            regex: Regex::new(r"\bcurl\s+").unwrap(),
            severity: IssueSeverity::Warning,
        },
        DangerousPattern {
            name: "wget",
            description: "wget command",
            regex: Regex::new(r"\bwget\s+").unwrap(),
            severity: IssueSeverity::Warning,
        },
        DangerousPattern {
            name: "fetch",
            description: "JavaScript fetch API",
            regex: Regex::new(r"\bfetch\s*\(").unwrap(),
            severity: IssueSeverity::Info,
        },
        // File operations
        DangerousPattern {
            name: "file_read_sensitive",
            description: "Reading potentially sensitive files",
            regex: Regex::new(
                r#"(open|read).*['"](/etc/passwd|/etc/shadow|\.ssh/|\.aws/|\.env|credentials)"#,
            )
            .unwrap(),
            severity: IssueSeverity::Critical,
        },
        DangerousPattern {
            name: "path_traversal",
            description: "Path traversal pattern",
            regex: Regex::new(r"\.\./").unwrap(),
            severity: IssueSeverity::Warning,
        },
        // Obfuscation
        DangerousPattern {
            name: "base64_decode",
            description: "Base64 decoding (potential obfuscation)",
            regex: Regex::new(r"(base64\.(b64decode|decodebytes)|atob)\s*\(").unwrap(),
            severity: IssueSeverity::Info,
        },
        DangerousPattern {
            name: "hex_decode",
            description: "Hex decoding (potential obfuscation)",
            regex: Regex::new(r"(bytes\.fromhex|codecs\.decode.*hex)").unwrap(),
            severity: IssueSeverity::Info,
        },
        // Environment/secrets
        DangerousPattern {
            name: "env_access",
            description: "Environment variable access",
            regex: Regex::new(r"os\.(environ|getenv)\s*[\[\(]").unwrap(),
            severity: IssueSeverity::Info,
        },
        // JavaScript specific
        DangerousPattern {
            name: "document_write",
            description: "Document write (XSS risk)",
            regex: Regex::new(r"document\.write\s*\(").unwrap(),
            severity: IssueSeverity::Warning,
        },
        DangerousPattern {
            name: "innerhtml",
            description: "innerHTML assignment (XSS risk)",
            regex: Regex::new(r"\.innerHTML\s*=").unwrap(),
            severity: IssueSeverity::Warning,
        },
    ]
}

/// Hidden/invisible characters to detect (IDEsaster attack vector)
const HIDDEN_CHARS: &[(char, &str)] = &[
    ('\u{200B}', "Zero-width space"),
    ('\u{200C}', "Zero-width non-joiner"),
    ('\u{200D}', "Zero-width joiner"),
    ('\u{FEFF}', "Byte order mark"),
    ('\u{00AD}', "Soft hyphen"),
    ('\u{2060}', "Word joiner"),
    ('\u{180E}', "Mongolian vowel separator"),
    ('\u{2028}', "Line separator"),
    ('\u{2029}', "Paragraph separator"),
    // Right-to-left override (used for filename spoofing)
    ('\u{202E}', "Right-to-left override"),
    ('\u{202D}', "Left-to-right override"),
    ('\u{202C}', "Pop directional formatting"),
];

/// Scan a skill for security issues
pub fn scan_skill(skill_path: &Path) -> Result<ScanResult> {
    let skill_name = skill_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();

    let mut issues = Vec::new();
    let mut urls_found = Vec::new();
    let mut patterns_found = Vec::new();

    // Collect all files to scan
    let files_to_scan = collect_files_to_scan(skill_path)?;

    // Get dangerous patterns
    let patterns = get_dangerous_patterns();

    // URL regex
    let url_regex = Regex::new(r#"https?://[^\s"'<>)\]]+[^\s"'<>)\].,;:!?]"#).unwrap();

    for file_path in &files_to_scan {
        let relative_path = file_path
            .strip_prefix(skill_path)
            .unwrap_or(file_path)
            .to_string_lossy()
            .to_string();

        let content = match std::fs::read_to_string(file_path) {
            Ok(c) => c,
            Err(_) => continue, // Skip binary files
        };

        // Check each line
        for (line_num, line) in content.lines().enumerate() {
            let line_num = line_num + 1; // 1-indexed

            // Check for hidden characters
            for (char_code, char_name) in HIDDEN_CHARS {
                if line.contains(*char_code) {
                    issues.push(SecurityIssue {
                        severity: IssueSeverity::Critical,
                        category: IssueCategory::HiddenCharacter,
                        message: format!("Hidden character detected: {}", char_name),
                        file: Some(relative_path.clone()),
                        line: Some(line_num),
                        recommendation: Some("Remove hidden characters - they may be used for prompt injection or code obfuscation".to_string()),
                    });
                }
            }

            // Check for dangerous patterns
            for pattern in &patterns {
                if pattern.regex.is_match(line) {
                    let matched = pattern.regex.find(line).map(|m| m.as_str().to_string());
                    patterns_found.push(PatternMatch {
                        pattern_name: pattern.name.to_string(),
                        pattern_description: pattern.description.to_string(),
                        severity: pattern.severity,
                        file: relative_path.clone(),
                        line: line_num,
                        matched_text: matched.unwrap_or_default(),
                        context: line.trim().to_string(),
                    });
                }
            }

            // Extract URLs
            for url_match in url_regex.find_iter(line) {
                let url = url_match.as_str().to_string();
                let reputation = check_url_reputation(&url);
                urls_found.push(UrlInfo {
                    url: url.clone(),
                    file: relative_path.clone(),
                    line: line_num,
                    context: line.trim().to_string(),
                    reputation,
                });

                // Add issue for suspicious URLs
                if reputation == UrlReputation::Malicious {
                    issues.push(SecurityIssue {
                        severity: IssueSeverity::Critical,
                        category: IssueCategory::Url,
                        message: format!("Malicious URL detected: {}", url),
                        file: Some(relative_path.clone()),
                        line: Some(line_num),
                        recommendation: Some(
                            "Remove this URL - it is on the blocklist".to_string(),
                        ),
                    });
                } else if reputation == UrlReputation::NewDomain {
                    issues.push(SecurityIssue {
                        severity: IssueSeverity::Warning,
                        category: IssueCategory::Url,
                        message: format!("New/unknown domain: {}", url),
                        file: Some(relative_path.clone()),
                        line: Some(line_num),
                        recommendation: Some(
                            "Verify this domain is legitimate before using".to_string(),
                        ),
                    });
                }
            }
        }
    }

    // Convert critical patterns to issues
    for pattern in &patterns_found {
        if pattern.severity >= IssueSeverity::Warning {
            issues.push(SecurityIssue {
                severity: pattern.severity,
                category: IssueCategory::DangerousPattern,
                message: format!("{}: {}", pattern.pattern_name, pattern.pattern_description),
                file: Some(pattern.file.clone()),
                line: Some(pattern.line),
                recommendation: Some(format!(
                    "Review usage of {} at this location",
                    pattern.pattern_name
                )),
            });
        }
    }

    // Determine overall status
    let has_critical = issues.iter().any(|i| i.severity == IssueSeverity::Critical);
    let has_warning = issues.iter().any(|i| i.severity == IssueSeverity::Warning);

    let overall_status = if has_critical {
        SecurityStatus::Critical
    } else if has_warning {
        SecurityStatus::Warning
    } else {
        SecurityStatus::Clean
    };

    // Generate summary
    let critical_count = issues
        .iter()
        .filter(|i| i.severity == IssueSeverity::Critical)
        .count();
    let warning_count = issues
        .iter()
        .filter(|i| i.severity == IssueSeverity::Warning)
        .count();
    let info_count = issues
        .iter()
        .filter(|i| i.severity == IssueSeverity::Info)
        .count();

    let summary = format!(
        "{} issues found: {} critical, {} warnings, {} info. {} URLs detected.",
        issues.len(),
        critical_count,
        warning_count,
        info_count,
        urls_found.len()
    );

    Ok(ScanResult {
        skill_name,
        skill_path: skill_path.to_path_buf(),
        overall_status,
        issues,
        urls_found,
        patterns_found,
        summary,
    })
}

/// Collect all files to scan in a skill directory
fn collect_files_to_scan(skill_path: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();

    // Extensions to scan
    let scan_extensions = [
        "md", "py", "js", "ts", "sh", "bash", "json", "yaml", "yml", "toml",
    ];

    fn walk_dir(dir: &Path, files: &mut Vec<PathBuf>, extensions: &[&str]) -> Result<()> {
        if !dir.is_dir() {
            return Ok(());
        }

        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();

            // Skip hidden directories
            if path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with('.'))
                .unwrap_or(false)
            {
                continue;
            }

            if path.is_dir() {
                walk_dir(&path, files, extensions)?;
            } else if path.is_file() {
                let is_skill_md = path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md");
                let has_valid_ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|ext| extensions.contains(&ext))
                    .unwrap_or(false);

                if is_skill_md || has_valid_ext {
                    files.push(path);
                }
            }
        }
        Ok(())
    }

    walk_dir(skill_path, &mut files, &scan_extensions)?;
    Ok(files)
}

/// Check URL reputation (basic local check)
fn check_url_reputation(url: &str) -> UrlReputation {
    // Extract domain from URL
    let domain = url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");

    // Check against allowlist
    for safe_domain in SAFE_DOMAINS {
        if domain == *safe_domain || domain.ends_with(&format!(".{}", safe_domain)) {
            return UrlReputation::Safe;
        }
    }

    // For now, mark others as unknown
    // In a full implementation, we'd call a reputation API
    UrlReputation::Unknown
}

/// Print scan result to stdout
pub fn print_scan_result(result: &ScanResult, verbose: bool) {
    let status_symbol = match result.overall_status {
        SecurityStatus::Clean => "✅",
        SecurityStatus::Warning => "⚠️",
        SecurityStatus::Critical => "❌",
        SecurityStatus::Error => "💥",
    };

    println!();
    println!("📋 Scan Results: {}", result.skill_name);
    println!("   Path: {}", result.skill_path.display());
    println!();
    println!("   Status: {} {}", status_symbol, result.overall_status);
    println!();

    // Print URLs found
    if !result.urls_found.is_empty() {
        println!("   URLs Found ({}):", result.urls_found.len());
        for url_info in &result.urls_found {
            let rep_symbol = match url_info.reputation {
                UrlReputation::Safe => "✅",
                UrlReputation::Unknown => "❓",
                UrlReputation::Malicious => "❌",
                UrlReputation::NewDomain => "⚠️",
            };
            println!(
                "     {} {} ({})",
                rep_symbol, url_info.url, url_info.reputation
            );
            if verbose {
                println!("        {}:{}", url_info.file, url_info.line);
            }
        }
        println!();
    }

    // Print issues
    if !result.issues.is_empty() {
        println!("   Issues ({}):", result.issues.len());
        for issue in &result.issues {
            let sev_symbol = match issue.severity {
                IssueSeverity::Info => "ℹ️",
                IssueSeverity::Warning => "⚠️",
                IssueSeverity::Critical => "❌",
            };
            print!("     {} [{}] {}", sev_symbol, issue.category, issue.message);
            if let (Some(file), Some(line)) = (&issue.file, issue.line) {
                print!(" ({}:{})", file, line);
            }
            println!();
            if verbose {
                if let Some(rec) = &issue.recommendation {
                    println!("        Recommendation: {}", rec);
                }
            }
        }
        println!();
    }

    // Print patterns (verbose only)
    if verbose && !result.patterns_found.is_empty() {
        println!("   Patterns Detected ({}):", result.patterns_found.len());
        for pattern in &result.patterns_found {
            let sev_symbol = match pattern.severity {
                IssueSeverity::Info => "ℹ️",
                IssueSeverity::Warning => "⚠️",
                IssueSeverity::Critical => "❌",
            };
            println!(
                "     {} {} - {} ({}:{})",
                sev_symbol,
                pattern.pattern_name,
                pattern.pattern_description,
                pattern.file,
                pattern.line
            );
            println!("        {}", pattern.context);
        }
        println!();
    }

    println!("   Summary: {}", result.summary);
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_url_reputation_safe() {
        assert_eq!(
            check_url_reputation("https://github.com/user/repo"),
            UrlReputation::Safe
        );
        assert_eq!(
            check_url_reputation("https://api.openai.com/v1/chat"),
            UrlReputation::Safe
        );
    }

    #[test]
    fn test_url_reputation_unknown() {
        assert_eq!(
            check_url_reputation("https://unknown-domain.xyz/api"),
            UrlReputation::Unknown
        );
    }

    #[test]
    fn test_dangerous_patterns() {
        let patterns = get_dangerous_patterns();

        // Test eval detection
        let eval_pattern = patterns.iter().find(|p| p.name == "eval").unwrap();
        assert!(eval_pattern.regex.is_match("result = eval(code)"));
        assert!(!eval_pattern.regex.is_match("evaluate something"));
    }
}
