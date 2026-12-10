"""Layer 2: Headless Chromium SVG geometry audit and GFM/HTML rendered UI audit via renderlint."""

from __future__ import annotations

import functools
import html
import http.server
import json
import os
import re
import shutil
import socketserver
import subprocess
import tempfile
import threading
import urllib.parse
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any

from markdown_it import MarkdownIt

from render_layout_lint.models import AuditConfig, Finding, Severity

BADGE_PLACEHOLDER_SVG = "data:image/svg+xml;utf8," + urllib.parse.quote(
    '<svg xmlns="http://www.w3.org/2000/svg" width="96" height="20" viewBox="0 0 96 20">'
    '<rect width="96" height="20" rx="3" fill="#2ea043"/>'
    '<text x="48" y="14" font-family="sans-serif" font-size="11" fill="#fff" text-anchor="middle">badge</text>'
    "</svg>"
)

RENDERLINT_RULE_OVERRIDES_BASE = [
    "emoji=off",
    "html-lang=off",
    "missing-viewport-meta=off",
    "tap-target=off",
    "font-size-min=off",
    "line-length=off",
    "cramped-control=off",
    "unlabeled-control=off",
    "focus-indicator=off",
    "tooltip-keyboard=off",
    "aria-reference=off",
    "label-in-name=off",
    "zoom-disabled=off",
    "input-zoom=off",
    "safe-area=off",
    "dead-link=off",
    "accidental-scrollbar=off",
    "text-crowding=off",
    "text-near-overlap=off",
    "console-error=off",
    "oversized-icon=off",
    "dropdown-arrow=off",
    "button-text-wrap=off",
    "control-height-mismatch=off",
    "checkbox-layout=off",
    "squashed-control=off",
    "icon-misaligned=off",
]


def find_chrome_binary() -> str | None:
    env_bin = os.environ.get("CHROME_BIN") or os.environ.get("PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH")
    candidates = [
        env_bin or "",
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        str(Path.home() / "Applications/Home Manager Apps/Google Chrome.app/Contents/MacOS/Google Chrome"),
        shutil.which("google-chrome") or "",
        shutil.which("google-chrome-stable") or "",
        shutil.which("chromium") or "",
        shutil.which("chromium-browser") or "",
    ]
    for cand in candidates:
        if cand and Path(cand).is_file():
            return cand

    # Fallback: ask Playwright via Node if installed
    npx = shutil.which("node")
    if npx:
        try:
            proc = subprocess.run(
                [
                    npx,
                    "-e",
                    "import('playwright').then(p=>console.log(p.chromium.executablePath())).catch(()=>{})",
                ],
                capture_output=True,
                text=True,
                timeout=10,
                check=False,
            )
            pw_path = proc.stdout.strip()
            if pw_path and Path(pw_path).is_file():
                return pw_path
        except (subprocess.SubprocessError, OSError):
            pass
    return None


def _local_name(tag: str) -> str:
    return tag.rsplit("}", 1)[-1] if "}" in tag else tag


def check_svg_xml_and_links(svg_files: list[Path], repo_root: Path) -> tuple[list[Finding], list[Path]]:
    findings: list[Finding] = []
    valid_svgs: list[Path] = []

    for path in svg_files:
        rel = path.relative_to(repo_root).as_posix()
        try:
            raw = path.read_text(encoding="utf-8")
        except UnicodeDecodeError as exc:
            findings.append(
                Finding(
                    rule="svg/xml-invalid",
                    severity=Severity.ERROR,
                    path=rel,
                    line=1,
                    message=f"SVG file is not valid UTF-8: {exc}",
                )
            )
            continue

        try:
            root = ET.fromstring(raw)
        except ET.ParseError as exc:
            line_no = exc.position[0] if hasattr(exc, "position") else 1
            findings.append(
                Finding(
                    rule="svg/xml-invalid",
                    severity=Severity.ERROR,
                    path=rel,
                    line=line_no,
                    message=f"SVG XML parse error: {exc}",
                    fix="Ensure all XML entities (`&amp;`, `&lt;`) and tags are properly closed.",
                )
            )
            continue

        if _local_name(root.tag).lower() != "svg":
            continue

        if "viewBox" not in root.attrib:
            w_attr = root.attrib.get("width", "")
            h_attr = root.attrib.get("height", "")
            # Allow small fixed-pixel icon SVGs (<= 64px) without viewBox, warn on diagrams
            try:
                is_tiny_icon = (
                    float(re.sub(r"[^0-9.]", "", w_attr) or "999") <= 64.0
                    and float(re.sub(r"[^0-9.]", "", h_attr) or "999") <= 64.0
                )
            except ValueError:
                is_tiny_icon = False
            if not is_tiny_icon:
                findings.append(
                    Finding(
                        rule="svg/missing-viewbox",
                        severity=Severity.WARNING,
                        path=rel,
                        line=1,
                        message=(
                            "SVG lacks a `viewBox` attribute; scaling inside responsive containers may clip content."
                        ),
                        fix='Add `viewBox="0 0 <width> <height>"` to the root `<svg>` element.',
                    )
                )

        for elem in root.iter():
            if _local_name(elem.tag).lower() == "image":
                href = (elem.attrib.get("href") or elem.attrib.get("{http://www.w3.org/1999/xlink}href") or "").strip()
                if href and not href.startswith(("http://", "https://", "data:")):
                    clean_href = urllib.parse.unquote(href.split("#", 1)[0].split("?", 1)[0])
                    if (
                        clean_href
                        and not (path.parent / clean_href).exists()
                        and not (repo_root / clean_href.lstrip("/")).exists()
                    ):
                        findings.append(
                            Finding(
                                rule="svg/broken-href",
                                severity=Severity.ERROR,
                                path=rel,
                                message=f'SVG `<image href="{href}">` points to a missing local file.',
                            )
                        )

        valid_svgs.append(path)

    return findings, valid_svgs


def check_svg_geometry_in_chrome(
    svg_files: list[Path],
    repo_root: Path,
    chrome_bin: str,
    config: AuditConfig,
) -> list[Finding]:
    if not svg_files:
        return []

    findings: list[Finding] = []
    # Batch SVGs in groups of 40 so DOM dump stays compact and fast
    batch_size = 40
    for start in range(0, len(svg_files), batch_size):
        batch = svg_files[start : start + batch_size]
        blocks: list[str] = []
        for p in batch:
            rel = p.relative_to(repo_root).as_posix()
            raw = p.read_text(encoding="utf-8")
            # Strip XML declaration / DOCTYPE when embedding inline in HTML5
            raw_clean = re.sub(r"<\?xml[^>]*\?>", "", raw)
            raw_clean = re.sub(r"<!DOCTYPE[^>]*>", "", raw_clean, flags=re.IGNORECASE)
            blocks.append(f'<div class="svg-case" data-rel="{html.escape(rel)}">{raw_clean}</div>')

        js_cfg = json.dumps(
            {
                "edgeTol": config.svg_edge_tolerance_px,
                "cardTol": config.svg_card_tolerance_px,
                "overlapMin": config.svg_overlap_min_px,
            }
        )
        harness = f"""<!doctype html>
<html>
<head><meta charset="utf-8"><style>
  body {{ margin: 0; padding: 32px; background: #1e293b; font-family: system-ui, -apple-system, sans-serif; }}
  .svg-case {{ margin-bottom: 32px; display: inline-block; vertical-align: top; }}
  .svg-case > svg {{ display: block; max-width: none !important; }}
</style></head>
<body>
{"".join(blocks)}
<pre id="svg-audit-json"></pre>
<script>
(() => {{
  const CFG = {js_cfg};
  const out = [];
  const inDefs = (el) => Boolean(el.closest('defs, clipPath, mask, symbol, pattern, marker'));
  const isVisible = (el) => {{
    let cur = el;
    while (cur && cur.nodeType === 1) {{
      const st = getComputedStyle(cur);
      if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity || '1') === 0) return false;
      cur = cur.parentElement;
    }}
    return true;
  }};
  const hasClipAncestor = (el, svg) => {{
    let cur = el;
    while (cur && cur !== svg && cur.nodeType === 1) {{
      if (cur.hasAttribute('clip-path') || getComputedStyle(cur).clipPath !== 'none') return true;
      cur = cur.parentElement;
    }}
    return false;
  }};

  for (const wrap of document.querySelectorAll('.svg-case')) {{
    const rel = wrap.dataset.rel;
    const svg = wrap.querySelector('svg');
    if (!svg) continue;
    // Ensure SVGs with viewBox but no width/height render at viewBox dimensions instead of 300x150 fallback
    const vb = svg.getAttribute('viewBox');
    if (vb && (!svg.getAttribute('width') || svg.getAttribute('width').includes('%'))) {{
      const parts = vb.trim().split(/[\\s,]+/).map(Number);
      if (parts.length === 4 && parts[2] > 0 && parts[3] > 0) {{
        svg.style.width = parts[2] + 'px';
        svg.style.height = parts[3] + 'px';
      }}
    }}
    const sb = svg.getBoundingClientRect();
    if (sb.width < 16 || sb.height < 16) continue;

    const texts = [];
    for (const t of svg.querySelectorAll('text')) {{
      if (inDefs(t) || !isVisible(t)) continue;
      const label = (t.textContent || '').replace(/\\s+/g, ' ').trim();
      if (!label) continue;
      const b = t.getBoundingClientRect();
      if (b.width <= 0.5 || b.height <= 0.5) continue;
      // Check rotation transform
      const ctm = t.getCTM ? t.getCTM() : null;
      const rotated = ctm ? (Math.abs(ctm.b) > 0.08 || Math.abs(ctm.c) > 0.08) : false;
      texts.push({{
        el: t,
        label,
        left: b.left,
        right: b.right,
        top: b.top,
        bottom: b.bottom,
        width: b.width,
        height: b.height,
        cx: 0.5 * (b.left + b.right),
        cy: 0.5 * (b.top + b.bottom),
        clipped: hasClipAncestor(t, svg),
        rotated,
      }});
    }}

    const rects = [];
    const svgArea = sb.width * sb.height;
    for (const r of svg.querySelectorAll('rect')) {{
      if (inDefs(r) || !isVisible(r)) continue;
      const b = r.getBoundingClientRect();
      if (b.width < 36 || b.height < 16) continue;
      if (b.width * b.height > 0.88 * svgArea) continue;
      const st = getComputedStyle(r);
      const hasBorder = st.stroke && st.stroke !== 'none' && parseFloat(st.strokeWidth || '0') > 0;
      const rx = parseFloat(r.getAttribute('rx') || '0');
      if (!hasBorder && rx <= 0) continue;
      rects.push({{
        left: b.left,
        right: b.right,
        top: b.top,
        bottom: b.bottom,
        width: b.width,
        height: b.height,
        area: b.width * b.height,
      }});
    }}

    for (const tx of texts) {{
      if (!tx.clipped) {{
        const overL = sb.left - tx.left;
        const overR = tx.right - sb.right;
        const overT = sb.top - tx.top;
        const overB = tx.bottom - sb.bottom;
        const maxOver = Math.max(overL, overR, overT, overB);
        if (maxOver > CFG.edgeTol) {{
          const side = (
            overR === maxOver ? 'right' : overL === maxOver ? 'left' : overB === maxOver ? 'bottom' : 'top'
          );
          const s = tx.label.slice(0, 60);
          out.push({{
            rule: 'svg/text-clipped',
            rel,
            msg: `SVG text "${{s}}" extends ${{maxOver.toFixed(1)}}px past the ${{side}} viewBox edge.`,
          }});
        }}

        // Smallest bordered/rounded card or pill rect enclosing the text anchor/center
        const card = rects
          .filter(r => {{
            if (tx.cy < r.top + 2 || tx.cy > r.bottom - 2 || r.height < 0.80 * tx.height) return false;
            const centerInside = tx.cx >= r.left + 4 && tx.cx <= r.right - 4 && r.width >= 0.45 * tx.width;
            const pillAnchorInside = (
              r.height <= 3.2 * tx.height &&
              tx.left >= r.left + 2 &&
              tx.left <= r.left + Math.min(28, 0.45 * r.width)
            );
            return centerInside || pillAnchorInside;
          }})
          .sort((a, b) => a.area - b.area)[0];
        if (card && !tx.rotated) {{
          const cOverL = card.left - tx.left;
          const cOverR = tx.right - card.right;
          const cMax = Math.max(cOverL, cOverR);
          if (cMax > CFG.cardTol) {{
            const s = tx.label.slice(0, 60);
            out.push({{
              rule: 'svg/card-text-overflow',
              rel,
              msg: `SVG text "${{s}}" overflows its enclosing card/pill <rect> by ${{cMax.toFixed(1)}}px.`,
            }});
          }}
        }}
      }}
    }}

    for (let i = 0; i < texts.length; i++) {{
      for (let j = i + 1; j < texts.length; j++) {{
        const a = texts[i], b = texts[j];
        if (a.rotated || b.rotated) continue;
        // Skip intentional drop-shadow duplicate text
        if (a.label === b.label && Math.hypot(a.cx - b.cx, a.cy - b.cy) <= 3.5) continue;
        const dx = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const dy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (dx <= 2.5 || dy <= 2.5) continue;
        const minH = Math.min(a.height, b.height);
        const sameRow = Math.abs(a.cy - b.cy) <= 0.45 * minH;
        const reqDy = (
          sameRow ? Math.max(CFG.overlapMin, 0.35 * minH) : Math.max(CFG.overlapMin + 1.5, 0.42 * minH)
        );
        if (dx > 3.5 && dy > reqDy) {{
          const sa = a.label.slice(0, 38), sb2 = b.label.slice(0, 38);
          out.push({{
            rule: 'svg/text-overlap',
            rel,
            msg: `SVG labels collide: "${{sa}}" and "${{sb2}}" overlap by ${{dx.toFixed(1)}}x${{dy.toFixed(1)}}px.`,
          }});
        }}
      }}
    }}
  }}
  document.getElementById('svg-audit-json').textContent = JSON.stringify(out);
}})();
</script>
</body>
</html>"""

        with tempfile.TemporaryDirectory() as tmp:
            hp = Path(tmp) / "svg_harness.html"
            hp.write_text(harness, encoding="utf-8")
            proc = subprocess.run(
                [
                    chrome_bin,
                    "--headless=new",
                    "--disable-gpu",
                    "--no-sandbox",
                    "--dump-dom",
                    f"file://{hp}",
                ],
                capture_output=True,
                text=True,
                timeout=45,
                check=False,
            )
            m = re.search(r'<pre id="svg-audit-json">(.*?)</pre>', proc.stdout, flags=re.DOTALL)
            if not m or not m.group(1).strip():
                continue
            items: list[dict[str, str]] = json.loads(html.unescape(m.group(1)))
            for item in items:
                findings.append(
                    Finding(
                        rule=item["rule"],
                        severity=Severity.ERROR,
                        path=item["rel"],
                        message=item["msg"],
                        fix="Widen `viewBox` / card `<rect>`, reduce `font-size`, or adjust label `x`/`y` coordinates.",
                    )
                )

    return findings


def _render_gfm_preview_html(md_path: Path, repo_root: Path, dark: bool) -> str:
    md_text = md_path.read_text(encoding="utf-8")
    rel_dir = md_path.parent.relative_to(repo_root).as_posix()
    base_href = "/" if rel_dir == "." else f"/{rel_dir}/"

    def pick_picture(match: re.Match[str]) -> str:
        block = match.group(0)
        scheme = "dark" if dark else "light"
        sm = re.search(
            rf'media\s*=\s*["\']\(\s*prefers-color-scheme:\s*{scheme}\s*\)["\'][^>]*?\bsrcset\s*=\s*["\']([^"\']+)["\']',
            block,
            flags=re.IGNORECASE,
        )
        if not sm:
            sm = re.search(
                rf'\bsrcset\s*=\s*["\']([^"\']+)["\'][^>]*?media\s*=\s*["\']\(\s*prefers-color-scheme:\s*{scheme}\s*\)["\']',
                block,
                flags=re.IGNORECASE,
            )
        im = re.search(r"<img\b([^>]+)>", block, flags=re.IGNORECASE)
        if sm and im:
            chosen = sm.group(1).strip().split()[0]
            attrs = re.sub(r'\bsrc\s*=\s*["\'][^"\']+["\']', f'src="{chosen}"', im.group(1))
            return f"<img{attrs}>"
        return block

    md_text = re.sub(r"<picture\b[^>]*>[\s\S]*?</picture>", pick_picture, md_text, flags=re.IGNORECASE)
    parser = MarkdownIt("commonmark", {"html": True}).enable(["table", "strikethrough"])
    rendered_body = parser.render(md_text)

    # Stub external http(s) images (e.g. private GitHub Actions badges, shields.io) for deterministic offline CI
    rendered_body = re.sub(
        r'(<img\b[^>]*?\bsrc\s*=\s*["\'])https?://[^"\']+(["\'])',
        rf"\g<1>{BADGE_PLACEHOLDER_SVG}\g<2>",
        rendered_body,
        flags=re.IGNORECASE,
    )
    rendered_body = re.sub(
        r'(<source\b[^>]*?\bsrcset\s*=\s*["\'])https?://[^"\']+(["\'])',
        rf"\g<1>{BADGE_PLACEHOLDER_SVG}\g<2>",
        rendered_body,
        flags=re.IGNORECASE,
    )

    bg = "#0d1117" if dark else "#ffffff"
    fg = "#e6edf3" if dark else "#1f2328"
    border = "#30363d" if dark else "#d0d7de"
    code_bg = "#161b22" if dark else "#f6f8fa"
    link_fg = "#58a6ff" if dark else "#0969da"

    return f"""<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<base href="{base_href}">
<title>{html.escape(md_path.name)}</title>
<style>
  body {{
    background: {bg}; color: {fg}; margin: 0; padding: 24px; line-height: 1.55;
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif;
  }}
  .markdown-body {{
    max-width: 980px; margin: 0 auto; padding: 32px; border: 1px solid {border};
    border-radius: 8px; box-sizing: border-box; overflow-wrap: break-word;
  }}
  .markdown-body img, .markdown-body svg {{ max-width: 100%; height: auto; }}
  .markdown-body pre {{
    background: {code_bg}; padding: 14px; border-radius: 6px;
    overflow-x: auto; border: 1px solid {border}; font-size: 13px;
  }}
  .markdown-body code {{
    background: {code_bg}; padding: 0.15em 0.35em; border-radius: 4px;
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 85%;
  }}
  .markdown-body pre code {{ background: transparent; padding: 0; white-space: pre; }}
  .markdown-body table {{
    border-collapse: collapse; max-width: 100%; margin: 16px 0;
    display: block; overflow-x: auto; font-size: 14px;
  }}
  .markdown-body th, .markdown-body td {{ border: 1px solid {border}; padding: 6px 13px; }}
  .markdown-body a {{ color: {link_fg}; text-decoration: none; }}
  .markdown-body blockquote {{ margin: 0 0 16px; padding: 0 1em; border-left: 0.25em solid {border}; }}
</style>
</head>
<body><article class="markdown-body">{rendered_body}</article></body>
</html>"""


def _select_static_html_targets(html_files: list[Path], repo_root: Path, config: AuditConfig) -> list[str]:
    if config.html_entrypoints:
        return [p.lstrip("/") for p in config.html_entrypoints if (repo_root / p.lstrip("/")).is_file()]

    selected: list[str] = []
    for p in html_files:
        rel = p.relative_to(repo_root).as_posix()
        # Focus on standalone project/docs pages rather than hundreds of generated Sphinx API subpages
        if not (rel.startswith("docs/") or rel in {"index.html"}):
            continue
        if rel.count("/") > 2:
            continue
        # Skip fixed-dimension OpenGraph social-preview screenshot templates (e.g. docs/assets/social-preview.html)
        if "social-preview" in Path(rel).name.lower() or "/assets/" in f"/{rel}":
            continue
        try:
            head = p.read_text(encoding="utf-8", errors="ignore")[:4000]
        except OSError:
            continue
        # Skip Jinja/Hugo/Astro unbuilt templates or meta-refresh redirect stubs
        if "{{" in head or "{%" in head or 'http-equiv="refresh"' in head.lower():
            continue
        if "<html" not in head.lower() and "<!doctype html" not in head.lower():
            continue
        selected.append(rel)
    return selected[:8]


def _select_markdown_targets(md_files: list[Path], repo_root: Path, config: AuditConfig) -> list[Path]:
    if config.markdown_render_targets:
        out = [repo_root / p for p in config.markdown_render_targets if (repo_root / p).is_file()]
        return out

    by_rel = {p.relative_to(repo_root).as_posix(): p for p in md_files}
    targets: list[Path] = []
    for primary in ("README.md", "README_JA.md", "README.ja.md"):
        if primary in by_rel:
            targets.append(by_rel[primary])
    if not targets:
        targets.extend(md_files[:3])
    return targets


class _ThreadedTCPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True
    request_queue_size = 128


def run_renderlint_audit(
    md_files: list[Path],
    html_files: list[Path],
    repo_root: Path,
    config: AuditConfig,
    report_dir: Path | None,
) -> tuple[list[Finding], bool]:
    npx = shutil.which("npx")
    if not npx or not config.use_renderlint:
        return [], False

    md_targets = _select_markdown_targets(md_files, repo_root, config)
    html_targets = _select_static_html_targets(html_files, repo_root, config)
    if not md_targets and not html_targets:
        return [], False

    virtual_pages: dict[str, tuple[str, str]] = {}
    for mp in md_targets:
        rel = mp.relative_to(repo_root).as_posix()
        safe = re.sub(r"[^A-Za-z0-9_.-]", "_", rel)
        v_light = f"/__render_lint__/{safe}.light.html"
        v_dark = f"/__render_lint__/{safe}.dark.html"
        virtual_pages[v_light] = (rel, _render_gfm_preview_html(mp, repo_root, dark=False))
        virtual_pages[v_dark] = (rel, _render_gfm_preview_html(mp, repo_root, dark=True))

    page_to_source: dict[str, str] = {vp: src for vp, (src, _) in virtual_pages.items()}
    for ht in html_targets:
        page_to_source[f"/{ht}"] = ht

    class RepoPreviewHandler(http.server.SimpleHTTPRequestHandler):
        def __init__(self, *args: Any, **kwargs: Any) -> None:
            super().__init__(*args, directory=str(repo_root), **kwargs)

        def do_GET(self) -> None:
            parsed_path = urllib.parse.urlsplit(self.path).path
            if parsed_path in virtual_pages:
                body = virtual_pages[parsed_path][1].encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                return
            super().do_GET()

        def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
            return

    server = _ThreadedTCPServer(("127.0.0.1", 0), functools.partial(RepoPreviewHandler))
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()

    findings: list[Finding] = []
    ran = False
    try:
        urls = [f"http://127.0.0.1:{port}{p}" for p in page_to_source]
        rules = list(RENDERLINT_RULE_OVERRIDES_BASE)
        rules.append("contrast=error" if config.strict_contrast else "contrast=off")

        with tempfile.TemporaryDirectory() as tmp_out:
            out_dir = report_dir / "renderlint" if report_dir is not None else Path(tmp_out) / "renderlint"
            out_dir.mkdir(parents=True, exist_ok=True)
            cmd = [
                npx,
                "-y",
                "@yitec/renderlint@0.2.0",
                *urls,
                "--no-crawl",
                "--no-routes",
                "--no-sweep",
                "--no-stress",
                "--no-stress-data",
                "--no-loading",
                "--no-scan",
                "--concurrency",
                "2",
                "--viewports",
                "1280",
                "--rules",
                ",".join(rules),
                "--format",
                "json",
                "--out",
                str(out_dir),
            ]
            if report_dir is None:
                cmd.append("--no-screenshots")

            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=120,
                check=False,
            )
            stdout = proc.stdout.strip()
            json_start = stdout.find("{")
            if json_start != -1:
                data: dict[str, Any] = json.loads(stdout[json_start:])
                ran = True
                for issue in data.get("issues", []):
                    rule_name = str(issue.get("rule", "unknown"))
                    # Ignore external CDN/network resource failures when running in isolated CI
                    msg = str(issue.get("message", "")).strip()
                    if (
                        rule_name == "broken-resource"
                        and ("https://" in msg or "http://" in msg)
                        and "127.0.0.1" not in msg
                    ):
                        continue
                    pages = issue.get("pages") or []
                    first_page = str(pages[0]) if pages else ""
                    mapped_path = page_to_source.get(first_page, first_page.lstrip("/") or "README.md")
                    sev_str = str(issue.get("severity", "error"))
                    sev = Severity.ERROR if sev_str == "error" else Severity.WARNING
                    selector = str(issue.get("selector") or "")
                    snippet = str(issue.get("text") or "").strip()
                    detail = msg
                    if selector:
                        detail = f"{detail} [at `{selector}`" + (f' "{snippet[:45]}"]' if snippet else "]")
                    findings.append(
                        Finding(
                            rule=f"renderlint/{rule_name}",
                            severity=sev,
                            path=mapped_path,
                            message=detail,
                        )
                    )
    except (subprocess.SubprocessError, OSError, json.JSONDecodeError):
        pass
    finally:
        server.shutdown()
        server.server_close()

    return findings, ran
