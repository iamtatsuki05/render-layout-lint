use crate::models::{AuditConfig, Finding};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, ImageReader, RgbaImage};
use rayon::prelude::*;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

const PLOT_KEYWORDS: &[&str] = &[
    "plot",
    "chart",
    "fig",
    "pareto",
    "ablation",
    "scaling",
    "latency",
    "benchmark",
    "demo",
];

fn is_candidate_plot_image(rel_posix: &str) -> bool {
    let lower = rel_posix.to_ascii_lowercase();
    for skip in [
        "favicon",
        "icon",
        "badge",
        "avatar",
        "photo",
        "social-preview",
        "logo",
    ] {
        if lower.contains(skip) {
            return false;
        }
    }
    let wrapped = format!("/{lower}");
    if wrapped.contains("/figures/") || wrapped.contains("/img/") {
        return true;
    }
    let stem = Path::new(&lower)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    PLOT_KEYWORDS.iter().any(|kw| stem.contains(kw))
}

fn is_frame_blank(img: &RgbaImage) -> bool {
    let (w, h) = img.dimensions();
    if w < 32 || h < 32 {
        return false;
    }
    let (pixels, _) = img.as_raw().as_chunks::<4>();
    let Some(first) = pixels.first() else {
        return false;
    };
    pixels.iter().all(|px| px == first)
}

#[inline]
fn blend_white(px: &[u8]) -> [f32; 3] {
    let a = (px[3] as f32) / 255.0;
    let inv = 1.0 - a;
    [
        (px[0] as f32) * a + 255.0 * inv,
        (px[1] as f32) * a + 255.0 * inv,
        (px[2] as f32) * a + 255.0 * inv,
    ]
}

#[inline]
fn l1_diff(a: [f32; 3], b: [f32; 3]) -> f32 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()
}

fn median_f32(vals: &mut [f32]) -> f32 {
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    vals[vals.len() / 2]
}

fn detect_plot_border_clipping(img: &RgbaImage) -> Option<String> {
    let (w, h) = img.dimensions();
    if w < 160 || h < 100 {
        return None;
    }

    let mut r_vals = Vec::with_capacity(144);
    let mut g_vals = Vec::with_capacity(144);
    let mut b_vals = Vec::with_capacity(144);
    let mut corners = Vec::with_capacity(144);

    for (ys, xs) in [
        (0..6, 0..6),
        (0..6, (w - 6)..w),
        ((h - 6)..h, 0..6),
        ((h - 6)..h, (w - 6)..w),
    ] {
        for y in ys {
            for x in xs.clone() {
                let c = blend_white(&img.get_pixel(x, y).0);
                r_vals.push(c[0]);
                g_vals.push(c[1]);
                b_vals.push(c[2]);
                corners.push(c);
            }
        }
    }

    let bg = [
        median_f32(&mut r_vals),
        median_f32(&mut g_vals),
        median_f32(&mut b_vals),
    ];
    let mut diffs: Vec<f32> = corners.iter().map(|c| l1_diff(*c, bg)).collect();
    diffs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p85 = diffs[(diffs.len() * 85) / 100];
    if p85 > 18.0 {
        return None;
    }

    let check_edge = |side: &str,
                      len: u32,
                      get_triplet: &dyn Fn(u32) -> ([f32; 3], [f32; 3], [f32; 3])|
     -> Option<String> {
        let mut bg_count = 0usize;
        let mut ink_mask = vec![false; len as usize];
        let mut ink_count = 0usize;

        for idx in 0..len {
            let (outer, in1, in3) = get_triplet(idx);
            let d0 = l1_diff(outer, bg);
            if d0 <= 24.0 {
                bg_count += 1;
            }
            let d1 = l1_diff(in1, bg);
            let d3 = l1_diff(in3, bg);
            if d0 >= 110.0 && (d1 >= 80.0 || d3 >= 80.0) {
                ink_mask[idx as usize] = true;
                ink_count += 1;
            }
        }

        if (bg_count as f32) / (len as f32) < 0.72 {
            return None;
        }
        if ink_count < 6 || ink_count > ((len as f32) * 0.28) as usize {
            return None;
        }

        let mut short_runs = 0usize;
        let mut run_len = 0usize;
        for &m in &ink_mask {
            if m {
                run_len += 1;
            } else if run_len > 0 {
                if (1..=18).contains(&run_len) {
                    short_runs += 1;
                }
                run_len = 0;
            }
        }
        if (1..=18).contains(&run_len) {
            short_runs += 1;
        }

        if short_runs >= 4 {
            Some(format!(
                "Foreground ink touches the {side} 1px canvas boundary ({ink_count}px across {short_runs} glyph-like strokes on a uniform background) — likely clipped label/text."
            ))
        } else {
            None
        }
    };

    if let Some(m) = check_edge("right", h, &|y| {
        (
            blend_white(&img.get_pixel(w - 1, y).0),
            blend_white(&img.get_pixel(w - 2, y).0),
            blend_white(&img.get_pixel(w - 4, y).0),
        )
    }) {
        return Some(m);
    }
    if let Some(m) = check_edge("bottom", w, &|x| {
        (
            blend_white(&img.get_pixel(x, h - 1).0),
            blend_white(&img.get_pixel(x, h - 2).0),
            blend_white(&img.get_pixel(x, h - 4).0),
        )
    }) {
        return Some(m);
    }
    if let Some(m) = check_edge("left", h, &|y| {
        (
            blend_white(&img.get_pixel(0, y).0),
            blend_white(&img.get_pixel(1, y).0),
            blend_white(&img.get_pixel(3, y).0),
        )
    }) {
        return Some(m);
    }
    check_edge("top", w, &|x| {
        (
            blend_white(&img.get_pixel(x, 0).0),
            blend_white(&img.get_pixel(x, 1).0),
            blend_white(&img.get_pixel(x, 3).0),
        )
    })
}

fn check_single_image(path: &Path, repo_root: &Path, config: &AuditConfig) -> Vec<Finding> {
    let rel = path
        .strip_prefix(repo_root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");

    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            return vec![Finding::error(
                "img/corrupt-image",
                &rel,
                None,
                format!("Cannot stat image file: {e}"),
                None,
            )];
        }
    };
    if meta.len() == 0 {
        return vec![Finding::error(
            "img/corrupt-image",
            &rel,
            None,
            "Image file is 0 bytes.",
            Some("Regenerate or remove the empty image file."),
        )];
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (w, h, last_frame, all_blank) = if ext == "gif" {
        let Ok(file) = File::open(path) else {
            return vec![Finding::error(
                "img/corrupt-image",
                &rel,
                None,
                "Failed to open GIF file.",
                None,
            )];
        };
        let decoder = match GifDecoder::new(BufReader::new(file)) {
            Ok(d) => d,
            Err(e) => {
                return vec![Finding::error(
                    "img/corrupt-image",
                    &rel,
                    None,
                    format!("Corrupt or unreadable GIF file: {e}"),
                    Some("Re-export a valid GIF animation."),
                )];
            }
        };
        let mut frames_iter = decoder.into_frames();
        let Some(first_res) = frames_iter.next() else {
            return vec![Finding::error(
                "img/corrupt-image",
                &rel,
                None,
                "GIF contains 0 frames.",
                None,
            )];
        };
        let first = match first_res {
            Ok(f) => f.into_buffer(),
            Err(e) => {
                return vec![Finding::error(
                    "img/corrupt-image",
                    &rel,
                    None,
                    format!("Corrupt GIF frame 0: {e}"),
                    None,
                )];
            }
        };
        let (fw, fh) = first.dimensions();
        let mut all_b = is_frame_blank(&first);
        let mut last = first;
        // Stream remaining frames keeping only the final frame in memory
        for fr in frames_iter {
            match fr {
                Ok(f) => {
                    let buf = f.into_buffer();
                    if all_b && !is_frame_blank(&buf) {
                        all_b = false;
                    }
                    last = buf;
                }
                Err(e) => {
                    return vec![Finding::error(
                        "img/corrupt-image",
                        &rel,
                        None,
                        format!("Corrupt GIF frame: {e}"),
                        None,
                    )];
                }
            }
        }
        (fw, fh, last, all_b)
    } else {
        let reader = match ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
            Ok(r) => r,
            Err(e) => {
                return vec![Finding::error(
                    "img/corrupt-image",
                    &rel,
                    None,
                    format!("Corrupt or unreadable image file: {e}"),
                    None,
                )];
            }
        };
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(512 * 1024 * 1024);
        let mut reader = reader;
        reader.limits(limits);
        let dyn_img = match reader.decode() {
            Ok(im) => im,
            Err(e) => {
                return vec![Finding::error(
                    "img/corrupt-image",
                    &rel,
                    None,
                    format!("Corrupt or unreadable image file: {e}"),
                    Some("Re-export a valid image binary (or ensure Git LFS pointer is resolved)."),
                )];
            }
        };
        let rgba = dyn_img.to_rgba8();
        let (iw, ih) = rgba.dimensions();
        let blank = is_frame_blank(&rgba);
        (iw, ih, rgba, blank)
    };

    if w < 2 || h < 2 {
        return vec![Finding::error(
            "img/degenerate-dimensions",
            &rel,
            None,
            format!("Degenerate image dimensions: {w}x{h}px."),
            None,
        )];
    }

    if all_blank {
        return vec![Finding::error(
            "img/blank-image",
            &rel,
            None,
            format!("Image ({w}x{h}px) is a completely uniform blank single-color canvas."),
            Some("Check the figure export or screenshot capture script (`fig.savefig` before `plt.show()`)."),
        )];
    }

    let mut findings = Vec::new();
    if config.check_plot_edges && is_candidate_plot_image(&rel) {
        if let Some(msg) = detect_plot_border_clipping(&last_frame) {
            findings.push(Finding::warning(
                "img/plot-edge-clipped",
                &rel,
                None,
                msg,
                Some("Add figure padding (`bbox_inches='tight', pad_inches=0.08` or wider `xlim`/`figsize`)."),
            ));
        }
    }
    findings
}

pub fn check_raster_images(
    image_files: &[PathBuf],
    repo_root: &Path,
    config: &AuditConfig,
) -> Vec<Finding> {
    image_files
        .par_iter()
        .flat_map(|p| check_single_image(p, repo_root, config))
        .collect()
}
