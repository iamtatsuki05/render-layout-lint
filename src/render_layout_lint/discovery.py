"""Git-aware repository file discovery and rule filtering."""

from __future__ import annotations

import fnmatch
import subprocess
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

from render_layout_lint.models import AuditConfig, Finding

RASTER_SUFFIXES = {".png", ".jpg", ".jpeg", ".webp", ".gif"}


@dataclass(frozen=True)
class DiscoveredFiles:
    markdown: list[Path]
    svg: list[Path]
    html: list[Path]
    raster: list[Path]


def _matches_any(rel_posix: str, patterns: list[str]) -> bool:
    p = PurePosixPath(rel_posix)
    for pat in patterns:
        if p.match(pat) or fnmatch.fnmatch(rel_posix, pat):
            return True
        if pat.startswith("**/") and (p.match(pat[3:]) or fnmatch.fnmatch(rel_posix, pat[3:])):
            return True
    return False


def is_ignored(rel_posix: str, rule: str, config: AuditConfig) -> bool:
    if rule in config.ignore_rules:
        return True
    rule_pats = config.ignore_paths.get(rule, []) + config.ignore_paths.get("*", [])
    return _matches_any(rel_posix, rule_pats)


def filter_findings(findings: list[Finding], config: AuditConfig) -> list[Finding]:
    return [f for f in findings if not is_ignored(f.path, f.rule, config)]


def _list_repo_relative_paths(root: Path) -> list[str]:
    git_marker = root / ".git"
    if git_marker.exists():
        try:
            proc = subprocess.run(
                ["git", "-C", str(root), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                check=True,
                capture_output=True,
                timeout=15,
            )
            raw = proc.stdout.decode("utf-8", errors="replace")
            return [entry for entry in raw.split("\0") if entry]
        except (subprocess.SubprocessError, OSError):
            pass

    results: list[str] = []
    for p in root.rglob("*"):
        if p.is_file():
            results.append(p.relative_to(root).as_posix())
    return sorted(results)


def discover_files(root: Path, config: AuditConfig) -> DiscoveredFiles:
    md_files: list[Path] = []
    svg_files: list[Path] = []
    html_files: list[Path] = []
    raster_files: list[Path] = []

    for rel in sorted(set(_list_repo_relative_paths(root))):
        if _matches_any(rel, config.exclude):
            continue
        full = root / rel
        if not full.is_file() or full.is_symlink():
            continue
        suffix = full.suffix.lower()
        if suffix == ".md":
            md_files.append(full)
        elif suffix == ".svg":
            svg_files.append(full)
        elif suffix in {".html", ".htm"}:
            html_files.append(full)
        elif suffix in RASTER_SUFFIXES:
            raster_files.append(full)

    return DiscoveredFiles(
        markdown=md_files,
        svg=svg_files,
        html=html_files,
        raster=raster_files,
    )
