pub mod browser_checks;
pub mod discovery;
pub mod image_checks;
pub mod markdown_checks;
pub mod models;

use browser_checks::{check_svg_xml_and_links, find_chrome_binary, run_unified_chrome_audit};
use discovery::{discover_files, filter_findings};
use image_checks::check_raster_images;
use markdown_checks::check_markdown_files;
use models::{AuditConfig, AuditReport, Finding};
use std::fs;
use std::path::Path;
use std::time::Instant;

pub fn run_audit(
    root: &Path,
    config: &AuditConfig,
    report_dir: Option<&Path>,
    require_browser: bool,
) -> AuditReport {
    let t0 = Instant::now();
    let resolved_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let files = discover_files(&resolved_root, config);

    // Run Layer 1 (Markdown), Layer 2a (SVG XML), and Layer 3 (Raster images) concurrently!
    let ((md_findings, (svg_xml_findings, valid_svgs)), img_findings) = rayon::join(
        || {
            rayon::join(
                || check_markdown_files(&files.markdown, &resolved_root),
                || check_svg_xml_and_links(&files.svg, &resolved_root),
            )
        },
        || check_raster_images(&files.raster, &resolved_root, config),
    );

    let mut all_findings =
        Vec::with_capacity(md_findings.len() + svg_xml_findings.len() + img_findings.len() + 8);
    all_findings.extend(md_findings);
    all_findings.extend(svg_xml_findings);

    let mut browser_engine = "none".to_owned();
    if config.browser_checks {
        if let Some(chrome_bin) = find_chrome_binary() {
            browser_engine = chrome_bin
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("chromium")
                .to_owned();
            let dom_findings = run_unified_chrome_audit(
                &valid_svgs,
                &files.markdown,
                &files.html,
                &resolved_root,
                &chrome_bin,
                config,
            );
            all_findings.extend(dom_findings);
        } else if require_browser {
            all_findings.push(Finding::error(
                "env/missing-browser",
                ".",
                None,
                "Headless Chrome / Chromium binary not found while `--require-browser` was requested.",
                Some("Install `google-chrome` / `chromium` or set `CHROME_BIN`."),
            ));
        }
    }

    all_findings.extend(img_findings);

    let filtered = filter_findings(all_findings, config);
    let elapsed_ms = t0.elapsed().as_millis();

    let report = AuditReport {
        root: resolved_root.to_string_lossy().into_owned(),
        scanned_markdown: files.markdown.len(),
        scanned_svg: files.svg.len(),
        scanned_html: files.html.len(),
        scanned_images: files.raster.len(),
        browser_engine,
        elapsed_ms,
        findings: filtered,
    };

    if let Some(dir) = report_dir {
        if fs::create_dir_all(dir).is_ok() {
            let _ = fs::write(dir.join("report.json"), report.to_json());
            let _ = fs::write(dir.join("report.md"), report.to_markdown_summary());
        }
    }

    report
}
