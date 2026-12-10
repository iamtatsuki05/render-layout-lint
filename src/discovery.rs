use crate::models::{AuditConfig, Finding};
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use walkdir::WalkDir;

#[derive(Debug, Default)]
pub struct DiscoveredFiles {
    pub markdown: Vec<PathBuf>,
    pub svg: Vec<PathBuf>,
    pub html: Vec<PathBuf>,
    pub raster: Vec<PathBuf>,
}

fn build_globset(patterns: &[String]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        if let Ok(g) = Glob::new(pat) {
            builder.add(g);
        }
        if let Some(stripped) = pat.strip_prefix("**/") {
            if let Ok(g2) = Glob::new(stripped) {
                builder.add(g2);
            }
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

pub fn filter_findings(findings: Vec<Finding>, config: &AuditConfig) -> Vec<Finding> {
    let wildcard_set = config
        .ignore_paths
        .get("*")
        .map(|v| build_globset(v))
        .unwrap_or_else(GlobSet::empty);

    let rule_sets: std::collections::HashMap<&str, GlobSet> = config
        .ignore_paths
        .iter()
        .map(|(k, v)| (k.as_str(), build_globset(v)))
        .collect();

    findings
        .into_iter()
        .filter(|f| {
            if config.ignore_rules.contains(&f.rule) {
                return false;
            }
            if wildcard_set.is_match(&f.path) {
                return false;
            }
            if let Some(gs) = rule_sets.get(f.rule.as_str()) {
                if gs.is_match(&f.path) {
                    return false;
                }
            }
            true
        })
        .collect()
}

fn list_repo_relative_paths(root: &Path) -> Vec<String> {
    if root.join(".git").exists() {
        // Prefer tracked/staged files (`git ls-files -z`) so local untracked scratch dumps are ignored,
        // falling back to `--others --exclude-standard` only if the git index is completely empty.
        for args in [
            vec!["ls-files", "-z"],
            vec![
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
        ] {
            if let Ok(out) = Command::new("git").arg("-C").arg(root).args(&args).output() {
                if out.status.success() {
                    let raw = String::from_utf8_lossy(&out.stdout);
                    let mut set = BTreeSet::new();
                    for entry in raw.split('\0') {
                        if !entry.is_empty() {
                            set.insert(entry.to_owned());
                        }
                    }
                    if !set.is_empty() {
                        return set.into_iter().collect();
                    }
                }
            }
        }
    }

    let mut set = BTreeSet::new();
    for entry in WalkDir::new(root)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entry.file_type().is_file() {
            if let Ok(rel) = entry.path().strip_prefix(root) {
                let posix = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                set.insert(posix);
            }
        }
    }
    set.into_iter().collect()
}

pub fn discover_files(root: &Path, config: &AuditConfig) -> DiscoveredFiles {
    let exclude_set = build_globset(&config.exclude);
    let mut out = DiscoveredFiles::default();

    for rel in list_repo_relative_paths(root) {
        if exclude_set.is_match(&rel) {
            continue;
        }
        let full = root.join(&rel);
        let Ok(meta) = full.symlink_metadata() else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let ext = full
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "md" => out.markdown.push(full),
            "svg" => out.svg.push(full),
            "html" | "htm" => out.html.push(full),
            "png" | "jpg" | "jpeg" | "webp" | "gif" => out.raster.push(full),
            _ => {}
        }
    }
    out
}
