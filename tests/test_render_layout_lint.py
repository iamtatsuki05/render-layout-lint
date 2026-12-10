"""Unit and integration tests for render-layout-lint across Markdown, SVG, HTML, and raster images."""

from __future__ import annotations

from pathlib import Path

import numpy as np
from PIL import Image

from render_layout_lint.browser_checks import find_chrome_binary
from render_layout_lint.cli import run_audit
from render_layout_lint.models import AuditConfig


def _write_clean_png(path: Path, w: int = 240, h: int = 140) -> None:
    arr = np.full((h, w, 4), 255, dtype=np.uint8)
    # Draw a clean centered plot rectangle away from outer borders
    arr[30:110, 40:200] = [30, 64, 175, 255]
    Image.fromarray(arr, mode="RGBA").save(path)


def test_clean_repository_passes_with_zero_errors(tmp_path: Path) -> None:
    assets = tmp_path / "docs" / "assets"
    assets.mkdir(parents=True)
    _write_clean_png(assets / "demo_plot.png")

    svg_clean = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 90" width="420" height="90">
      <rect x="0" y="0" width="420" height="90" rx="8" fill="#0f172a"/>
      <rect x="16" y="18" width="180" height="54" rx="8" fill="#1e293b" stroke="#38bdf8" stroke-width="1"/>
      <text x="32" y="50" font-family="sans-serif" font-size="15" fill="#f8fafc">Clean Architecture</text>
      <text x="230" y="50" font-family="sans-serif" font-size="14" fill="#94a3b8">0.0% Overhead</text>
    </svg>"""
    (assets / "lockup-dark.svg").write_text(svg_clean, encoding="utf-8")
    (assets / "lockup-light.svg").write_text(svg_clean, encoding="utf-8")

    readme = """# Clean Research Project

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/lockup-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/lockup-light.svg">
  <img alt="Header" src="docs/assets/lockup-light.svg">
</picture>

![Benchmark Plot](docs/assets/demo_plot.png)

| Method | Metric ($\\|\\Delta W\\|_F$) | Speedup |
| :--- | :---: | ---: |
| Baseline | $1.00$ | $1.0\\times$ |
| Ours | $0.42$ | $3.6\\times$ |

```text
research/
├── papers/   # Directory tree should NOT trigger ASCII box misalignment
└── notes/
```

```text
┌────────────────────┐
│ モジュールA (12B)  │
└────────────────────┘
```
"""
    (tmp_path / "README.md").write_text(readme, encoding="utf-8")

    cfg = AuditConfig(use_renderlint=False)
    report = run_audit(tmp_path, config=cfg)
    assert report.ok, [f.format_text() for f in report.findings]
    assert report.errors == []


def test_markdown_defects_are_caught(tmp_path: Path) -> None:
    broken_md = """# Broken Markdown Cases

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/missing-dark.svg">
</picture>

![Missing Figure](assets/does_not_exist.png)

| Header 1 | Header 2 |
| — | — |
| Broken Unicode Dash | Row |

| Model | Bound | Score |
| :--- | :--- | ---: |
| BadMathPipe | $|x - y| < 1$ | 99.1 |

```text
┌──────────────┐
│ Misaligned │
└──────────────┘
```

```python
def unclosed_code_block():
    return 42
"""
    (tmp_path / "README.md").write_text(broken_md, encoding="utf-8")
    cfg = AuditConfig(browser_checks=False)
    report = run_audit(tmp_path, config=cfg)
    rules = {f.rule for f in report.errors}
    assert "md/incomplete-picture" in rules
    assert "md/broken-local-asset" in rules
    assert "md/malformed-table" in rules
    assert "md/table-split-math-pipe" in rules
    assert "md/ascii-box-misaligned" in rules
    assert "md/unclosed-fence" in rules


def test_svg_clipping_card_overflow_and_overlap_are_caught(tmp_path: Path) -> None:
    chrome = find_chrome_binary()
    assert chrome is not None, "Chrome/Chromium binary required for SVG geometry test"

    bad_svg = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 100" width="300" height="100">
      <rect x="0" y="0" width="300" height="100" fill="#ffffff"/>
      <text x="195" y="24" font-family="sans-serif" font-size="18" fill="#111">Bidirectional Encoders Clipped</text>
      <rect x="16" y="38" width="90" height="26" rx="6" fill="#f1f5f9" stroke="#64748b"/>
      <text x="22" y="56" font-family="sans-serif" font-size="14" fill="#111">Overflowing Card Pill Label</text>
      <text x="20" y="88" font-family="sans-serif" font-size="15" fill="#111">Colliding Label Alpha</text>
      <text x="55" y="89" font-family="sans-serif" font-size="15" fill="#111">Colliding Label Beta</text>
    </svg>"""
    (tmp_path / "bad.svg").write_text(bad_svg, encoding="utf-8")
    cfg = AuditConfig(use_renderlint=False)
    report = run_audit(tmp_path, config=cfg, require_browser=True)
    rules = {f.rule for f in report.errors}
    assert "svg/text-clipped" in rules
    assert "svg/card-text-overflow" in rules
    assert "svg/text-overlap" in rules


def test_raster_corrupt_blank_and_edge_clipped_images(tmp_path: Path) -> None:
    figs = tmp_path / "figures"
    figs.mkdir()

    # 1. Corrupt 0-byte image
    (figs / "empty.png").write_bytes(b"")

    # 2. Blank solid-white image
    blank = np.full((120, 200, 4), 255, dtype=np.uint8)
    Image.fromarray(blank, mode="RGBA").save(figs / "blank_plot.png")

    # 3. Plot with simulated clipped glyph strokes touching right 1px boundary
    clipped = np.full((160, 260, 4), 255, dtype=np.uint8)
    clipped[40:120, 40:180] = [40, 80, 200, 255]
    for y_off in (52, 60, 68, 76, 84):
        clipped[y_off : y_off + 4, 256:260] = [15, 15, 15, 255]
    Image.fromarray(clipped, mode="RGBA").save(figs / "pareto_plot.png")

    cfg = AuditConfig(browser_checks=False)
    report = run_audit(tmp_path, config=cfg)
    error_rules = {f.rule for f in report.errors}
    warn_rules = {f.rule for f in report.warnings}
    assert "img/corrupt-image" in error_rules
    assert "img/blank-image" in error_rules
    assert "img/plot-edge-clipped" in warn_rules
