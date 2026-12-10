"""CLI entrypoint and full 3-layer audit orchestrator."""

from __future__ import annotations

import argparse
import os
import sys
from pathlib import Path

from render_layout_lint.browser_checks import (
    check_svg_geometry_in_chrome,
    check_svg_xml_and_links,
    find_chrome_binary,
    run_renderlint_audit,
)
from render_layout_lint.discovery import discover_files, filter_findings
from render_layout_lint.image_checks import check_raster_images
from render_layout_lint.markdown_checks import check_markdown_files
from render_layout_lint.models import AuditConfig, AuditReport, Finding, Severity, load_config


def run_audit(
    root: Path,
    config: AuditConfig | None = None,
    report_dir: Path | None = None,
    require_browser: bool = False,
) -> AuditReport:
    resolved_root = root.resolve()
    cfg = config if config is not None else load_config(resolved_root)
    files = discover_files(resolved_root, cfg)

    all_findings: list[Finding] = []
    # Layer 1: Markdown AST, tables, fences, math, ASCII boxes, local assets
    all_findings.extend(check_markdown_files(files.markdown, resolved_root))

    # Layer 2a: SVG XML & hrefs
    svg_xml_findings, valid_svgs = check_svg_xml_and_links(files.svg, resolved_root)
    all_findings.extend(svg_xml_findings)

    # Layer 2b: Browser rendered geometry (SVG bounding boxes + renderlint on GFM/HTML)
    browser_engine = "none"
    renderlint_ran = False
    if cfg.browser_checks:
        chrome_bin = find_chrome_binary()
        if chrome_bin is not None:
            browser_engine = Path(chrome_bin).name
            all_findings.extend(check_svg_geometry_in_chrome(valid_svgs, resolved_root, chrome_bin, cfg))
        elif require_browser:
            all_findings.append(
                Finding(
                    rule="env/missing-browser",
                    severity=Severity.ERROR,
                    path=".",
                    message="Headless Chrome / Chromium binary not found while `--require-browser` was requested.",
                )
            )
        rl_findings, renderlint_ran = run_renderlint_audit(files.markdown, files.html, resolved_root, cfg, report_dir)
        all_findings.extend(rl_findings)

    # Layer 3: Raster images & GIFs
    all_findings.extend(check_raster_images(files.raster, resolved_root, cfg))

    filtered = filter_findings(all_findings, cfg)
    report = AuditReport(
        root=str(resolved_root),
        scanned_markdown=len(files.markdown),
        scanned_svg=len(files.svg),
        scanned_html=len(files.html),
        scanned_images=len(files.raster),
        browser_engine=browser_engine,
        renderlint_ran=renderlint_ran,
        findings=filtered,
    )

    if report_dir is not None:
        report_dir.mkdir(parents=True, exist_ok=True)
        (report_dir / "report.json").write_text(report.to_json(), encoding="utf-8")
        (report_dir / "report.md").write_text(report.to_markdown_summary(), encoding="utf-8")

    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="render-layout-lint",
        description="Detect Markdown, SVG, HTML, and figure rendering/layout defects in CI.",
    )
    parser.add_argument("path", nargs="?", default=".", help="Repository or directory root to check.")
    parser.add_argument(
        "--format",
        choices=("text", "json", "github", "md"),
        default="text",
        help="Output format (use `github` for GitHub Actions workflow annotations).",
    )
    parser.add_argument("--report-dir", type=Path, default=None, help="Directory for JSON/MD report & screenshots.")
    parser.add_argument("--no-browser", action="store_true", help="Skip headless Chromium and renderlint checks.")
    parser.add_argument("--no-renderlint", action="store_true", help="Skip @yitec/renderlint HTML pass.")
    parser.add_argument("--require-browser", action="store_true", help="Fail if Chromium is unavailable.")
    parser.add_argument("--strict-contrast", action="store_true", help="Treat WCAG contrast issues as errors.")
    parser.add_argument("--fail-on-warn", action="store_true", help="Exit 1 on warnings as well as errors.")
    args = parser.parse_args(argv)

    target = Path(args.path).resolve()
    if not target.is_dir():
        print(f"render-layout-lint: directory not found: {target}", file=sys.stderr)
        return 2

    cfg = load_config(target)
    if args.no_browser:
        cfg.browser_checks = False
    if args.no_renderlint:
        cfg.use_renderlint = False
    if args.strict_contrast:
        cfg.strict_contrast = True

    report = run_audit(target, config=cfg, report_dir=args.report_dir, require_browser=args.require_browser)

    summary_file = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_file:
        try:
            with Path(summary_file).open("a", encoding="utf-8") as fh:
                fh.write(report.to_markdown_summary())
        except OSError:
            pass

    if args.format == "json":
        print(report.to_json())
    elif args.format == "md":
        print(report.to_markdown_summary())
    elif args.format == "github":
        for f in report.findings:
            print(f.format_github())
        status = "PASSED" if report.ok else "FAILED"
        print(
            f"render-layout-lint {status}: "
            f"md={report.scanned_markdown}, svg={report.scanned_svg}, "
            f"html={report.scanned_html}, img={report.scanned_images} | "
            f"errors={len(report.errors)}, warnings={len(report.warnings)}"
        )
    else:
        for f in report.findings:
            print(f.format_text())
        status = "PASSED" if report.ok else "FAILED"
        print(
            f"render-layout-lint {status} ({target.name}): "
            f"md={report.scanned_markdown}, svg={report.scanned_svg}, "
            f"html={report.scanned_html}, img={report.scanned_images} | "
            f"errors={len(report.errors)}, warnings={len(report.warnings)}"
        )

    if not report.ok:
        return 1
    if args.fail_on_warn and len(report.warnings) > 0:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
