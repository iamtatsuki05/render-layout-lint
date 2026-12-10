"""Layer 3: Raster image & animated GIF integrity and plot-border clipping checks."""

from __future__ import annotations

from pathlib import Path

import numpy as np
from PIL import Image, PngImagePlugin, UnidentifiedImageError

from render_layout_lint.models import AuditConfig, Finding, Severity

# Allow large embedded SVG/Excalidraw/Matplotlib metadata text chunks in valid PNGs
PngImagePlugin.MAX_TEXT_CHUNK = 64 * 1024 * 1024

PLOT_KEYWORDS = (
    "plot",
    "chart",
    "fig",
    "pareto",
    "ablation",
    "scaling",
    "latency",
    "benchmark",
    "demo",
)


def _is_candidate_plot_image(rel_posix: str) -> bool:
    lower = rel_posix.lower()
    if any(seg in lower for seg in ("favicon", "icon", "badge", "avatar", "photo", "social-preview", "logo")):
        return False
    if "/figures/" in f"/{lower}" or "/img/" in f"/{lower}":
        return True
    stem = Path(lower).stem
    return any(kw in stem for kw in PLOT_KEYWORDS)


def _check_frame_blank(arr_rgba: np.ndarray) -> bool:
    h, w, _ = arr_rgba.shape
    if w < 32 or h < 32:
        return False
    ptp = int(np.max(arr_rgba) - np.min(arr_rgba))
    return ptp == 0


def _detect_plot_border_clipping(arr_rgba: np.ndarray) -> str | None:
    """Detect clipped glyph/label ink touching the outer 1px edge of a uniform-margin plot."""
    h, w, _ = arr_rgba.shape
    if w < 160 or h < 100:
        return None

    # Blend onto white if alpha exists
    rgb = arr_rgba[:, :, :3].astype(np.float32)
    alpha = arr_rgba[:, :, 3:4].astype(np.float32) / 255.0
    comp = rgb * alpha + 255.0 * (1.0 - alpha)

    # Estimate background color from corners (8x8 patches)
    corners = np.concatenate(
        [
            comp[:6, :6].reshape(-1, 3),
            comp[:6, -6:].reshape(-1, 3),
            comp[-6:, :6].reshape(-1, 3),
            comp[-6:, -6:].reshape(-1, 3),
        ],
        axis=0,
    )
    bg = np.median(corners, axis=0)
    corner_spread = float(np.percentile(np.abs(corners - bg).sum(axis=1), 85))
    # Skip non-uniform backgrounds (gradients, full-bleed dark/light split banners, photos, framed cards)
    if corner_spread > 18.0:
        return None

    edges = [
        ("right", comp[:, -1, :], comp[:, -2, :], comp[:, -4, :]),
        ("bottom", comp[-1, :, :], comp[-2, :, :], comp[-4, :, :]),
        ("left", comp[:, 0, :], comp[:, 1, :], comp[:, 3, :]),
        ("top", comp[0, :, :], comp[1, :, :], comp[3, :, :]),
    ]
    for side, outer, inner1, inner3 in edges:
        length = outer.shape[0]
        diff_outer = np.abs(outer - bg).sum(axis=1)
        diff_inner1 = np.abs(inner1 - bg).sum(axis=1)
        diff_inner3 = np.abs(inner3 - bg).sum(axis=1)

        # If >28% of the edge differs from corner bg, it is an intentional border frame/header bar
        bg_frac = float(np.mean(diff_outer <= 24.0))
        if bg_frac < 0.72:
            continue

        # Strong foreground ink hitting both pixel 0 (outer) and pixel 1/3 (continuing inward like sliced text)
        ink_mask = (diff_outer >= 110.0) & ((diff_inner1 >= 80.0) | (diff_inner3 >= 80.0))
        ink_count = int(np.sum(ink_mask))
        # Must look like clipped text glyphs (several clustered pixels, not a single anti-aliased dot or full border)
        if ink_count < 6 or ink_count > int(0.28 * length):
            continue

        # Count distinct runs along the edge (text characters produce multiple short glyph strokes)
        padded = np.concatenate([[False], ink_mask, [False]])
        starts = np.where(padded[1:] & ~padded[:-1])[0]
        ends = np.where(~padded[1:] & padded[:-1])[0]
        runs = ends - starts
        short_glyph_runs = int(np.sum((runs >= 1) & (runs <= 18)))
        if short_glyph_runs >= 4:
            return (
                f"Foreground ink touches the {side} 1px canvas boundary ({ink_count}px across "
                f"{short_glyph_runs} glyph-like strokes on a uniform background) — likely clipped label/text."
            )
    return None


def check_raster_images(image_files: list[Path], repo_root: Path, config: AuditConfig) -> list[Finding]:
    findings: list[Finding] = []
    for path in image_files:
        rel = path.relative_to(repo_root).as_posix()
        try:
            size = path.stat().st_size
        except OSError as exc:
            findings.append(
                Finding(
                    rule="img/corrupt-image",
                    severity=Severity.ERROR,
                    path=rel,
                    message=f"Cannot stat image file: {exc}",
                )
            )
            continue

        if size == 0:
            findings.append(
                Finding(
                    rule="img/corrupt-image",
                    severity=Severity.ERROR,
                    path=rel,
                    message="Image file is 0 bytes.",
                    fix="Regenerate or remove the empty image file.",
                )
            )
            continue

        try:
            with Image.open(path) as im_verify:
                im_verify.verify()
            with Image.open(path) as im:
                w, h = im.size
                if w < 2 or h < 2:
                    findings.append(
                        Finding(
                            rule="img/degenerate-dimensions",
                            severity=Severity.ERROR,
                            path=rel,
                            message=f"Degenerate image dimensions: {w}x{h}px.",
                        )
                    )
                    continue

                n_frames = getattr(im, "n_frames", 1)
                sample_indices = sorted({0, n_frames // 2, n_frames - 1})
                sampled_arrays: list[np.ndarray] = []
                for f_idx in sample_indices:
                    im.seek(f_idx)
                    sampled_arrays.append(np.asarray(im.convert("RGBA")))
        except (UnidentifiedImageError, OSError, ValueError, SyntaxError) as exc:
            findings.append(
                Finding(
                    rule="img/corrupt-image",
                    severity=Severity.ERROR,
                    path=rel,
                    message=f"Corrupt or unreadable image file: {exc}",
                    fix="Re-export a valid image binary (or ensure Git LFS pointer is resolved if intended).",
                )
            )
            continue

        if all(_check_frame_blank(arr) for arr in sampled_arrays):
            findings.append(
                Finding(
                    rule="img/blank-image",
                    severity=Severity.ERROR,
                    path=rel,
                    message=f"Image ({w}x{h}px) is a completely uniform blank single-color canvas.",
                    fix="Check the figure export or screenshot capture script (`fig.savefig` before `plt.show()`).",
                )
            )
            continue

        if config.check_plot_edges and _is_candidate_plot_image(rel):
            # Inspect final frame (for GIF demos, final frame holds complete rendered text/metrics)
            clip_msg = _detect_plot_border_clipping(sampled_arrays[-1])
            if clip_msg is not None:
                findings.append(
                    Finding(
                        rule="img/plot-edge-clipped",
                        severity=Severity.WARNING,
                        path=rel,
                        message=clip_msg,
                        fix="Add figure padding (`bbox_inches='tight', pad_inches=0.08` or wider `xlim`/`figsize`).",
                    )
                )

    return findings
