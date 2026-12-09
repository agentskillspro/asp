//! What a skill needs in order to run.
//!
//! Two different things wear the word "dependency" here, and conflating them is
//! how `deps` ended up reporting nothing useful:
//!
//! - **Runtime dependencies** — the python packages and command-line tools a
//!   skill's scripts reach for. Detected by reading the scripts, so every skill
//!   that ships one has them. This is what kungfu's `detect_dependencies` finds
//!   (`src/skill.rs` in <https://github.com/agentskillspro/kungfu>, MIT), and
//!   the heuristics are ported from there.
//! - **Skill dependencies** — other skills this one expects to be installed,
//!   declared as `dependencies:` in the SKILL.md frontmatter. Nothing generates
//!   these automatically; an author writes them.
//!
//! Both end up in the install receipt, prefixed so they stay distinguishable:
//! `python:requests`, `system:jq`, `skill:contract-review`.

use std::collections::BTreeSet;
use std::path::Path;

/// Python modules that ship with the interpreter, so importing one says nothing
/// about what has to be installed.
const PYTHON_STDLIB: &[&str] = &[
    "abc",
    "argparse",
    "ast",
    "asyncio",
    "base64",
    "collections",
    "contextlib",
    "copy",
    "csv",
    "dataclasses",
    "datetime",
    "decimal",
    "difflib",
    "enum",
    "functools",
    "glob",
    "gzip",
    "hashlib",
    "heapq",
    "html",
    "http",
    "importlib",
    "inspect",
    "io",
    "itertools",
    "json",
    "logging",
    "math",
    "mimetypes",
    "multiprocessing",
    "operator",
    "os",
    "pathlib",
    "pickle",
    "platform",
    "pprint",
    "queue",
    "random",
    "re",
    "shutil",
    "signal",
    "socket",
    "sqlite3",
    "statistics",
    "string",
    "struct",
    "subprocess",
    "sys",
    "tempfile",
    "textwrap",
    "threading",
    "time",
    "traceback",
    "typing",
    "unittest",
    "urllib",
    "uuid",
    "warnings",
    "weakref",
    "xml",
    "zipfile",
    "zlib",
];

/// Command-line tools worth reporting when a shell script calls one.
///
/// A deliberately short list of things that are commonly absent. Reporting every
/// binary a script touches would bury `ffmpeg` under `ls` and `cat`.
const TOOLS: &[&str] = &[
    "curl",
    "wget",
    "jq",
    "yq",
    "awk",
    "sed",
    "git",
    "docker",
    "kubectl",
    "aws",
    "gcloud",
    "az",
    "terraform",
    "ansible",
    "ffmpeg",
    "convert",
    "pdftk",
    "node",
    "npm",
    "yarn",
    "python",
    "python3",
    "pip",
    "pip3",
    "ruby",
    "gem",
    "go",
    "cargo",
    "java",
    "mvn",
    "gradle",
    "psql",
    "mysql",
    "sqlite3",
];

/// Everything a skill directory declares or implies it needs.
pub fn scan(dir: &Path) -> Vec<String> {
    let mut found = BTreeSet::new();

    if let Ok(body) = std::fs::read_to_string(dir.join("SKILL.md")) {
        for s in declared_skills(&body) {
            found.insert(format!("skill:{s}"));
        }
    }
    walk(dir, &mut found);

    found.into_iter().collect()
}

/// Skills named in the frontmatter's `dependencies:` list.
///
/// Three shapes are accepted, because all three exist in the wild:
///
/// ```yaml
/// dependencies: [contract-review, redline]     # inline
/// dependencies:
///   - contract-review                          # bare list — what people write
///   - name: contract-review                    # mapping — what kungfu requires
///     version: "^1.0"
/// ```
///
/// The mapping form is the one to prefer when publishing anywhere a kungfu
/// server will load the skill: kungfu deserialises this field into a struct with
/// `name`/`version`/`optional`, and refuses to load a skill whose entries are
/// bare strings. Accepting only the bare form here would have quietly encouraged
/// authors to write something kungfu rejects.
fn declared_skills(body: &str) -> Vec<String> {
    let Some(rest) = body.strip_prefix("---") else {
        return Vec::new();
    };
    let Some(end) = rest.find("\n---") else {
        return Vec::new();
    };
    let fm = &rest[..end];

    let mut lines = fm.lines();
    let Some(head) = lines.find(|l| l.trim_start().starts_with("dependencies:")) else {
        return Vec::new();
    };
    let inline = head.split_once(':').map(|x| x.1.trim()).unwrap_or("");

    if inline.starts_with('[') {
        return inline
            .trim_start_matches('[')
            .trim_end_matches(']')
            .split(',')
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }

    let indent = head.len() - head.trim_start().len();
    let mut out = Vec::new();
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let this = line.len() - line.trim_start().len();
        if this <= indent {
            break; // back to sibling keys
        }
        let item = line.trim().trim_start_matches('-').trim();
        if item.is_empty() {
            continue;
        }
        // A mapping entry: take `name:` and ignore the sibling keys that follow
        // it (`version:`, `optional:`), which describe the dependency rather
        // than naming another one.
        if let Some((key, value)) = item.split_once(':') {
            if key.trim() == "name" {
                out.push(
                    value
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'')
                        .to_string(),
                );
            }
            continue;
        }
        out.push(item.trim_matches('"').trim_matches('\'').to_string());
    }
    out
}

fn walk(dir: &Path, found: &mut BTreeSet<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            walk(&path, found);
            continue;
        }
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue; // binary, or unreadable — nothing to parse either way
        };
        match path.extension().and_then(|e| e.to_str()) {
            Some("py") => python_imports(&content, found),
            Some("sh") | Some("bash") => shell_tools(&content, found),
            _ => {
                // Honour a shebang: plenty of skill scripts have no extension.
                if content.starts_with("#!") {
                    let first = content.lines().next().unwrap_or("");
                    if first.contains("python") {
                        python_imports(&content, found);
                    } else if first.contains("sh") {
                        shell_tools(&content, found);
                    }
                }
            }
        }
    }
}

fn python_imports(content: &str, found: &mut BTreeSet<String>) {
    for line in content.lines() {
        // Only top-level imports — note this checks the raw line, before any
        // trimming. An indented import sits inside a function or a try/except
        // fallback, which is usually optional by design, and reporting it as a
        // hard requirement would send people installing things they do not need.
        let modules: Vec<&str> = if let Some(rest) = line.strip_prefix("import ") {
            rest.split(',')
                .filter_map(|p| p.split_whitespace().next())
                .collect()
        } else if let Some(rest) = line.strip_prefix("from ") {
            rest.split_whitespace().take(1).collect()
        } else {
            continue;
        };

        for m in modules {
            let root = m.split('.').next().unwrap_or(m);
            // A relative import is the skill's own code, not a dependency.
            if root.is_empty() || m.starts_with('.') || PYTHON_STDLIB.contains(&root) {
                continue;
            }
            found.insert(format!("python:{root}"));
        }
    }
}

fn shell_tools(content: &str, found: &mut BTreeSet<String>) {
    for tool in TOOLS {
        let called = content.contains(&format!("{tool} "))
            || content.contains(&format!("$({tool}"))
            || content.contains(&format!("`{tool}"))
            || content.contains(&format!("| {tool}"));
        if called {
            found.insert(format!("system:{tool}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    #[test]
    fn python_imports_are_found_and_stdlib_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "SKILL.md", "---\nname: x\n---\n");
        write(
            tmp.path(),
            "scripts/run.py",
            "import os\nimport requests\nfrom pandas import DataFrame\nimport json, httpx\n",
        );
        let deps = scan(tmp.path());
        assert!(deps.contains(&"python:requests".to_string()), "{deps:?}");
        assert!(deps.contains(&"python:pandas".to_string()), "{deps:?}");
        assert!(deps.contains(&"python:httpx".to_string()), "{deps:?}");
        // os and json ship with the interpreter; reporting them is noise.
        assert!(
            !deps.iter().any(|d| d == "python:os" || d == "python:json"),
            "{deps:?}"
        );
    }

    #[test]
    fn an_indented_import_is_ignored() {
        // Inside a try/except it is an optional fallback, not a requirement.
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "SKILL.md", "---\nname: x\n---\n");
        write(
            tmp.path(),
            "a.py",
            "try:\n    import ujson\nexcept ImportError:\n    pass\n",
        );
        assert!(scan(tmp.path()).is_empty());
    }

    #[test]
    fn shell_tools_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "SKILL.md", "---\nname: x\n---\n");
        write(
            tmp.path(),
            "go.sh",
            "#!/bin/bash\ncurl -s $URL | jq .items\n",
        );
        let deps = scan(tmp.path());
        assert!(deps.contains(&"system:curl".to_string()), "{deps:?}");
        assert!(deps.contains(&"system:jq".to_string()), "{deps:?}");
    }

    #[test]
    fn a_shebang_is_honoured_when_there_is_no_extension() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "SKILL.md", "---\nname: x\n---\n");
        write(
            tmp.path(),
            "bin/tool",
            "#!/usr/bin/env python3\nimport boto3\n",
        );
        assert!(scan(tmp.path()).contains(&"python:boto3".to_string()));
    }

    #[test]
    fn declared_skill_dependencies_are_read_in_both_yaml_shapes() {
        let inline = "---\nname: x\ndependencies: [contract-review, redline]\n---\nbody";
        assert_eq!(declared_skills(inline), vec!["contract-review", "redline"]);

        let block =
            "---\nname: x\ndependencies:\n  - contract-review\n  - redline\nversion: 1\n---\nbody";
        assert_eq!(declared_skills(block), vec!["contract-review", "redline"]);

        // The mapping form kungfu actually requires. Reading only bare strings
        // would report no dependencies for every skill written the way kungfu
        // will accept.
        let mapping = "---\nname: x\ndependencies:\n  - name: contract-review\n    version: \"^1.0\"\n  - name: redline\n    optional: true\n---\nbody";
        assert_eq!(declared_skills(mapping), vec!["contract-review", "redline"]);

        // Must stop at the next key rather than swallowing it.
        assert!(!declared_skills(block).contains(&"version: 1".to_string()));

        assert!(declared_skills("no frontmatter").is_empty());
        assert!(declared_skills("---\nname: x\n---\nbody").is_empty());
    }

    #[test]
    fn declared_skills_are_prefixed_so_they_stay_distinguishable() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "SKILL.md",
            "---\nname: x\ndependencies: [redline]\n---\n",
        );
        assert!(scan(tmp.path()).contains(&"skill:redline".to_string()));
    }
}
