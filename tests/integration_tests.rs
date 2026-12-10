use image::{Rgba, RgbaImage};
use render_layout_lint::browser_checks::find_chrome_binary;
use render_layout_lint::models::AuditConfig;
use render_layout_lint::run_audit;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn temp_test_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rll_rust_test_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_clean_png(path: &Path, w: u32, h: u32) {
    let mut img = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
    for y in 30..110.min(h) {
        for x in 40..200.min(w) {
            img.put_pixel(x, y, Rgba([30, 64, 175, 255]));
        }
    }
    img.save(path).unwrap();
}

#[test]
fn clean_repository_passes_with_zero_errors() {
    let root = temp_test_dir("clean");
    let assets = root.join("docs/assets");
    fs::create_dir_all(&assets).unwrap();
    write_clean_png(&assets.join("demo_plot.png"), 240, 140);

    let svg_clean = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 420 90" width="420" height="90">
      <rect x="0" y="0" width="420" height="90" rx="8" fill="#0f172a"/>
      <rect x="16" y="18" width="180" height="54" rx="8" fill="#1e293b" stroke="#38bdf8" stroke-width="1"/>
      <text x="32" y="50" font-family="sans-serif" font-size="15" fill="#f8fafc">Clean Architecture</text>
      <text x="230" y="50" font-family="sans-serif" font-size="14" fill="#94a3b8">0.0% Overhead</text>
    </svg>"##;
    fs::write(assets.join("lockup-dark.svg"), svg_clean).unwrap();
    fs::write(assets.join("lockup-light.svg"), svg_clean).unwrap();

    let readme = r#"# Clean Research Project

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/lockup-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/lockup-light.svg">
  <img alt="Header" src="docs/assets/lockup-light.svg">
</picture>

![Benchmark Plot](docs/assets/demo_plot.png)

| Method | Metric ($\|\Delta W\|_F$) | Cost |
| :--- | :---: | ---: |
| Baseline | $2.134 \times 10^{-1}$ | US$0.81 |
| Ours | $0.42$ | $0.12 |

```text
research/
├── papers/
└── notes/
```

```text
┌────────────────────┐
│ モジュールA (12B)  │
└────────────────────┘
```
"#;
    fs::write(root.join("README.md"), readme).unwrap();

    let cfg = AuditConfig::default();
    let report = run_audit(&root, &cfg, None, false);
    assert!(report.ok(), "Unexpected findings: {:?}", report.findings);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn markdown_defects_are_caught() {
    let root = temp_test_dir("md_defects");
    let broken_md = r#"# Broken Markdown Cases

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
"#;
    fs::write(root.join("README.md"), broken_md).unwrap();
    let cfg = AuditConfig {
        browser_checks: false,
        ..AuditConfig::default()
    };
    let report = run_audit(&root, &cfg, None, false);
    let rules: HashSet<String> = report.findings.into_iter().map(|f| f.rule).collect();
    assert!(rules.contains("md/incomplete-picture"), "{rules:?}");
    assert!(rules.contains("md/broken-local-asset"), "{rules:?}");
    assert!(rules.contains("md/malformed-table"), "{rules:?}");
    assert!(rules.contains("md/table-split-math-pipe"), "{rules:?}");
    assert!(rules.contains("md/ascii-box-misaligned"), "{rules:?}");
    assert!(rules.contains("md/unclosed-fence"), "{rules:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn svg_and_html_dom_geometry_defects_are_caught() {
    if find_chrome_binary().is_none() {
        return;
    }
    let root = temp_test_dir("dom_defects");
    fs::create_dir_all(root.join("docs")).unwrap();

    let bad_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 300 100" width="300" height="100">
      <rect x="0" y="0" width="300" height="100" fill="#ffffff"/>
      <text x="195" y="24" font-family="sans-serif" font-size="18" fill="#111">Bidirectional Encoders Clipped</text>
      <rect x="16" y="38" width="90" height="26" rx="6" fill="#f1f5f9" stroke="#64748b"/>
      <text x="22" y="56" font-family="sans-serif" font-size="14" fill="#111">Overflowing Card Pill Label</text>
      <text x="20" y="88" font-family="sans-serif" font-size="15" fill="#111">Colliding Label Alpha</text>
      <text x="55" y="89" font-family="sans-serif" font-size="15" fill="#111">Colliding Label Beta</text>
    </svg>"##;
    fs::write(root.join("bad.svg"), bad_svg).unwrap();

    let bad_html = r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Bad Page</title></head>
<body style="margin:0">
  <div id="wideGrid" style="width:1700px;height:40px;background:#eee">Wide element overflowing 1280px</div>
  <div style="width:80px;overflow:hidden;white-space:nowrap">SuperLongTextCutOffByOverflowHidden</div>
  <img src="missing_local.png" alt="missing">
  <p>KPI Score: NaN%</p>
</body></html>"##;
    fs::write(root.join("docs/index.html"), bad_html).unwrap();

    let cfg = AuditConfig::default();
    let report = run_audit(&root, &cfg, None, true);
    let rules: HashSet<String> = report.findings.into_iter().map(|f| f.rule).collect();
    assert!(rules.contains("svg/text-clipped"), "{rules:?}");
    assert!(rules.contains("svg/card-text-overflow"), "{rules:?}");
    assert!(rules.contains("svg/text-overlap"), "{rules:?}");
    assert!(rules.contains("html/viewport-overflow"), "{rules:?}");
    assert!(rules.contains("html/text-clipped"), "{rules:?}");
    assert!(rules.contains("html/broken-image"), "{rules:?}");
    assert!(rules.contains("html/placeholder-text"), "{rules:?}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn raster_corrupt_blank_and_edge_clipped_images_are_caught() {
    let root = temp_test_dir("raster_defects");
    let figs = root.join("figures");
    fs::create_dir_all(&figs).unwrap();

    fs::write(figs.join("empty.png"), b"").unwrap();

    let blank = RgbaImage::from_pixel(200, 120, Rgba([255, 255, 255, 255]));
    blank.save(figs.join("blank_plot.png")).unwrap();

    let mut clipped = RgbaImage::from_pixel(260, 160, Rgba([255, 255, 255, 255]));
    for y in 40..120 {
        for x in 40..180 {
            clipped.put_pixel(x, y, Rgba([40, 80, 200, 255]));
        }
    }
    for y_off in [52u32, 60, 68, 76, 84] {
        for dy in 0..4 {
            for x in 256..260 {
                clipped.put_pixel(x, y_off + dy, Rgba([15, 15, 15, 255]));
            }
        }
    }
    clipped.save(figs.join("pareto_plot.png")).unwrap();

    let cfg = AuditConfig {
        browser_checks: false,
        ..AuditConfig::default()
    };
    let report = run_audit(&root, &cfg, None, false);
    let rules: HashSet<String> = report.findings.into_iter().map(|f| f.rule).collect();
    assert!(rules.contains("img/corrupt-image"), "{rules:?}");
    assert!(rules.contains("img/blank-image"), "{rules:?}");
    assert!(rules.contains("img/plot-edge-clipped"), "{rules:?}");
    let _ = fs::remove_dir_all(&root);
}
