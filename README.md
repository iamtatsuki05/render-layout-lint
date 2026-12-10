# render-layout-lint

CI visual and structural layout linter for research repositories: catches broken GitHub-Flavored Markdown tables, split LaTeX table pipes, misaligned Unicode box diagrams, missing `<picture>`/local image assets, clipped or colliding `<svg>` text labels, overflowing HTML documentation layouts (via [`@yitec/renderlint`](https://github.com/ngocanhnckh/renderlint) in headless Chromium), and corrupt/blank/edge-clipped raster figures before they reach `main`.

## Three-Layer Verification Architecture

| Layer | Scope | Rules Enforced |
| :--- | :--- | :--- |
| **1. Markdown & GFM AST** | `**/*.md` | `md/broken-local-asset`, `md/incomplete-picture`, `md/unclosed-fence`, `md/malformed-table` (Unicode dashes, missing blank lines, header/delimiter column mismatch), `md/table-split-math-pipe` (unescaped `\|` inside `$...$` splitting cells), `md/ascii-box-misaligned` (CJK-aware East-Asian display width alignment) |
| **2. Headless Chromium DOM Geometry** | `**/*.svg`, rendered GFM `README*.md`, `docs/**/*.html` | `svg/xml-invalid`, `svg/missing-viewbox`, `svg/broken-href`, `svg/text-clipped` (`viewBox` edge clipping), `svg/card-text-overflow` (`<rect>` pill/card overflow), `svg/text-overlap` (2D label collision), plus `@yitec/renderlint` (`text-clipped`, `text-overlap`, `element-overlap`, `viewport-overflow`, `content-overflow`, `broken-image`, `image-distortion`, `placeholder-text`) |
| **3. Raster Figure & GIF Audit** | `**/*.png`, `**/*.gif`, `**/*.jpg`, `**/*.webp` | `img/corrupt-image`, `img/degenerate-dimensions`, `img/blank-image`, `img/plot-edge-clipped` (clipped label ink on outer 1px plot boundaries) |

## GitHub Actions Usage

Add `.github/workflows/render-layout.yml`:

```yaml
name: Render & Layout Lint

on:
  push:
    branches: [main]
    paths:
      - "**.md"
      - "**.svg"
      - "**.png"
      - "**.gif"
      - "**.jpg"
      - "**.jpeg"
      - "**.webp"
      - "docs/**"
      - "web/**"
      - "paper/img/**"
      - "paper/figures/**"
      - ".render-layout.toml"
      - ".github/workflows/render-layout.yml"
  pull_request:
    paths:
      - "**.md"
      - "**.svg"
      - "**.png"
      - "**.gif"
      - "**.jpg"
      - "**.jpeg"
      - "**.webp"
      - "docs/**"
      - "web/**"
      - "paper/img/**"
      - "paper/figures/**"
      - ".render-layout.toml"
      - ".github/workflows/render-layout.yml"
  workflow_dispatch:

permissions:
  contents: read

concurrency:
  group: render-layout-${{ github.event.pull_request.number || github.ref }}
  cancel-in-progress: true

jobs:
  render-layout:
    runs-on: ubuntu-latest
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v4
      - uses: iamtatsuki05/render-layout-lint@v1
```

## Optional Per-Repository Configuration (`.render-layout.toml`)

```toml
exclude = ["legacy/**"]
ignore_rules = []
strict_contrast = false
check_plot_edges = true
svg_edge_tolerance_px = 2.5
svg_card_tolerance_px = 3.5

[ignore_paths]
"svg/card-text-overflow" = ["docs/assets/legacy-chart.svg"]
```

## Local CLI Usage

```bash
uv run render-layout-lint /path/to/repo
uv run render-layout-lint /path/to/repo --report-dir .render-layout-report
```
