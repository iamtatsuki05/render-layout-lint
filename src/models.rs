use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub rule: String,
    pub severity: Severity,
    pub path: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Finding {
    pub fn error(
        rule: impl Into<String>,
        path: impl Into<String>,
        line: Option<usize>,
        message: impl Into<String>,
        fix: Option<&str>,
    ) -> Self {
        Self {
            rule: rule.into(),
            severity: Severity::Error,
            path: path.into(),
            message: message.into(),
            line,
            fix: fix.map(str::to_owned),
        }
    }

    pub fn warning(
        rule: impl Into<String>,
        path: impl Into<String>,
        line: Option<usize>,
        message: impl Into<String>,
        fix: Option<&str>,
    ) -> Self {
        Self {
            rule: rule.into(),
            severity: Severity::Warning,
            path: path.into(),
            message: message.into(),
            line,
            fix: fix.map(str::to_owned),
        }
    }

    pub fn format_text(&self) -> String {
        let loc = match self.line {
            Some(ln) => format!("{}:{ln}", self.path),
            None => self.path.clone(),
        };
        let icon = match self.severity {
            Severity::Error => "ERROR",
            Severity::Warning => "WARN ",
        };
        let base = format!("[{icon}] {:<26} {loc} — {}", self.rule, self.message);
        match &self.fix {
            Some(fix) => format!("{base}\n         fix: {fix}"),
            None => base,
        }
    }

    pub fn format_github(&self) -> String {
        let level = self.severity.as_str();
        let mut attrs = vec![
            format!("file={}", self.path),
            format!("title={}", self.rule),
        ];
        if let Some(ln) = self.line {
            attrs.push(format!("line={ln}"));
        }
        let esc = |s: &str| {
            s.replace('%', "%25")
                .replace('\r', "%0D")
                .replace('\n', "%0A")
        };
        let mut msg = esc(&self.message);
        if let Some(fix) = &self.fix {
            msg = format!("{msg} (Fix: {})", esc(fix));
        }
        format!("::{level} {}::{msg}", attrs.join(","))
    }
}

pub const DEFAULT_EXCLUDES: &[&str] = &[
    "node_modules/**",
    "**/node_modules/**",
    "**/.venv/**",
    "**/venv/**",
    "**/.tox/**",
    "**/.mypy_cache/**",
    "**/.pytest_cache/**",
    "**/.ruff_cache/**",
    "**/__pycache__/**",
    "**/site-packages/**",
    "external/**",
    "**/external/**",
    "third_party/**",
    "**/third_party/**",
    "vendor/**",
    "**/vendor/**",
    "prior-work/**",
    "**/prior-work/**",
    "dist/**",
    "build/**",
    "target/**",
    "**/target/**",
    "**/_build/**",
    "storybook-static/**",
    ".claude/**",
    ".codex/**",
    ".cursor/**",
    ".copilot/**",
    ".gemini/**",
    ".grok/**",
    ".hermes/**",
    ".openclaw/**",
    ".agent/**",
    ".audit/**",
    ".renderlint/**",
    ".render-layout-report/**",
    "paper/papers/**",
    "**/papers/**",
];

#[derive(Debug, Clone)]
pub struct AuditConfig {
    pub exclude: Vec<String>,
    pub ignore_rules: HashSet<String>,
    pub ignore_paths: HashMap<String, Vec<String>>,
    pub browser_checks: bool,
    pub check_html_pages: bool,
    pub strict_contrast: bool,
    pub check_plot_edges: bool,
    pub svg_edge_tolerance_px: f64,
    pub svg_card_tolerance_px: f64,
    pub svg_overlap_min_px: f64,
    pub html_entrypoints: Vec<String>,
    pub markdown_render_targets: Vec<String>,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            exclude: DEFAULT_EXCLUDES.iter().map(|s| (*s).to_owned()).collect(),
            ignore_rules: HashSet::new(),
            ignore_paths: HashMap::new(),
            browser_checks: true,
            check_html_pages: true,
            strict_contrast: false,
            check_plot_edges: true,
            svg_edge_tolerance_px: 2.5,
            svg_card_tolerance_px: 3.5,
            svg_overlap_min_px: 3.0,
            html_entrypoints: Vec::new(),
            markdown_render_targets: Vec::new(),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct RawConfig {
    exclude: Option<Vec<String>>,
    ignore_rules: Option<Vec<String>>,
    ignore_paths: Option<HashMap<String, Vec<String>>>,
    browser_checks: Option<bool>,
    use_renderlint: Option<bool>,
    check_html_pages: Option<bool>,
    strict_contrast: Option<bool>,
    check_plot_edges: Option<bool>,
    svg_edge_tolerance_px: Option<f64>,
    svg_card_tolerance_px: Option<f64>,
    svg_overlap_min_px: Option<f64>,
    html_entrypoints: Option<Vec<String>>,
    markdown_render_targets: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct PyProject {
    tool: Option<HashMap<String, toml::Value>>,
}

pub fn load_config(root: &Path) -> AuditConfig {
    let mut cfg = AuditConfig::default();
    let dedicated = root.join(".render-layout.toml");
    let pyproject = root.join("pyproject.toml");

    let raw: Option<RawConfig> = if dedicated.is_file() {
        fs::read_to_string(&dedicated)
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
    } else if pyproject.is_file() {
        fs::read_to_string(&pyproject)
            .ok()
            .and_then(|s| toml::from_str::<PyProject>(&s).ok())
            .and_then(|pp| pp.tool)
            .and_then(|mut t| t.remove("render-layout-lint"))
            .and_then(|v| v.try_into().ok())
    } else {
        None
    };

    if let Some(r) = raw {
        if let Some(ex) = r.exclude {
            cfg.exclude.extend(ex);
        }
        if let Some(ir) = r.ignore_rules {
            cfg.ignore_rules.extend(ir);
        }
        if let Some(ip) = r.ignore_paths {
            cfg.ignore_paths = ip;
        }
        if let Some(v) = r.browser_checks {
            cfg.browser_checks = v;
        }
        if let Some(v) = r.check_html_pages.or(r.use_renderlint) {
            cfg.check_html_pages = v;
        }
        if let Some(v) = r.strict_contrast {
            cfg.strict_contrast = v;
        }
        if let Some(v) = r.check_plot_edges {
            cfg.check_plot_edges = v;
        }
        if let Some(v) = r.svg_edge_tolerance_px {
            cfg.svg_edge_tolerance_px = v;
        }
        if let Some(v) = r.svg_card_tolerance_px {
            cfg.svg_card_tolerance_px = v;
        }
        if let Some(v) = r.svg_overlap_min_px {
            cfg.svg_overlap_min_px = v;
        }
        if let Some(v) = r.html_entrypoints {
            cfg.html_entrypoints = v;
        }
        if let Some(v) = r.markdown_render_targets {
            cfg.markdown_render_targets = v;
        }
    }
    cfg
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditCounts {
    pub markdown: usize,
    pub svg: usize,
    pub html: usize,
    pub images: usize,
    pub errors: usize,
    pub warnings: usize,
}

#[derive(Debug, Clone)]
pub struct AuditReport {
    pub root: String,
    pub scanned_markdown: usize,
    pub scanned_svg: usize,
    pub scanned_html: usize,
    pub scanned_images: usize,
    pub browser_engine: String,
    pub elapsed_ms: u128,
    pub findings: Vec<Finding>,
}

impl AuditReport {
    pub fn error_count(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Warning)
            .count()
    }

    pub fn ok(&self) -> bool {
        self.error_count() == 0
    }

    pub fn to_json(&self) -> String {
        #[derive(Serialize)]
        struct JsonOut<'a> {
            root: &'a str,
            ok: bool,
            elapsed_ms: u128,
            counts: AuditCounts,
            browser_engine: &'a str,
            findings: &'a [Finding],
        }
        let out = JsonOut {
            root: &self.root,
            ok: self.ok(),
            elapsed_ms: self.elapsed_ms,
            counts: AuditCounts {
                markdown: self.scanned_markdown,
                svg: self.scanned_svg,
                html: self.scanned_html,
                images: self.scanned_images,
                errors: self.error_count(),
                warnings: self.warning_count(),
            },
            browser_engine: &self.browser_engine,
            findings: &self.findings,
        };
        serde_json::to_string_pretty(&out).unwrap_or_else(|_| "{}".to_owned())
    }

    pub fn to_markdown_summary(&self) -> String {
        let status = if self.ok() { "PASSED" } else { "FAILED" };
        let mut lines = vec![
            format!("## Render & Layout Audit: {status}"),
            String::new(),
            format!("- **Markdown files checked**: `{}`", self.scanned_markdown),
            format!("- **SVG diagrams checked**: `{}`", self.scanned_svg),
            format!("- **HTML pages checked**: `{}`", self.scanned_html),
            format!(
                "- **Raster images/GIFs checked**: `{}`",
                self.scanned_images
            ),
            format!(
                "- **Browser engine**: `{}` (`{} ms`)",
                self.browser_engine, self.elapsed_ms
            ),
            format!(
                "- **Errors**: `{}` | **Warnings**: `{}`",
                self.error_count(),
                self.warning_count()
            ),
        ];
        if !self.findings.is_empty() {
            lines.push(String::new());
            lines.push("| Severity | Rule | Location | Detail |".to_owned());
            lines.push("| :--- | :--- | :--- | :--- |".to_owned());
            for f in self.findings.iter().take(100) {
                let loc = match f.line {
                    Some(ln) => format!("`{}:{ln}`", f.path),
                    None => format!("`{}`", f.path),
                };
                let msg = f.message.replace('|', "\\|").replace('\n', " ");
                lines.push(format!(
                    "| `{}` | `{}` | {loc} | {msg} |",
                    f.severity.as_str(),
                    f.rule
                ));
            }
        }
        lines.join("\n") + "\n"
    }
}
