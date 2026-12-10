use crate::models::Finding;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rayon::prelude::*;
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use unicode_width::UnicodeWidthStr;

const EXTERNAL_PREFIXES: &[&str] = &[
    "http://",
    "https://",
    "data:",
    "mailto:",
    "tel:",
    "blob:",
    "vscode:",
    "javascript:",
];

static HTML_COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("valid regex"));
static IMG_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<img\b[^>]*?\bsrc\s*=\s*(?:"([^"]+)"|'([^']+)')[^>]*>"#).expect("valid regex")
});
static SOURCE_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)<source\b[^>]*?\bsrcset\s*=\s*(?:"([^"]+)"|'([^']+)')[^>]*>"#)
        .expect("valid regex")
});
static PICTURE_BLOCK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<picture\b[^>]*>(.*?)</picture>").expect("valid regex"));
static FENCE_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^( {0,3})(`{3,}|~{3,})([^\n]*)$").expect("valid regex"));

const UNICODE_DASHES: &[char] = &[
    '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}', '\u{2500}', '\u{2501}', '\u{ff0d}',
];

static BROKEN_DELIM_ROW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*\|?(?:\s*:?[-\u{2013}\u{2014}\u{2015}\u{2212}\u{2500}\u{2501}\u{ff0d}]+:?\s*\|)+\s*:?[-\u{2013}\u{2014}\u{2015}\u{2212}\u{2500}\u{2501}\u{ff0d}]*:?\s*\|?\s*$",
    )
    .expect("valid regex")
});

static BOX_TOP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\s*)([┌╔┏][─═━┬╦┳]+[┐╗┓])\s*$").expect("valid regex"));
static BOX_BOT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\s*)([└╚┗][─═━┴╩┻]+[┘╝┛])\s*$").expect("valid regex"));

static EXPLICIT_CURRENCY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:US|CA|AU|NZ|HK|NT|SG)\$\d[\d,]*(?:\.\d+)?[kKmMbBtT]?").expect("valid regex")
});
static PURE_DOLLAR_PRICE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:[~≈±<>≤≥]\s*)?\$\d[\d,]*(?:\.\d+)?[kKmMbBtT]?(?:\s*/\s*\w+)?\s*$")
        .expect("valid regex")
});
static INLINE_CODE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"`+[^`]*`+").expect("valid regex"));

fn build_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(idx + 1);
        }
    }
    starts
}

fn offset_to_line(line_starts: &[usize], offset: usize) -> usize {
    line_starts.partition_point(|&s| s <= offset).max(1)
}

fn check_unclosed_fences(lines: &[&str], rel_path: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut open_char: Option<char> = None;
    let mut open_len = 0usize;
    let mut open_line = 0usize;

    for (i, line) in lines.iter().enumerate() {
        let idx = i + 1;
        if let Some(ch) = open_char {
            let trimmed = line.trim_start_matches(' ');
            let leading = line.len() - trimmed.len();
            let prefix: String = std::iter::repeat_n(ch, open_len).collect();
            if leading <= 3 && trimmed.starts_with(&prefix) {
                let rest = trimmed.trim_start_matches(ch);
                if rest.trim().is_empty() {
                    open_char = None;
                    open_len = 0;
                }
            }
        } else if let Some(caps) = FENCE_OPEN_RE.captures(line) {
            let fence = &caps[2];
            let info = &caps[3];
            let fch = fence.chars().next().unwrap_or('`');
            if fch == '`' && info.contains('`') {
                continue;
            }
            open_char = Some(fch);
            open_len = fence.len();
            open_line = idx;
        }
    }

    if let Some(ch) = open_char {
        let fence_str: String = std::iter::repeat_n(ch, open_len).collect();
        findings.push(Finding::error(
            "md/unclosed-fence",
            rel_path,
            Some(open_line),
            format!("Unclosed fenced code block opened with `{fence_str}` reaches end of file."),
            Some(&format!("Add a matching `{fence_str}` closing fence.")),
        ));
    }
    findings
}

fn resolve_local_asset(raw_target: &str, md_path: &Path, repo_root: &Path) -> bool {
    let mut target = raw_target.trim();
    if target.is_empty()
        || target.starts_with('#')
        || EXTERNAL_PREFIXES.iter().any(|p| target.starts_with(p))
    {
        return true;
    }
    if target.contains(' ') && (target.ends_with('"') || target.ends_with('\'')) {
        target = target.split_whitespace().next().unwrap_or("");
    }
    let clean_part = target
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let decoded = urlencoding::decode(clean_part)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| clean_part.to_owned());
    let target_str = decoded.trim();
    if target_str.is_empty() {
        return true;
    }
    if ['{', '}', '$', '<', '>', '*']
        .iter()
        .any(|c| target_str.contains(*c))
    {
        return true;
    }

    let md_dir = md_path.parent().unwrap_or(repo_root);
    if target_str.starts_with("/_static/")
        || target_str.starts_with("_static/")
        || target_str.starts_with("/_images/")
    {
        let rel = target_str.trim_start_matches('/');
        for base in [
            md_dir.to_path_buf(),
            repo_root.join("docs"),
            repo_root.join("docs/en"),
            repo_root.join("docs/ja"),
            repo_root.to_path_buf(),
        ] {
            if base.join(rel).exists() {
                return true;
            }
        }
    }

    if let Some(rel) = target_str.strip_prefix('/') {
        for cand in [
            repo_root.join(rel),
            repo_root.join("public").join(rel),
            repo_root.join("docs").join(rel),
            repo_root.join("docs/public").join(rel),
            repo_root.join("web/public").join(rel),
            md_dir.join(rel),
        ] {
            if cand.exists() {
                return true;
            }
        }
        false
    } else {
        md_dir.join(target_str).exists() || repo_root.join(target_str).exists()
    }
}

fn check_html_snippet(
    html_text: &str,
    base_line: usize,
    md_path: &Path,
    repo_root: &Path,
    rel_path: &str,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let cleaned = HTML_COMMENT_RE.replace_all(html_text, "");

    for caps in PICTURE_BLOCK_RE.captures_iter(&cleaned) {
        let m = caps.get(0).unwrap();
        let inner = &caps[1];
        let line_no = base_line + cleaned[..m.start()].matches('\n').count();
        if !IMG_TAG_RE.is_match(inner) {
            findings.push(Finding::error(
                "md/incomplete-picture",
                rel_path,
                Some(line_no),
                "`<picture>` element has no fallback `<img>` tag; nothing renders on GFM fallback.",
                Some("Include an `<img src=\"...\" alt=\"...\">` inside `<picture>`."),
            ));
        }
    }

    for caps in IMG_TAG_RE.captures_iter(&cleaned) {
        let m = caps.get(0).unwrap();
        let src = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|c| c.as_str())
            .unwrap_or("");
        let line_no = base_line + cleaned[..m.start()].matches('\n').count();
        if !resolve_local_asset(src, md_path, repo_root) {
            findings.push(Finding::error(
                "md/broken-local-asset",
                rel_path,
                Some(line_no),
                format!("HTML `<img src=\"{src}\">` points to a missing local file."),
                Some("Verify the relative path from this Markdown file (and case sensitivity on Linux CI)."),
            ));
        }
    }

    for caps in SOURCE_TAG_RE.captures_iter(&cleaned) {
        let m = caps.get(0).unwrap();
        let srcset = caps
            .get(1)
            .or_else(|| caps.get(2))
            .map(|c| c.as_str())
            .unwrap_or("");
        let line_no = base_line + cleaned[..m.start()].matches('\n').count();
        for item in srcset.split(',') {
            if let Some(url) = item.split_whitespace().next() {
                if !resolve_local_asset(url, md_path, repo_root) {
                    findings.push(Finding::error(
                        "md/broken-local-asset",
                        rel_path,
                        Some(line_no),
                        format!("HTML `<source srcset=\"{url}\">` points to a missing local file."),
                        Some("Update `srcset` in `<picture>` so both dark and light assets exist."),
                    ));
                }
            }
        }
    }
    findings
}

fn count_unescaped_dollars(text: &str) -> usize {
    let no_code = INLINE_CODE_RE.replace_all(text, "");
    let no_curr = EXPLICIT_CURRENCY_RE.replace_all(&no_code, "");
    if PURE_DOLLAR_PRICE_RE.is_match(&no_curr) {
        return 0;
    }
    let bytes = no_curr.as_bytes();
    let mut count = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'$' {
                i += 2;
                continue;
            }
            count += 1;
        }
        i += 1;
    }
    count
}

fn check_ascii_boxes(code_text: &str, base_line: usize, rel_path: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    if !code_text.contains('┌') && !code_text.contains('╔') && !code_text.contains('┏') {
        return findings;
    }
    let lines: Vec<&str> = code_text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let Some(top_caps) = BOX_TOP_RE.captures(lines[i]) else {
            i += 1;
            continue;
        };
        let indent = &top_caps[1];
        let expected_w = UnicodeWidthStr::width(&top_caps[2]);
        let mut j = i + 1;
        let mut closed = false;
        let mut first_bad: Option<(usize, usize)> = None;

        while j < lines.len() {
            let ln = lines[j];
            if !ln.starts_with(indent) {
                break;
            }
            let sub = ln[indent.len()..].trim_end();
            if sub.is_empty() {
                break;
            }
            if let Some(bot_caps) = BOX_BOT_RE.captures(ln) {
                if &bot_caps[1] == indent {
                    let bw = UnicodeWidthStr::width(&bot_caps[2]);
                    if bw != expected_w && first_bad.is_none() {
                        first_bad = Some((base_line + j, bw));
                    }
                    closed = true;
                    break;
                }
            }
            let first_ch = sub.chars().next().unwrap_or(' ');
            let last_ch = sub.chars().last().unwrap_or(' ');
            if matches!(first_ch, '│' | '║' | '┃' | '├' | '╠' | '┣')
                && matches!(last_ch, '│' | '║' | '┃' | '┤' | '╣' | '┫')
            {
                let w = UnicodeWidthStr::width(sub);
                if w != expected_w && first_bad.is_none() {
                    first_bad = Some((base_line + j, w));
                }
                j += 1;
            } else {
                break;
            }
        }

        if closed {
            if let Some((bad_ln, bad_w)) = first_bad {
                findings.push(Finding::error(
                    "md/ascii-box-misaligned",
                    rel_path,
                    Some(bad_ln),
                    format!(
                        "Unicode box diagram border misaligned: row display width is {bad_w} cols, expected {expected_w} cols from top border at line {}.",
                        base_line + i
                    ),
                    Some("Adjust padding spaces (accounting for 2-column CJK full-width characters) so right `│` borders align."),
                ));
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }
    findings
}

fn check_single_markdown(path: &Path, repo_root: &Path) -> Vec<Finding> {
    let rel = path
        .strip_prefix(repo_root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");

    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            return vec![Finding::error(
                "md/io-error",
                &rel,
                Some(1),
                format!("Failed to read Markdown file: {e}"),
                None,
            )];
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            return vec![Finding::error(
                "md/invalid-utf8",
                &rel,
                Some(1),
                format!("Markdown file is not valid UTF-8: {e}"),
                None,
            )];
        }
    };

    let lines: Vec<&str> = text.lines().collect();
    let line_starts = build_line_starts(&text);
    let mut findings = check_unclosed_fences(&lines, &rel);

    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let parser = Parser::new_ext(&text, opts).into_offset_iter();

    let mut in_para = false;
    let mut para_start = 0usize;
    let mut para_html_buf = String::new();
    let mut para_html_line = 1usize;

    let mut in_html_block = false;
    let mut html_block_buf = String::new();
    let mut html_block_line = 1usize;

    let mut in_code_block = false;
    let mut code_buf = String::new();
    let mut code_start_line = 1usize;

    let mut in_row = false;
    let mut row_line = 1usize;
    let mut cell_buf = String::new();
    let mut row_cells: Vec<String> = Vec::new();

    for (event, range) in parser {
        let ev_line = offset_to_line(&line_starts, range.start);
        match event {
            Event::Start(Tag::Paragraph) => {
                in_para = true;
                para_start = range.start;
                para_html_buf.clear();
                para_html_line = ev_line;
            }
            Event::End(TagEnd::Paragraph) => {
                if in_para {
                    if !para_html_buf.is_empty() {
                        findings.extend(check_html_snippet(
                            &para_html_buf,
                            para_html_line,
                            path,
                            repo_root,
                            &rel,
                        ));
                    }
                    let slice = &text[para_start..range.end.min(text.len())];
                    if slice.contains('|') {
                        let p_lines: Vec<&str> = slice.lines().collect();
                        let base_ln = offset_to_line(&line_starts, para_start);
                        for idx in 1..p_lines.len() {
                            let ln = p_lines[idx];
                            let prev = p_lines[idx - 1];
                            if prev.matches('|').count() >= 2 && BROKEN_DELIM_ROW_RE.is_match(ln) {
                                let has_uni = UNICODE_DASHES.iter().any(|c| ln.contains(*c));
                                let reason = if has_uni {
                                    "delimiter row contains Unicode dashes instead of ASCII `-`"
                                } else {
                                    "header/delimiter column mismatch or missing blank line before table"
                                };
                                findings.push(Finding::error(
                                    "md/malformed-table",
                                    &rel,
                                    Some(base_ln + idx),
                                    format!("GFM table failed to parse and renders as raw pipe text ({reason})."),
                                    Some("Surround table with blank lines, use ASCII `-` in delimiter cells, and escape `|` inside header code/math."),
                                ));
                                break;
                            }
                        }
                    }
                    in_para = false;
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if !resolve_local_asset(&dest_url, path, repo_root) {
                    findings.push(Finding::error(
                        "md/broken-local-asset",
                        &rel,
                        Some(ev_line),
                        format!("Markdown image `![]({dest_url})` points to a missing local file."),
                        Some("Fix the image path or commit the referenced asset."),
                    ));
                }
            }
            Event::Start(Tag::HtmlBlock) => {
                in_html_block = true;
                html_block_buf.clear();
                html_block_line = ev_line;
            }
            Event::End(TagEnd::HtmlBlock) => {
                if in_html_block {
                    if !html_block_buf.is_empty() {
                        findings.extend(check_html_snippet(
                            &html_block_buf,
                            html_block_line,
                            path,
                            repo_root,
                            &rel,
                        ));
                    }
                    in_html_block = false;
                }
            }
            Event::Html(h) => {
                if in_html_block {
                    if html_block_buf.is_empty() {
                        html_block_line = ev_line;
                    }
                    html_block_buf.push_str(&h);
                } else {
                    findings.extend(check_html_snippet(&h, ev_line, path, repo_root, &rel));
                }
            }
            Event::InlineHtml(h) => {
                if in_para {
                    if para_html_buf.is_empty() {
                        para_html_line = ev_line;
                    }
                    para_html_buf.push_str(&h);
                } else {
                    findings.extend(check_html_snippet(&h, ev_line, path, repo_root, &rel));
                }
            }
            Event::Start(Tag::CodeBlock(_)) => {
                in_code_block = true;
                code_buf.clear();
                code_start_line = ev_line + 1;
            }
            Event::End(TagEnd::CodeBlock) => {
                if in_code_block {
                    findings.extend(check_ascii_boxes(&code_buf, code_start_line, &rel));
                    in_code_block = false;
                }
            }
            Event::Start(Tag::TableHead) | Event::Start(Tag::TableRow) => {
                in_row = true;
                row_line = ev_line;
                row_cells.clear();
            }
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => {
                if in_row {
                    let odd_count = row_cells
                        .iter()
                        .filter(|c| count_unescaped_dollars(c) % 2 == 1)
                        .count();
                    let raw_row = lines.get(row_line.saturating_sub(1)).copied().unwrap_or("");
                    let raw_dollars = count_unescaped_dollars(raw_row);
                    let raw_even = raw_dollars >= 2 && raw_dollars.is_multiple_of(2);
                    if odd_count >= 2 || (odd_count >= 1 && raw_even) {
                        findings.push(Finding::error(
                            "md/table-split-math-pipe",
                            &rel,
                            Some(row_line),
                            "Unescaped `|` inside inline math `$...$` split a formula across GFM table cells.",
                            Some("Replace `|` inside table math with `\\vert` or `\\mid` (or `\\lvert...\\rvert`)."),
                        ));
                    }
                    in_row = false;
                }
            }
            Event::Start(Tag::TableCell) => {
                cell_buf.clear();
            }
            Event::End(TagEnd::TableCell) => {
                if in_row {
                    row_cells.push(std::mem::take(&mut cell_buf));
                }
            }
            Event::Text(t) => {
                if in_code_block {
                    code_buf.push_str(&t);
                } else if in_row {
                    cell_buf.push_str(&t);
                }
            }
            _ => {}
        }
    }

    findings
}

pub fn check_markdown_files(md_files: &[PathBuf], repo_root: &Path) -> Vec<Finding> {
    md_files
        .par_iter()
        .flat_map(|p| check_single_markdown(p, repo_root))
        .collect()
}
