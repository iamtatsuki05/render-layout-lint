use crate::models::{AuditConfig, Finding, Severity};
use pulldown_cmark::{html as cmark_html, Options, Parser};
use rayon::prelude::*;
use regex::Regex;
use serde::Deserialize;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::{Duration, Instant};

const BADGE_PLACEHOLDER_SVG: &str = "data:image/svg+xml;utf8,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20width%3D%2296%22%20height%3D%2220%22%20viewBox%3D%220%200%2096%2020%22%3E%3Crect%20width%3D%2296%22%20height%3D%2220%22%20rx%3D%223%22%20fill%3D%22%232ea043%22%2F%3E%3Ctext%20x%3D%2248%22%20y%3D%2214%22%20font-family%3D%22sans-serif%22%20font-size%3D%2211%22%20fill%3D%22%23fff%22%20text-anchor%3D%22middle%22%3Ebadge%3C%2Ftext%3E%3C%2Fsvg%3E";

static XML_DECL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<\?xml[^>]*\?>|<!DOCTYPE[^>]*>").expect("valid regex"));
static PICTURE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<picture\b[^>]*>.*?</picture>").expect("valid regex"));
static IMG_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<img\b([^>]+)>").expect("valid regex"));
static SRC_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bsrc\s*=\s*(?:"[^"]*"|'[^']*')"#).expect("valid regex"));
static EXT_IMG_SRC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(<(?:img|source)\b[^>]*?\b(?:src|srcset)\s*=\s*["'])https?://[^"']+(["'])"#)
        .expect("valid regex")
});
static NUM_CLEAN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^0-9.]").expect("valid regex"));
static AUDIT_PRE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<pre id="rll-audit-json">(.*?)</pre>"#).expect("valid regex")
});

fn which_in_path(bin_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let full = dir.join(bin_name);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

pub fn find_chrome_binary() -> Option<PathBuf> {
    for key in ["CHROME_BIN", "PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH"] {
        if let Ok(val) = env::var(key) {
            let p = PathBuf::from(val);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    let mut fixed = vec![PathBuf::from(
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    )];
    if let Ok(home) = env::var("HOME") {
        fixed.push(
            PathBuf::from(&home).join(
                "Applications/Home Manager Apps/Google Chrome.app/Contents/MacOS/Google Chrome",
            ),
        );
    }
    for cand in fixed {
        if cand.is_file() {
            return Some(cand);
        }
    }

    for name in [
        "google-chrome",
        "google-chrome-stable",
        "chromium",
        "chromium-browser",
    ] {
        if let Some(p) = which_in_path(name) {
            return Some(p);
        }
    }
    None
}

fn rel_posix(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

type SvgXmlAuditItem = (Vec<Finding>, Option<(String, String)>);

pub fn check_svg_xml_and_links(
    svg_files: &[PathBuf],
    repo_root: &Path,
) -> (Vec<Finding>, Vec<(String, String)>) {
    let results: Vec<SvgXmlAuditItem> = svg_files
        .par_iter()
        .map(|path| {
            let rel = rel_posix(path, repo_root);
            let mut findings = Vec::new();

            let raw = match fs::read_to_string(path) {
                Ok(s) => s,
                Err(e) => {
                    findings.push(Finding::error(
                        "svg/xml-invalid",
                        &rel,
                        Some(1),
                        format!("SVG file is not valid UTF-8: {e}"),
                        None,
                    ));
                    return (findings, None);
                }
            };

            let parse_opts = roxmltree::ParsingOptions {
                allow_dtd: true,
                ..Default::default()
            };
            let doc = match roxmltree::Document::parse_with_options(&raw, parse_opts) {
                Ok(d) => d,
                Err(e) => {
                    let ln = e.pos().row as usize;
                    findings.push(Finding::error(
                        "svg/xml-invalid",
                        &rel,
                        Some(ln.max(1)),
                        format!("SVG XML parse error: {e}"),
                        Some("Ensure all XML entities (`&amp;`, `&lt;`) and tags are properly closed."),
                    ));
                    return (findings, None);
                }
            };

            let root = doc.root_element();
            if !root.tag_name().name().eq_ignore_ascii_case("svg") {
                return (findings, None);
            }

            if root.attribute("viewBox").is_none() {
                let w_str = NUM_CLEAN_RE.replace_all(root.attribute("width").unwrap_or(""), "");
                let h_str = NUM_CLEAN_RE.replace_all(root.attribute("height").unwrap_or(""), "");
                let w_val = w_str.parse::<f64>().unwrap_or(999.0);
                let h_val = h_str.parse::<f64>().unwrap_or(999.0);
                if !(w_val <= 64.0 && h_val <= 64.0) {
                    findings.push(Finding::warning(
                        "svg/missing-viewbox",
                        &rel,
                        Some(1),
                        "SVG lacks a `viewBox` attribute; scaling inside responsive containers may clip content.",
                        Some("Add `viewBox=\"0 0 <width> <height>\"` to the root `<svg>` element."),
                    ));
                }
            }

            let svg_dir = path.parent().unwrap_or(repo_root);
            for node in doc.descendants().filter(|n| n.is_element()) {
                if node.tag_name().name().eq_ignore_ascii_case("image") {
                    let href = node
                        .attribute("href")
                        .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))
                        .unwrap_or("")
                        .trim();
                    if !href.is_empty()
                        && !href.starts_with("http://")
                        && !href.starts_with("https://")
                        && !href.starts_with("data:")
                    {
                        let clean = href.split('#').next().unwrap_or("").split('?').next().unwrap_or("");
                        let decoded = urlencoding::decode(clean)
                            .map(|c| c.into_owned())
                            .unwrap_or_else(|_| clean.to_owned());
                        if !decoded.is_empty()
                            && !svg_dir.join(&decoded).exists()
                            && !repo_root.join(decoded.trim_start_matches('/')).exists()
                        {
                            let ln = doc.text_pos_at(node.range().start).row as usize;
                            findings.push(Finding::error(
                                "svg/broken-href",
                                &rel,
                                Some(ln.max(1)),
                                format!("SVG `<image href=\"{href}\">` points to a missing local file."),
                                None,
                            ));
                        }
                    }
                }
            }

            let inline_clean = XML_DECL_RE.replace_all(&raw, "").into_owned();
            (findings, Some((rel, inline_clean)))
        })
        .collect();

    let mut all_findings = Vec::new();
    let mut valid_svgs = Vec::new();
    for (f, svg_opt) in results {
        all_findings.extend(f);
        if let Some(pair) = svg_opt {
            valid_svgs.push(pair);
        }
    }
    (all_findings, valid_svgs)
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_gfm_preview_html(md_path: &Path, repo_root: &Path, dark: bool) -> Option<String> {
    let md_text = fs::read_to_string(md_path).ok()?;
    let rel_dir = md_path
        .parent()
        .and_then(|p| p.strip_prefix(repo_root).ok())
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    let base_href = if rel_dir.is_empty() {
        "/".to_owned()
    } else {
        format!("/{rel_dir}/")
    };

    let scheme = if dark { "dark" } else { "light" };
    let scheme_re1 = Regex::new(&format!(
        r#"(?is)media\s*=\s*["']\(\s*prefers-color-scheme:\s*{scheme}\s*\)["'][^>]*?\bsrcset\s*=\s*["']([^"']+)["']"#
    ))
    .unwrap();
    let scheme_re2 = Regex::new(&format!(
        r#"(?is)\bsrcset\s*=\s*["']([^"']+)["'][^>]*?media\s*=\s*["']\(\s*prefers-color-scheme:\s*{scheme}\s*\)["']"#
    ))
    .unwrap();

    let replaced_pic = PICTURE_RE.replace_all(&md_text, |caps: &regex::Captures<'_>| {
        let block = &caps[0];
        let src_match = scheme_re1
            .captures(block)
            .or_else(|| scheme_re2.captures(block));
        let img_match = IMG_OPEN_RE.captures(block);
        if let (Some(sm), Some(im)) = (src_match, img_match) {
            let chosen = sm[1].split_whitespace().next().unwrap_or("");
            let attrs = &im[1];
            let new_attrs = SRC_ATTR_RE.replace(attrs, format!(r#"src="{chosen}""#));
            format!("<img{new_attrs}>")
        } else {
            block.to_owned()
        }
    });

    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let parser = Parser::new_ext(&replaced_pic, opts);
    let mut rendered_body = String::with_capacity(md_text.len() + 1024);
    cmark_html::push_html(&mut rendered_body, parser);

    let stubbed = EXT_IMG_SRC_RE
        .replace_all(
            &rendered_body,
            format!("${{1}}{BADGE_PLACEHOLDER_SVG}${{2}}"),
        )
        .into_owned();

    let (bg, fg, border, code_bg, link_fg) = if dark {
        ("#0d1117", "#e6edf3", "#30363d", "#161b22", "#58a6ff")
    } else {
        ("#ffffff", "#1f2328", "#d0d7de", "#f6f8fa", "#0969da")
    };
    let title = html_escape(
        md_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("README.md"),
    );

    Some(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<base href="{base_href}">
<title>{title}</title>
<style>
  body {{ background: {bg}; color: {fg}; margin: 0; padding: 24px; line-height: 1.55; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Helvetica, Arial, sans-serif; }}
  .markdown-body {{ max-width: 980px; margin: 0 auto; padding: 32px; border: 1px solid {border}; border-radius: 8px; box-sizing: border-box; overflow-wrap: break-word; }}
  .markdown-body img, .markdown-body svg {{ max-width: 100%; height: auto; }}
  .markdown-body pre {{ background: {code_bg}; padding: 14px; border-radius: 6px; overflow-x: auto; border: 1px solid {border}; font-size: 13px; }}
  .markdown-body code {{ background: {code_bg}; padding: 0.15em 0.35em; border-radius: 4px; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 85%; }}
  .markdown-body pre code {{ background: transparent; padding: 0; white-space: pre; }}
  .markdown-body table {{ border-collapse: collapse; max-width: 100%; margin: 16px 0; display: block; overflow-x: auto; font-size: 14px; }}
  .markdown-body th, .markdown-body td {{ border: 1px solid {border}; padding: 6px 13px; }}
  .markdown-body a {{ color: {link_fg}; text-decoration: none; }}
</style>
</head>
<body><article class="markdown-body">{stubbed}</article></body>
</html>"#
    ))
}

fn select_markdown_targets(
    md_files: &[PathBuf],
    repo_root: &Path,
    config: &AuditConfig,
) -> Vec<PathBuf> {
    if !config.markdown_render_targets.is_empty() {
        return config
            .markdown_render_targets
            .iter()
            .map(|p| repo_root.join(p))
            .filter(|p| p.is_file())
            .collect();
    }
    let mut by_rel: HashMap<String, &PathBuf> = HashMap::new();
    for p in md_files {
        by_rel.insert(rel_posix(p, repo_root), p);
    }
    let mut out = Vec::new();
    for primary in ["README.md", "README_JA.md", "README.ja.md"] {
        if let Some(p) = by_rel.get(primary) {
            out.push((*p).clone());
        }
    }
    if out.is_empty() {
        out.extend(md_files.iter().take(3).cloned());
    }
    out
}

fn select_static_html_targets(
    html_files: &[PathBuf],
    repo_root: &Path,
    config: &AuditConfig,
) -> Vec<String> {
    if !config.check_html_pages {
        return Vec::new();
    }
    if !config.html_entrypoints.is_empty() {
        return config
            .html_entrypoints
            .iter()
            .map(|p| p.trim_start_matches('/').to_owned())
            .filter(|p| repo_root.join(p).is_file())
            .collect();
    }

    let mut selected = Vec::new();
    for p in html_files {
        let rel = rel_posix(p, repo_root);
        if !(rel.starts_with("docs/") || rel == "index.html") {
            continue;
        }
        if rel.matches('/').count() > 2 {
            continue;
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let wrapped = format!("/{rel}");
        if fname.contains("social-preview") || wrapped.contains("/assets/") {
            continue;
        }
        let Ok(bytes) = fs::read(p) else {
            continue;
        };
        let head_len = bytes.len().min(4096);
        let head = String::from_utf8_lossy(&bytes[..head_len]);
        let head_lower = head.to_ascii_lowercase();
        if head.contains("{{")
            || head.contains("{%")
            || head_lower.contains(r#"http-equiv="refresh""#)
        {
            continue;
        }
        if !head_lower.contains("<html") && !head_lower.contains("<!doctype html") {
            continue;
        }
        selected.push(rel);
        if selected.len() >= 8 {
            break;
        }
    }
    selected
}

fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        _ => "application/octet-stream",
    }
}

fn handle_http_connection(
    mut stream: TcpStream,
    repo_root: &Path,
    virtual_pages: &HashMap<String, Vec<u8>>,
) {
    // macOS/BSD accept(2) inherits O_NONBLOCK from the nonblocking TcpListener;
    // switch accepted stream back to blocking mode so large (>128 KB) write_all calls never short-write on WouldBlock.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut buf) else {
        return;
    };
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let Some(first_line) = req.lines().next() else {
        return;
    };
    let mut parts = first_line.split_whitespace();
    let _method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let path_only = raw_target
        .split('?')
        .next()
        .unwrap_or("/")
        .split('#')
        .next()
        .unwrap_or("/");

    if let Some(body) = virtual_pages.get(path_only) {
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(body);
        return;
    }

    let decoded = urlencoding::decode(path_only)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| path_only.to_owned());
    let rel = decoded.trim_start_matches('/');
    // Guard against path traversal
    if rel.contains("..") {
        let _ = stream
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let mut fs_path = repo_root.join(rel);
    if fs_path.is_dir() {
        fs_path = fs_path.join("index.html");
    }
    if let Ok(body) = fs::read(&fs_path) {
        let mime = mime_for_path(&fs_path);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(&body);
    } else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
}

fn build_unified_harness_html(
    valid_svgs: &[(String, String)],
    iframe_entries: &[(String, String)],
    config: &AuditConfig,
) -> String {
    let mut svg_blocks = String::new();
    for (rel, raw_svg) in valid_svgs {
        svg_blocks.push_str(&format!(
            r#"<div class="svg-case" data-rel="{}">{raw_svg}</div>"#,
            html_escape(rel)
        ));
    }

    let mut iframe_blocks = String::new();
    for (url_path, source_rel) in iframe_entries {
        iframe_blocks.push_str(&format!(
            r#"<iframe class="page-frame" data-rel="{}" src="{}" width="1280" height="900"></iframe>"#,
            html_escape(source_rel),
            html_escape(url_path)
        ));
    }

    let edge_tol = config.svg_edge_tolerance_px;
    let card_tol = config.svg_card_tolerance_px;
    let overlap_min = config.svg_overlap_min_px;

    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  body {{ margin: 0; padding: 24px; background: #1e293b; font-family: system-ui, -apple-system, sans-serif; }}
  .svg-case {{ margin-bottom: 24px; display: inline-block; vertical-align: top; }}
  .svg-case > svg {{ display: block; max-width: none !important; }}
  .page-frame {{ display: block; width: 1280px; height: 900px; border: 0; margin-bottom: 16px; background: #fff; }}
</style>
</head>
<body>
<div id="svg-mount">{svg_blocks}</div>
<div id="iframe-mount">{iframe_blocks}</div>
<pre id="rll-audit-json"></pre>
<script>
window.addEventListener('load', () => {{
  const CFG = {{ edgeTol: {edge_tol}, cardTol: {card_tol}, overlapMin: {overlap_min} }};
  const out = [];

  const inDefs = (el) => Boolean(el.closest('defs, clipPath, mask, symbol, pattern, marker'));
  const isVisible = (el, win) => {{
    let cur = el;
    while (cur && cur.nodeType === 1) {{
      const st = win.getComputedStyle(cur);
      if (st.display === 'none' || st.visibility === 'hidden' || parseFloat(st.opacity || '1') === 0) return false;
      cur = cur.parentElement;
    }}
    return true;
  }};
  const hasClipAncestor = (el, svg, win) => {{
    let cur = el;
    while (cur && cur !== svg && cur.nodeType === 1) {{
      if (cur.hasAttribute('clip-path') || win.getComputedStyle(cur).clipPath !== 'none') return true;
      cur = cur.parentElement;
    }}
    return false;
  }};

  const auditSvgElement = (svg, rel, win, prefix) => {{
    const vb = svg.getAttribute('viewBox');
    if (vb && (!svg.getAttribute('width') || svg.getAttribute('width').includes('%'))) {{
      const parts = vb.trim().split(/[\s,]+/).map(Number);
      if (parts.length === 4 && parts[2] > 0 && parts[3] > 0) {{
        svg.style.width = parts[2] + 'px';
        svg.style.height = parts[3] + 'px';
      }}
    }}
    const sb = svg.getBoundingClientRect();
    if (sb.width < 16 || sb.height < 16) return;

    const texts = [];
    for (const t of svg.querySelectorAll('text')) {{
      if (inDefs(t) || !isVisible(t, win)) continue;
      const label = (t.textContent || '').replace(/\s+/g, ' ').trim();
      if (!label) continue;
      const b = t.getBoundingClientRect();
      if (b.width <= 0.5 || b.height <= 0.5) continue;
      const ctm = t.getCTM ? t.getCTM() : null;
      const rotated = ctm ? (Math.abs(ctm.b) > 0.08 || Math.abs(ctm.c) > 0.08) : false;
      texts.push({{
        label,
        left: b.left, right: b.right, top: b.top, bottom: b.bottom,
        width: b.width, height: b.height,
        cx: 0.5 * (b.left + b.right), cy: 0.5 * (b.top + b.bottom),
        clipped: hasClipAncestor(t, svg, win),
        rotated,
      }});
    }}

    const rects = [];
    const svgArea = sb.width * sb.height;
    for (const r of svg.querySelectorAll('rect')) {{
      if (inDefs(r) || !isVisible(r, win)) continue;
      const b = r.getBoundingClientRect();
      if (b.width < 36 || b.height < 16) continue;
      if (b.width * b.height > 0.88 * svgArea) continue;
      const st = win.getComputedStyle(r);
      const hasBorder = st.stroke && st.stroke !== 'none' && parseFloat(st.strokeWidth || '0') > 0;
      const rx = parseFloat(r.getAttribute('rx') || '0');
      if (!hasBorder && rx <= 0) continue;
      rects.push({{
        left: b.left, right: b.right, top: b.top, bottom: b.bottom,
        width: b.width, height: b.height, area: b.width * b.height,
      }});
    }}

    for (const tx of texts) {{
      if (tx.clipped) continue;
      const overL = sb.left - tx.left;
      const overR = tx.right - sb.right;
      const overT = sb.top - tx.top;
      const overB = tx.bottom - sb.bottom;
      const maxOver = Math.max(overL, overR, overT, overB);
      if (maxOver > CFG.edgeTol) {{
        const side = overR === maxOver ? 'right' : overL === maxOver ? 'left' : overB === maxOver ? 'bottom' : 'top';
        out.push({{
          rule: prefix + '/text-clipped',
          severity: 'error',
          rel,
          msg: `SVG text "${{tx.label.slice(0, 60)}}" extends ${{maxOver.toFixed(1)}}px past the ${{side}} viewBox edge.`,
        }});
      }}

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
        const cMax = Math.max(card.left - tx.left, tx.right - card.right);
        if (cMax > CFG.cardTol) {{
          out.push({{
            rule: prefix + '/card-text-overflow',
            severity: 'error',
            rel,
            msg: `SVG text "${{tx.label.slice(0, 60)}}" overflows its enclosing card/pill <rect> by ${{cMax.toFixed(1)}}px.`,
          }});
        }}
      }}
    }}

    for (let i = 0; i < texts.length; i++) {{
      for (let j = i + 1; j < texts.length; j++) {{
        const a = texts[i], b = texts[j];
        if (a.rotated || b.rotated) continue;
        if (a.label === b.label && Math.hypot(a.cx - b.cx, a.cy - b.cy) <= 3.5) continue;
        const dx = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const dy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (dx <= 2.5 || dy <= 2.5) continue;
        const minH = Math.min(a.height, b.height);
        const sameRow = Math.abs(a.cy - b.cy) <= 0.45 * minH;
        const reqDy = sameRow ? Math.max(CFG.overlapMin, 0.35 * minH) : Math.max(CFG.overlapMin + 1.5, 0.42 * minH);
        if (dx > 3.5 && dy > reqDy) {{
          out.push({{
            rule: prefix + '/text-overlap',
            severity: 'error',
            rel,
            msg: `SVG labels collide: "${{a.label.slice(0, 38)}}" and "${{b.label.slice(0, 38)}}" overlap by ${{dx.toFixed(1)}}x${{dy.toFixed(1)}}px.`,
          }});
        }}
      }}
    }}
  }};

  // 1. Standalone tracked SVGs
  for (const wrap of document.querySelectorAll('.svg-case')) {{
    const svg = wrap.querySelector('svg');
    if (svg) auditSvgElement(svg, wrap.dataset.rel, window, 'svg');
  }}

  // 2. Rendered GFM Markdown & Static HTML pages in isolated 1280px viewports
  const seenKey = new Set();
  const pushDedup = (item) => {{
    const k = `${{item.rule}}|${{item.rel}}|${{item.msg}}`;
    if (!seenKey.has(k)) {{
      seenKey.add(k);
      out.push(item);
    }}
  }};

  for (const frame of document.querySelectorAll('.page-frame')) {{
    const rel = frame.dataset.rel;
    const win = frame.contentWindow;
    const doc = frame.contentDocument;
    if (!win || !doc || !doc.documentElement) continue;

    const vw = win.innerWidth || 1280;
    const docEl = doc.documentElement;

    // 2a. Broken or distorted local images
    for (const img of doc.querySelectorAll('img')) {{
      const srcAttr = img.getAttribute('src') || '';
      if (!srcAttr) continue;
      const resolved = img.src || '';
      const isLocal = resolved.startsWith(location.origin) || resolved.startsWith('data:');
      if (!isLocal) continue;
      if (img.loading === 'lazy' && !img.complete) continue;
      if (!img.complete || img.naturalWidth === 0) {{
        pushDedup({{
          rule: 'html/broken-image',
          severity: 'error',
          rel,
          msg: `Image failed to load: ${{srcAttr}}`,
        }});
        continue;
      }}
      if (!isVisible(img, win)) continue;
      const b = img.getBoundingClientRect();
      if (b.width > 24 && b.height > 24 && img.naturalWidth > 8 && img.naturalHeight > 8) {{
        const fit = win.getComputedStyle(img).objectFit || 'fill';
        if (fit === 'fill' || fit === 'none' || fit === '') {{
          const renderedRatio = b.width / b.height;
          const naturalRatio = img.naturalWidth / img.naturalHeight;
          if (Math.abs(renderedRatio / naturalRatio - 1) > 0.24) {{
            pushDedup({{
              rule: 'html/image-distortion',
              severity: 'error',
              rel,
              msg: `Image "${{srcAttr}}" aspect ratio distorted: rendered ${{Math.round(b.width)}}x${{Math.round(b.height)}} vs natural ${{img.naturalWidth}}x${{img.naturalHeight}}.`,
            }});
          }}
        }}
      }}
    }}

    // 2b. Horizontal viewport overflow (page wider than 1280px viewport)
    if (docEl.scrollWidth > vw + 4) {{
      let worstEl = null;
      let worstOver = docEl.scrollWidth - vw;
      for (const el of doc.querySelectorAll('body *')) {{
        if (!isVisible(el, win)) continue;
        // Skip descendants inside intentional horizontal scroll containers
        let inScroll = false;
        let p = el.parentElement;
        while (p && p !== doc.body && p !== docEl) {{
          const ox = win.getComputedStyle(p).overflowX;
          if (ox === 'auto' || ox === 'scroll' || ox === 'hidden' || ox === 'clip') {{
            inScroll = true;
            break;
          }}
          p = p.parentElement;
        }}
        if (inScroll) continue;
        const r = el.getBoundingClientRect();
        if (r.right - vw > 8) {{
          worstEl = el;
          worstOver = Math.max(worstOver, r.right - vw);
        }}
      }}
      const tag = worstEl
        ? (worstEl.id ? `#${{worstEl.id}}` : `${{worstEl.tagName.toLowerCase()}}${{worstEl.className && typeof worstEl.className === 'string' ? '.' + worstEl.className.trim().split(/\s+/)[0] : ''}}`)
        : 'documentElement';
      pushDedup({{
        rule: 'html/viewport-overflow',
        severity: 'error',
        rel,
        msg: `Element (${{tag}}) extends ${{Math.round(worstOver)}}px beyond the ${{vw}}px viewport, causing horizontal page scroll.`,
      }});
    }}

    // 2c. Clipped text inside overflow:hidden containers (without ellipsis / line-clamp)
    for (const el of doc.querySelectorAll('div, p, span, h1, h2, h3, h4, li, td, th, a, b, strong')) {{
      if (el.children.length > 0) continue;
      const txt = (el.textContent || '').trim();
      if (!txt || !isVisible(el, win)) continue;
      const st = win.getComputedStyle(el);
      if (st.overflowX !== 'hidden' && st.overflowX !== 'clip') continue;
      if (st.textOverflow === 'ellipsis' || (st.webkitLineClamp && st.webkitLineClamp !== 'none')) continue;
      const over = el.scrollWidth - el.clientWidth;
      if (over > 6 && el.clientWidth > 16) {{
        pushDedup({{
          rule: 'html/text-clipped',
          severity: 'error',
          rel,
          msg: `Text "${{txt.slice(0, 48)}}" is cut off by an overflow:hidden container (${{Math.round(over)}}px past the edge).`,
        }});
      }}
    }}

    // 2d. Inline SVGs embedded inside HTML pages
    for (const svg of doc.querySelectorAll('svg')) {{
      if (isVisible(svg, win)) auditSvgElement(svg, rel, win, 'html-svg');
    }}

    // 2e. Leaked runtime placeholder tokens ($undefined, NaN%, [object Object], Invalid Date)
    const walker = doc.createTreeWalker(doc.body || docEl, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {{
      const parent = node.parentElement;
      if (!parent || parent.closest('code, pre, script, style, textarea')) continue;
      const val = node.nodeValue || '';
      const m = val.match(/(?:\$undefined\b|\bNaN%|\bInvalid Date\b|\[object Object\])/);
      if (m && isVisible(parent, win)) {{
        pushDedup({{
          rule: 'html/placeholder-text',
          severity: 'error',
          rel,
          msg: `Leaked unformatted value "${{m[0]}}" rendered in visible page text.`,
        }});
      }}
    }}
  }}

  document.getElementById('svg-mount').replaceChildren();
  document.getElementById('iframe-mount').replaceChildren();
  document.getElementById('rll-audit-json').textContent = JSON.stringify(out);
}});
</script>
</body>
</html>"#
    )
}

#[derive(Deserialize)]
struct RawBrowserFinding {
    rule: String,
    severity: String,
    rel: String,
    msg: String,
}

pub fn run_unified_chrome_audit(
    valid_svgs: &[(String, String)],
    md_files: &[PathBuf],
    html_files: &[PathBuf],
    repo_root: &Path,
    chrome_bin: &Path,
    config: &AuditConfig,
) -> Vec<Finding> {
    let md_targets = select_markdown_targets(md_files, repo_root, config);
    let html_targets = select_static_html_targets(html_files, repo_root, config);

    if valid_svgs.is_empty() && md_targets.is_empty() && html_targets.is_empty() {
        return Vec::new();
    }

    let mut virtual_pages: HashMap<String, Vec<u8>> = HashMap::new();
    let mut iframe_entries: Vec<(String, String)> = Vec::new();

    if config.check_html_pages {
        for mp in &md_targets {
            let rel = rel_posix(mp, repo_root);
            let safe: String = rel
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            if let Some(light_html) = render_gfm_preview_html(mp, repo_root, false) {
                let vp = format!("/__rll__/{safe}.light.html");
                virtual_pages.insert(vp.clone(), light_html.into_bytes());
                iframe_entries.push((vp, rel.clone()));
            }
            if let Some(dark_html) = render_gfm_preview_html(mp, repo_root, true) {
                let vp = format!("/__rll__/{safe}.dark.html");
                virtual_pages.insert(vp.clone(), dark_html.into_bytes());
                iframe_entries.push((vp, rel));
            }
        }
        for ht in html_targets {
            iframe_entries.push((format!("/{ht}"), ht));
        }
    }

    let harness_html = build_unified_harness_html(valid_svgs, &iframe_entries, config);
    virtual_pages.insert("/__harness__.html".to_owned(), harness_html.into_bytes());

    let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
        return Vec::new();
    };
    let Ok(addr) = listener.local_addr() else {
        return Vec::new();
    };
    let _ = listener.set_nonblocking(true);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let root_arc = Arc::new(repo_root.to_path_buf());
    let pages_arc = Arc::new(virtual_pages);

    let server_handle = thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let r = Arc::clone(&root_arc);
                    let p = Arc::clone(&pages_arc);
                    thread::spawn(move || handle_http_connection(stream, &r, &p));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let harness_url = format!("http://127.0.0.1:{}/__harness__.html", addr.port());
    let profile_dir =
        std::env::temp_dir().join(format!("rll_chrome_{}_{}", std::process::id(), addr.port()));
    let _ = fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());

    let mut stdout_bytes: Vec<u8> = Vec::new();
    if let Ok(mut child) = Command::new(chrome_bin)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--hide-scrollbars",
            "--window-size=1280,900",
            &user_data_arg,
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1, EXCLUDE localhost",
            "--dump-dom",
            &harness_url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        let stdout_reader = child.stdout.take().map(|mut pipe| {
            thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = pipe.read_to_end(&mut buf);
                buf
            })
        });
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        if let Some(handle) = stdout_reader {
            if let Ok(buf) = handle.join() {
                stdout_bytes = buf;
            }
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = server_handle.join();
    let _ = fs::remove_dir_all(&profile_dir);

    let stdout = String::from_utf8_lossy(&stdout_bytes);
    let Some(caps) = AUDIT_PRE_RE.captures(&stdout) else {
        return Vec::new();
    };
    let unescaped = caps[1]
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");

    let Ok(items) = serde_json::from_str::<Vec<RawBrowserFinding>>(&unescaped) else {
        return Vec::new();
    };

    items
        .into_iter()
        .map(|it| {
            let sev = if it.severity == "warning" {
                Severity::Warning
            } else {
                Severity::Error
            };
            let fix = if it.rule.starts_with("svg/") || it.rule.starts_with("html-svg/") {
                Some("Widen `viewBox` / card `<rect>`, reduce `font-size`, or adjust label `x`/`y` coordinates.".to_owned())
            } else if it.rule.ends_with("viewport-overflow") {
                Some("Add `min-width: 0` on CSS Grid/Flex items or `overflow-x: auto` on wide tables/code blocks.".to_owned())
            } else {
                None
            };
            Finding {
                rule: it.rule,
                severity: sev,
                path: it.rel,
                message: it.msg,
                line: None,
                fix,
            }
        })
        .collect()
}
