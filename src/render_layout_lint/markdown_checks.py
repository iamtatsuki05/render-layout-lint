"""Layer 1: Markdown & GFM AST, table, math, ASCII-box, and local asset checks."""

from __future__ import annotations

import re
import unicodedata
from pathlib import Path
from urllib.parse import unquote

from markdown_it import MarkdownIt
from markdown_it.token import Token

from render_layout_lint.models import Finding, Severity

EXTERNAL_PREFIXES = ("http://", "https://", "data:", "mailto:", "tel:", "blob:", "vscode:", "javascript:")
HTML_COMMENT_RE = re.compile(r"<!--[\s\S]*?-->")
IMG_TAG_RE = re.compile(r"<img\b[^>]*?\bsrc\s*=\s*([\"'])([^\"']+)\1[^>]*>", re.IGNORECASE)
SOURCE_TAG_RE = re.compile(r"<source\b[^>]*?\bsrcset\s*=\s*([\"'])([^\"']+)\1[^>]*>", re.IGNORECASE)
PICTURE_BLOCK_RE = re.compile(r"<picture\b[^>]*>([\s\S]*?)</picture>", re.IGNORECASE)
FENCE_OPEN_RE = re.compile(r"^( {0,3})(`{3,}|~{3,})([^\n]*)$")

# Table delimiter rows using ASCII '-' OR broken Unicode dashes (em-dash, en-dash, box-drawing)
UNICODE_DASH_CHARS = "\u2013\u2014\u2015\u2212\u2500\u2501\uff0d"
BROKEN_DELIM_ROW_RE = re.compile(
    rf"^\s*\|?(?:\s*:?[-{UNICODE_DASH_CHARS}]+:?\s*\|)+\s*:?[-{UNICODE_DASH_CHARS}]*:?\s*\|?\s*$"
)
ASCII_DELIM_ROW_RE = re.compile(
    r"^\s*\|?(?:\s*:?-+:\s*|\s*:?-+\s*|\s*-+:\s*)\|(?:\s*:?-+:\s*\|?|\s*:?-+\s*\|?|\s*-+:\s*\|?)*\s*$"
)

BOX_TOP_RE = re.compile(r"^(\s*)([┌╔┏][─═━┬╦┳]+[┐╗┓])\s*$")
BOX_BOT_RE = re.compile(r"^(\s*)([└╚┗][─═━┴╩┻]+[┘╝┛])\s*$")
BOX_MID_CHARS_LEFT = set("│║┃├╠┣")
BOX_MID_CHARS_RIGHT = set("│║┃┤╣┫")


def _display_width(text: str) -> int:
    width = 0
    for ch in text:
        if unicodedata.combining(ch):
            continue
        eaw = unicodedata.east_asian_width(ch)
        width += 2 if eaw in {"W", "F"} else 1
    return width


def _build_md_parser() -> MarkdownIt:
    return MarkdownIt("commonmark", {"html": True}).enable(["table", "strikethrough"])


def _check_unclosed_fences(lines: list[str], rel_path: str) -> list[Finding]:
    findings: list[Finding] = []
    open_char: str | None = None
    open_len = 0
    open_line = 0

    for idx, line in enumerate(lines, start=1):
        if open_char is None:
            m = FENCE_OPEN_RE.match(line)
            if m:
                fence = m.group(2)
                info = m.group(3)
                if fence[0] == "`" and "`" in info:
                    continue
                open_char = fence[0]
                open_len = len(fence)
                open_line = idx
        else:
            stripped = line.lstrip(" ")
            leading = len(line) - len(stripped)
            if leading <= 3 and stripped.startswith(open_char * open_len):
                rest = stripped.lstrip(open_char)
                if rest.strip() == "":
                    open_char = None
                    open_len = 0
    if open_char is not None:
        findings.append(
            Finding(
                rule="md/unclosed-fence",
                severity=Severity.ERROR,
                path=rel_path,
                line=open_line,
                message=f"Unclosed fenced code block opened with `{open_char * open_len}` reaches end of file.",
                fix=f"Add a matching `{open_char * open_len}` closing fence.",
            )
        )
    return findings


def _resolve_local_asset(raw_target: str, md_path: Path, repo_root: Path) -> bool:
    target = raw_target.strip()
    if not target or target.startswith("#") or target.startswith(EXTERNAL_PREFIXES):
        return True
    # Markdown image titles: `path/to/img.png "Title"`
    if " " in target and (target.endswith('"') or target.endswith("'")):
        target = target.split()[0]
    target = unquote(target.split("#", 1)[0].split("?", 1)[0]).strip()
    if not target:
        return True
    # Template / interpolation placeholders
    if any(tok in target for tok in ("{", "}", "$", "<", ">", "*")):
        return True
    # Sphinx / framework build-root virtual prefixes
    if target.startswith(("/_static/", "_static/", "/_images/")):
        cand_rel = target.lstrip("/")
        for prefix in (
            md_path.parent,
            repo_root / "docs",
            repo_root / "docs/en",
            repo_root / "docs/ja",
            repo_root,
        ):
            if (prefix / cand_rel).exists():
                return True

    candidates: list[Path] = []
    if target.startswith("/"):
        rel = target.lstrip("/")
        candidates.extend(
            [
                repo_root / rel,
                repo_root / "public" / rel,
                repo_root / "docs" / rel,
                repo_root / "docs" / "public" / rel,
                repo_root / "web" / "public" / rel,
                md_path.parent / rel,
            ]
        )
    else:
        candidates.extend(
            [
                md_path.parent / target,
                repo_root / target,
            ]
        )
    return any(c.exists() for c in candidates)


def _check_assets_in_html_snippet(
    html_text: str,
    base_line: int,
    md_path: Path,
    repo_root: Path,
    rel_path: str,
) -> list[Finding]:
    findings: list[Finding] = []
    cleaned = HTML_COMMENT_RE.sub("", html_text)

    for pm in PICTURE_BLOCK_RE.finditer(cleaned):
        inner = pm.group(1)
        line_no = base_line + cleaned[: pm.start()].count("\n")
        if not IMG_TAG_RE.search(inner):
            findings.append(
                Finding(
                    rule="md/incomplete-picture",
                    severity=Severity.ERROR,
                    path=rel_path,
                    line=line_no,
                    message="`<picture>` element has no fallback `<img>` tag; nothing renders on GFM fallback.",
                    fix='Include an `<img src="..." alt="...">` inside `<picture>`.',
                )
            )

    for m in IMG_TAG_RE.finditer(cleaned):
        src = m.group(2)
        line_no = base_line + cleaned[: m.start()].count("\n")
        if not _resolve_local_asset(src, md_path, repo_root):
            findings.append(
                Finding(
                    rule="md/broken-local-asset",
                    severity=Severity.ERROR,
                    path=rel_path,
                    line=line_no,
                    message=f'HTML `<img src="{src}">` points to a missing local file.',
                    fix="Verify the relative path from this Markdown file (and case sensitivity on Linux CI).",
                )
            )

    for m in SOURCE_TAG_RE.finditer(cleaned):
        srcset = m.group(2)
        line_no = base_line + cleaned[: m.start()].count("\n")
        for item in srcset.split(","):
            parts = item.strip().split()
            if not parts:
                continue
            url = parts[0]
            if not _resolve_local_asset(url, md_path, repo_root):
                findings.append(
                    Finding(
                        rule="md/broken-local-asset",
                        severity=Severity.ERROR,
                        path=rel_path,
                        line=line_no,
                        message=f'HTML `<source srcset="{url}">` points to a missing local file.',
                        fix="Update `srcset` in `<picture>` so both dark and light assets exist.",
                    )
                )
    return findings


def _walk_inline_images(
    tokens: list[Token],
    md_path: Path,
    repo_root: Path,
    rel_path: str,
) -> list[Finding]:
    findings: list[Finding] = []
    for tok in tokens:
        base_line = (tok.map[0] + 1) if tok.map else 1
        if tok.type == "html_block":
            findings.extend(_check_assets_in_html_snippet(tok.content, base_line, md_path, repo_root, rel_path))
        elif tok.type == "inline" and tok.children:
            html_buf: list[str] = []
            for child in tok.children:
                if child.type == "image":
                    src = str(child.attrGet("src") or "")
                    if not _resolve_local_asset(src, md_path, repo_root):
                        findings.append(
                            Finding(
                                rule="md/broken-local-asset",
                                severity=Severity.ERROR,
                                path=rel_path,
                                line=base_line,
                                message=f"Markdown image `![]({src})` points to a missing local file.",
                                fix="Fix the image path or commit the referenced asset.",
                            )
                        )
                elif child.type == "html_inline":
                    html_buf.append(child.content)
            if html_buf:
                findings.extend(
                    _check_assets_in_html_snippet("".join(html_buf), base_line, md_path, repo_root, rel_path)
                )
    return findings


EXPLICIT_CURRENCY_RE = re.compile(r"(?:US|CA|AU|NZ|HK|NT|SG)\$\d[\d,]*(?:\.\d+)?[kKmMbBtT]?")
PURE_DOLLAR_PRICE_RE = re.compile(r"^\s*(?:[~≈±<>≤≥]\s*)?\$\d[\d,]*(?:\.\d+)?[kKmMbBtT]?(?:\s*/\s*\w+)?\s*$")


def _count_unescaped_dollars(text: str) -> int:
    # Strip inline code spans and explicit currency prefixes (e.g. US$0.81)
    stripped = re.sub(r"`+[^`]*`+", "", text)
    stripped = EXPLICIT_CURRENCY_RE.sub("", stripped)
    if PURE_DOLLAR_PRICE_RE.match(stripped):
        return 0
    count = 0
    i = 0
    while i < len(stripped):
        if stripped[i] == "\\":
            i += 2
            continue
        if stripped[i] == "$":
            if i + 1 < len(stripped) and stripped[i + 1] == "$":
                i += 2
                continue
            count += 1
        i += 1
    return count


def _check_tables(tokens: list[Token], lines: list[str], rel_path: str) -> list[Finding]:
    findings: list[Finding] = []

    # 1. Detect unparsed GFM tables trapped inside paragraph tokens
    for tok in tokens:
        if tok.type == "inline" and tok.content and "|" in tok.content:
            para_lines = tok.content.splitlines()
            if len(para_lines) >= 2:
                base_line = (tok.map[0] + 1) if tok.map else 1
                for idx in range(1, len(para_lines)):
                    ln = para_lines[idx]
                    prev = para_lines[idx - 1]
                    if prev.count("|") >= 2 and BROKEN_DELIM_ROW_RE.match(ln):
                        has_unicode_dash = any(ch in ln for ch in UNICODE_DASH_CHARS)
                        reason = (
                            "delimiter row contains Unicode dashes instead of ASCII `-`"
                            if has_unicode_dash
                            else "header/delimiter column mismatch or missing blank line before table"
                        )
                        findings.append(
                            Finding(
                                rule="md/malformed-table",
                                severity=Severity.ERROR,
                                path=rel_path,
                                line=base_line + idx,
                                message=f"GFM table failed to parse and renders as raw pipe text ({reason}).",
                                fix=(
                                    "Surround table with blank lines, use ASCII `-` in delimiter cells, "
                                    "and match column counts."
                                ),
                            )
                        )
                        break

    # 2. Detect math `$ ... | ... $` split across cells (and silent GFM extra-column truncation)
    in_tr = False
    row_line = 1
    cell_texts: list[str] = []
    for tok in tokens:
        if tok.type == "tr_open":
            in_tr = True
            row_line = (tok.map[0] + 1) if tok.map else 1
            cell_texts = []
        elif tok.type == "tr_close":
            in_tr = False
            odd_cells = [c for c in cell_texts if _count_unescaped_dollars(c) % 2 == 1]
            raw_row = lines[row_line - 1] if 1 <= row_line <= len(lines) else ""
            raw_even_dollars = _count_unescaped_dollars(raw_row) % 2 == 0 and _count_unescaped_dollars(raw_row) >= 2
            if len(odd_cells) >= 2 or (len(odd_cells) >= 1 and raw_even_dollars):
                findings.append(
                    Finding(
                        rule="md/table-split-math-pipe",
                        severity=Severity.ERROR,
                        path=rel_path,
                        line=row_line,
                        message="Unescaped `|` inside inline math `$...$` split a formula across GFM table cells.",
                        fix="Replace `|` inside table math with `\\vert` or `\\mid` (or `\\|` for norm).",
                    )
                )
        elif in_tr and tok.type == "inline":
            cell_texts.append(tok.content)

    return findings


def _check_ascii_boxes_in_fences(tokens: list[Token], rel_path: str) -> list[Finding]:
    findings: list[Finding] = []
    for tok in tokens:
        if tok.type != "fence":
            continue
        content = tok.content
        if not any(ch in content for ch in ("┌", "╔", "┏")):
            continue
        base_line = (tok.map[0] + 2) if tok.map else 1
        lines = content.splitlines()
        i = 0
        while i < len(lines):
            top_m = BOX_TOP_RE.match(lines[i])
            if not top_m:
                i += 1
                continue
            indent = top_m.group(1)
            box_body = top_m.group(2)
            expected_width = _display_width(box_body)
            j = i + 1
            closed = False
            misaligned: list[tuple[int, int]] = []
            while j < len(lines):
                ln = lines[j]
                if not ln.startswith(indent):
                    break
                sub = ln[len(indent) :].rstrip()
                if not sub:
                    break
                bot_m = BOX_BOT_RE.match(ln)
                if bot_m and bot_m.group(1) == indent:
                    bot_w = _display_width(bot_m.group(2))
                    if bot_w != expected_width:
                        misaligned.append((base_line + j, bot_w))
                    closed = True
                    break
                if sub[0] in BOX_MID_CHARS_LEFT and sub[-1] in BOX_MID_CHARS_RIGHT:
                    w = _display_width(sub)
                    if w != expected_width:
                        misaligned.append((base_line + j, w))
                    j += 1
                else:
                    break
            if closed and misaligned:
                bad_line, bad_w = misaligned[0]
                findings.append(
                    Finding(
                        rule="md/ascii-box-misaligned",
                        severity=Severity.ERROR,
                        path=rel_path,
                        line=bad_line,
                        message=(
                            f"Unicode box diagram border misaligned: row display width is {bad_w} cols, "
                            f"expected {expected_width} cols from top border at line {base_line + i}."
                        ),
                        fix=(
                            "Adjust padding spaces (accounting for 2-column CJK full-width "
                            "characters) so right `│` borders align."
                        ),
                    )
                )
            i = (j + 1) if closed else (i + 1)
    return findings


def check_markdown_files(md_files: list[Path], repo_root: Path) -> list[Finding]:
    md = _build_md_parser()
    findings: list[Finding] = []
    for path in md_files:
        rel = path.relative_to(repo_root).as_posix()
        try:
            text = path.read_text(encoding="utf-8")
        except UnicodeDecodeError as exc:
            findings.append(
                Finding(
                    rule="md/invalid-utf8",
                    severity=Severity.ERROR,
                    path=rel,
                    line=1,
                    message=f"Markdown file is not valid UTF-8: {exc}",
                )
            )
            continue

        lines = text.splitlines()
        findings.extend(_check_unclosed_fences(lines, rel))
        tokens = md.parse(text)
        findings.extend(_walk_inline_images(tokens, path, repo_root, rel))
        findings.extend(_check_tables(tokens, lines, rel))
        findings.extend(_check_ascii_boxes_in_fences(tokens, rel))
    return findings
