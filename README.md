# render-layout-lint

Fast, zero-dependency **single-binary Rust CLI** (`~3.6 MB`) and **GitHub Action** for research repositories: detects broken GitHub-Flavored Markdown tables, split LaTeX table pipes, misaligned CJK/Unicode box diagrams, missing `<picture>` or local image assets, clipped or colliding `<svg>` labels, overflowing rendered HTML/README layouts, and corrupt/blank/edge-clipped raster figures in **~1 second locally** and **~3–6 seconds in GitHub Actions**.

## Install & Local CLI Usage

### One-line Prebuilt Binary Install (macOS & Linux)

```bash
curl -fsSL https://raw.githubusercontent.com/iamtatsuki05/render-layout-lint/v1/install.sh | bash
```

### Build from Source (`cargo`)

```bash
cargo install --git https://github.com/iamtatsuki05/render-layout-lint
```

### Run Locally

```bash
# Full 3-layer audit (Markdown AST + Raster decode + single-pass Headless Chrome DOM geometry, ~1.1s)
render-layout-lint .

# Instant static + raster pass without launching Headless Chrome (~30–90ms, ideal for pre-commit hooks)
render-layout-lint . --no-browser

# Machine-readable JSON or saved Markdown/JSON failure reports
render-layout-lint /path/to/repo --format json
render-layout-lint /path/to/repo --report-dir .render-layout-report
```

## Three-Layer Verification Architecture

| Layer | Engine | Scope | Rules Enforced |
| :--- | :--- | :--- | :--- |
| **1. Markdown & GFM AST** | `pulldown-cmark` + `unicode-width` (`rayon` multi-core) | `**/*.md` | `md/broken-local-asset`, `md/incomplete-picture`, `md/unclosed-fence`, `md/malformed-table` (Unicode dashes, missing blank lines, header/delimiter column mismatch), `md/table-split-math-pipe` (unescaped `\|` inside `$...$` splitting cells, currency-safe), `md/ascii-box-misaligned` (East-Asian display-width alignment) |
| **2. Unified Headless Chrome DOM Geometry** | `roxmltree` + single-shot `--headless=new` DOM harness | `**/*.svg`, GFM Light/Dark `README*.md`, `docs/**/*.html` | `svg/xml-invalid`, `svg/missing-viewbox`, `svg/broken-href`, `svg/text-clipped` (`viewBox` edge clipping), `svg/card-text-overflow` (`<rect>` pill/card overflow), `svg/text-overlap` (2D label collision), `html/viewport-overflow`, `html/text-clipped`, `html/broken-image`, `html/image-distortion`, `html/placeholder-text`, `html-svg/*` |
| **3. Raster Figure & GIF Audit** | Pure-Rust `image` crate (`rayon` multi-core) | `**/*.png`, `**/*.gif`, `**/*.jpg`, `**/*.webp` | `img/corrupt-image`, `img/degenerate-dimensions`, `img/blank-image`, `img/plot-edge-clipped` (clipped label ink on outer 1px plot boundaries) |

## GitHub Actions Usage

`iamtatsuki05/render-layout-lint@v1` is a thin wrapper that downloads the prebuilt `render-layout-lint` release binary (`< 0.5s`, zero Python/Node/Playwright install) and runs it against the runner's preinstalled Chrome/Chromium:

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
    timeout-minutes: 5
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
check_html_pages = true
svg_edge_tolerance_px = 2.5
svg_card_tolerance_px = 3.5

[ignore_paths]
"svg/card-text-overflow" = ["docs/assets/legacy-chart.svg"]
```
