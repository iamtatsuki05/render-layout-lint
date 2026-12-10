"""Core data models, TOML configuration loader, and output formatters."""

from __future__ import annotations

import json
import tomllib
from dataclasses import asdict, dataclass, field
from enum import StrEnum
from pathlib import Path
from typing import Any


class Severity(StrEnum):
    ERROR = "error"
    WARNING = "warning"


@dataclass(frozen=True)
class Finding:
    rule: str
    severity: Severity
    path: str
    message: str
    line: int | None = None
    fix: str | None = None

    def format_text(self) -> str:
        loc = f"{self.path}:{self.line}" if self.line is not None else self.path
        icon = "ERROR" if self.severity == Severity.ERROR else "WARN "
        base = f"[{icon}] {self.rule:<26} {loc} — {self.message}"
        if self.fix:
            return f"{base}\n         fix: {self.fix}"
        return base

    def format_github(self) -> str:
        level = "error" if self.severity == Severity.ERROR else "warning"
        attrs = [f"file={self.path}", f"title={self.rule}"]
        if self.line is not None:
            attrs.append(f"line={self.line}")
        msg = self.message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
        if self.fix:
            fix_esc = self.fix.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
            msg = f"{msg} (Fix: {fix_esc})"
        return f"::{level} {','.join(attrs)}::{msg}"


DEFAULT_EXCLUDES: tuple[str, ...] = (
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
)


@dataclass
class AuditConfig:
    exclude: list[str] = field(default_factory=lambda: list(DEFAULT_EXCLUDES))
    ignore_rules: set[str] = field(default_factory=set)
    ignore_paths: dict[str, list[str]] = field(default_factory=dict)
    browser_checks: bool = True
    use_renderlint: bool = True
    strict_contrast: bool = False
    check_plot_edges: bool = True
    svg_edge_tolerance_px: float = 2.5
    svg_card_tolerance_px: float = 3.5
    svg_overlap_min_px: float = 3.0
    html_entrypoints: list[str] = field(default_factory=list)
    markdown_render_targets: list[str] = field(default_factory=list)


def load_config(root: Path) -> AuditConfig:
    cfg = AuditConfig()
    raw: dict[str, Any] = {}
    dedicated = root / ".render-layout.toml"
    pyproject = root / "pyproject.toml"
    if dedicated.is_file():
        raw = tomllib.loads(dedicated.read_text(encoding="utf-8"))
    elif pyproject.is_file():
        try:
            pp = tomllib.loads(pyproject.read_text(encoding="utf-8"))
            tool_cfg = pp.get("tool", {}).get("render-layout-lint", {})
            if isinstance(tool_cfg, dict):
                raw = tool_cfg
        except tomllib.TOMLDecodeError:
            raw = {}

    if "exclude" in raw and isinstance(raw["exclude"], list):
        cfg.exclude.extend(str(x) for x in raw["exclude"])
    if "ignore_rules" in raw and isinstance(raw["ignore_rules"], list):
        cfg.ignore_rules.update(str(x) for x in raw["ignore_rules"])
    if "ignore_paths" in raw and isinstance(raw["ignore_paths"], dict):
        for rule_id, patterns in raw["ignore_paths"].items():
            if isinstance(patterns, list):
                cfg.ignore_paths[str(rule_id)] = [str(p) for p in patterns]
    if isinstance(raw.get("browser_checks"), bool):
        cfg.browser_checks = raw["browser_checks"]
    if isinstance(raw.get("use_renderlint"), bool):
        cfg.use_renderlint = raw["use_renderlint"]
    if isinstance(raw.get("strict_contrast"), bool):
        cfg.strict_contrast = raw["strict_contrast"]
    if isinstance(raw.get("check_plot_edges"), bool):
        cfg.check_plot_edges = raw["check_plot_edges"]
    if isinstance(raw.get("svg_edge_tolerance_px"), int | float):
        cfg.svg_edge_tolerance_px = float(raw["svg_edge_tolerance_px"])
    if isinstance(raw.get("svg_card_tolerance_px"), int | float):
        cfg.svg_card_tolerance_px = float(raw["svg_card_tolerance_px"])
    if isinstance(raw.get("svg_overlap_min_px"), int | float):
        cfg.svg_overlap_min_px = float(raw["svg_overlap_min_px"])
    if isinstance(raw.get("html_entrypoints"), list):
        cfg.html_entrypoints = [str(x) for x in raw["html_entrypoints"]]
    if isinstance(raw.get("markdown_render_targets"), list):
        cfg.markdown_render_targets = [str(x) for x in raw["markdown_render_targets"]]
    return cfg


@dataclass
class AuditReport:
    root: str
    scanned_markdown: int = 0
    scanned_svg: int = 0
    scanned_html: int = 0
    scanned_images: int = 0
    browser_engine: str = "none"
    renderlint_ran: bool = False
    findings: list[Finding] = field(default_factory=list)

    @property
    def errors(self) -> list[Finding]:
        return [f for f in self.findings if f.severity == Severity.ERROR]

    @property
    def warnings(self) -> list[Finding]:
        return [f for f in self.findings if f.severity == Severity.WARNING]

    @property
    def ok(self) -> bool:
        return len(self.errors) == 0

    def to_json(self) -> str:
        payload = {
            "root": self.root,
            "ok": self.ok,
            "counts": {
                "markdown": self.scanned_markdown,
                "svg": self.scanned_svg,
                "html": self.scanned_html,
                "images": self.scanned_images,
                "errors": len(self.errors),
                "warnings": len(self.warnings),
            },
            "browser_engine": self.browser_engine,
            "renderlint_ran": self.renderlint_ran,
            "findings": [asdict(f) for f in self.findings],
        }
        return json.dumps(payload, indent=2, ensure_ascii=False)

    def to_markdown_summary(self) -> str:
        status = "PASSED" if self.ok else "FAILED"
        lines = [
            f"## Render & Layout Audit: {status}",
            "",
            f"- **Markdown files checked**: `{self.scanned_markdown}`",
            f"- **SVG diagrams checked**: `{self.scanned_svg}`",
            f"- **HTML pages checked**: `{self.scanned_html}`",
            f"- **Raster images/GIFs checked**: `{self.scanned_images}`",
            f"- **Browser engine**: `{self.browser_engine}` (`renderlint`: `{self.renderlint_ran}`)",
            f"- **Errors**: `{len(self.errors)}` | **Warnings**: `{len(self.warnings)}`",
        ]
        if self.findings:
            lines.extend(
                [
                    "",
                    "| Severity | Rule | Location | Detail |",
                    "| :--- | :--- | :--- | :--- |",
                ]
            )
            for f in self.findings[:100]:
                loc = f"`{f.path}:{f.line}`" if f.line else f"`{f.path}`"
                msg = f.message.replace("|", "\\|").replace("\n", " ")
                lines.append(f"| `{f.severity.value}` | `{f.rule}` | {loc} | {msg} |")
        return "\n".join(lines) + "\n"
