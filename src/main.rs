use clap::{Parser, ValueEnum};
use render_layout_lint::models::load_config;
use render_layout_lint::run_audit;
use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum OutputFormat {
    Text,
    Json,
    Github,
    Md,
}

#[derive(Debug, Parser)]
#[command(
    name = "render-layout-lint",
    version,
    about = "Fast single-binary CI visual & structural layout linter for Markdown, SVG, HTML, and figures."
)]
struct Cli {
    /// Target repository or directory root to audit.
    #[arg(default_value = ".")]
    path: PathBuf,

    /// Output format (`github` emits GitHub Actions annotations).
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    format: OutputFormat,

    /// Directory to write `report.json` and `report.md`.
    #[arg(long)]
    report_dir: Option<PathBuf>,

    /// Skip headless Chrome/Chromium SVG & HTML DOM geometry checks.
    #[arg(long)]
    no_browser: bool,

    /// Skip HTML/GFM page rendering checks while keeping SVG checks.
    #[arg(long, alias = "no-renderlint")]
    no_html_pages: bool,

    /// Fail if no Chrome/Chromium binary is available.
    #[arg(long)]
    require_browser: bool,

    /// Treat WCAG contrast checks strictly when enabled.
    #[arg(long)]
    strict_contrast: bool,

    /// Exit 1 on warnings as well as errors.
    #[arg(long)]
    fail_on_warn: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if !cli.path.is_dir() {
        eprintln!(
            "render-layout-lint: directory not found: {}",
            cli.path.display()
        );
        return ExitCode::from(2);
    }

    let mut cfg = load_config(&cli.path);
    if cli.no_browser {
        cfg.browser_checks = false;
    }
    if cli.no_html_pages {
        cfg.check_html_pages = false;
    }
    if cli.strict_contrast {
        cfg.strict_contrast = true;
    }

    let report = run_audit(
        &cli.path,
        &cfg,
        cli.report_dir.as_deref(),
        cli.require_browser,
    );

    if let Ok(summary_path) = env::var("GITHUB_STEP_SUMMARY") {
        if let Ok(mut fh) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(summary_path)
        {
            let _ = fh.write_all(report.to_markdown_summary().as_bytes());
        }
    }

    let dir_name = std::fs::canonicalize(&cli.path)
        .ok()
        .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| ".".to_owned());

    match cli.format {
        OutputFormat::Json => println!("{}", report.to_json()),
        OutputFormat::Md => print!("{}", report.to_markdown_summary()),
        OutputFormat::Github => {
            for f in &report.findings {
                println!("{}", f.format_github());
            }
            let status = if report.ok() { "PASSED" } else { "FAILED" };
            println!(
                "render-layout-lint {status} in {}ms: md={}, svg={}, html={}, img={} | errors={}, warnings={}",
                report.elapsed_ms,
                report.scanned_markdown,
                report.scanned_svg,
                report.scanned_html,
                report.scanned_images,
                report.error_count(),
                report.warning_count()
            );
        }
        OutputFormat::Text => {
            for f in &report.findings {
                println!("{}", f.format_text());
            }
            let status = if report.ok() { "PASSED" } else { "FAILED" };
            println!(
                "render-layout-lint {status} ({dir_name}, {}ms): md={}, svg={}, html={}, img={} | errors={}, warnings={}",
                report.elapsed_ms,
                report.scanned_markdown,
                report.scanned_svg,
                report.scanned_html,
                report.scanned_images,
                report.error_count(),
                report.warning_count()
            );
        }
    }

    if !report.ok() || (cli.fail_on_warn && report.warning_count() > 0) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
