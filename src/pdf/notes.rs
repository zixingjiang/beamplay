use std::collections::HashMap;

use pdfium_render::prelude::*;

use crate::state::{
    NoteBlock, NoteSpan, NotesLayout, PageTextLayout, ScriptKind, TextCharBox, TextStyle,
};

/// Extract character-level bounding boxes across a PDF page (in PDFium reading order)
/// for crisp text selection & highlighting on the slide content surface.
pub fn extract_page_text_layout(document: &PdfDocument<'_>, page_idx: usize) -> PageTextLayout {
    let Ok(page) = document.pages().get(page_idx as u16) else {
        return PageTextLayout::default();
    };
    let pw = page.width().value;
    let ph = page.height().value;
    if pw <= 0.0 || ph <= 0.0 {
        return PageTextLayout::default();
    }
    let Ok(page_text) = page.text() else {
        return PageTextLayout::default();
    };

    let mut chars = Vec::new();
    for ch in page_text.chars().iter() {
        let Some(u) = ch.unicode_char() else {
            continue;
        };
        if u == '\r' || u == '\n' {
            chars.push(TextCharBox {
                page_rect: [0.0, 0.0, 0.0, 0.0],
                ch: ' ',
            });
            continue;
        }
        if u.is_control() {
            continue;
        }
        if u.is_whitespace() {
            chars.push(TextCharBox {
                page_rect: [0.0, 0.0, 0.0, 0.0],
                ch: ' ',
            });
            continue;
        }
        let Ok(b) = ch.loose_bounds().or_else(|_| ch.tight_bounds()) else {
            continue;
        };
        let x0 = (b.left().value / pw).clamp(0.0, 1.0);
        let x1 = (b.right().value / pw).clamp(0.0, 1.0);
        let y0 = (1.0 - b.top().value / ph).clamp(0.0, 1.0);
        let y1 = (1.0 - b.bottom().value / ph).clamp(0.0, 1.0);
        if x1 > x0 && y1 > y0 {
            chars.push(TextCharBox {
                page_rect: [x0, y0, x1, y1],
                ch: u,
            });
        }
    }

    PageTextLayout { chars }
}

#[derive(Debug, Clone)]
struct Glyph {
    ch: char,
    x_left: f32,
    x_right: f32,
    box_height: f32,
    origin_y: f32,
    font_size: f32,
    style: TextStyle,
}

#[derive(Debug)]
struct VisualLine {
    baseline_y: f32,
    body_size: f32,
    glyphs: Vec<Glyph>,
}

/// Extract structured speaker notes with true subscript/superscript spans from all pages
/// of a Beamer dual-screen PDF using PDFium character-level baseline & font-size geometry.
pub fn extract_beamer_notes(
    document: &PdfDocument<'_>,
    layout: NotesLayout,
) -> HashMap<usize, Vec<NoteBlock>> {
    let mut result = HashMap::new();
    let Some(notes_uv) = layout.notes_uv() else {
        return result;
    };

    for (idx, page) in document.pages().iter().enumerate() {
        let pw = page.width().value;
        let ph = page.height().value;
        if pw <= 0.0 || ph <= 0.0 {
            continue;
        }

        let n_left = notes_uv[0] * pw;
        let n_right = notes_uv[2] * pw;
        let n_top = (1.0 - notes_uv[1]) * ph;
        let n_bottom = (1.0 - notes_uv[3]) * ph;
        let n_width = n_right - n_left;
        let n_height = n_top - n_bottom;

        let Ok(page_text) = page.text() else {
            continue;
        };

        let has_default_header =
            detect_beamer_default_header(&page_text, n_left, n_bottom, n_width, n_height);

        // Beamer's `[default]` note template reserves the top ~0.25\paperheight (+ top margin)
        // for the gray banner + miniature slide preview; trim top 27.5% to isolate pure `\note{}` body.
        let body_top = if has_default_header {
            n_top - 0.275 * n_height
        } else {
            n_top
        };

        let glyphs = collect_body_glyphs(&page_text, n_left, n_right, n_bottom, body_top);
        if glyphs.is_empty() {
            continue;
        }

        let lines = cluster_into_lines(glyphs);
        let blocks = build_note_blocks(&lines);
        if !blocks.is_empty() {
            result.insert(idx, blocks);
        }
    }

    result
}

/// Detect Beamer's default note page template by checking for tiny scaled characters (< 4.8 pt)
/// belonging to the miniature slide preview in the top-right quarter of the notes half-page.
fn detect_beamer_default_header(
    page_text: &PdfPageText<'_>,
    n_left: f32,
    n_bottom: f32,
    n_width: f32,
    n_height: f32,
) -> bool {
    let n_top = n_bottom + n_height;
    let mini_left = n_left + 0.70 * n_width;
    let mini_bottom = n_top - 0.28 * n_height;

    let mut tiny_chars = 0usize;
    for ch in page_text.chars().iter() {
        let Ok(bounds) = ch.loose_bounds() else {
            continue;
        };
        let cx = bounds.left().value;
        let cy = bounds.bottom().value;
        if cx >= mini_left && cx <= n_left + n_width && cy >= mini_bottom && cy <= n_top {
            let h = bounds.height().value;
            if h > 0.2 && h < 4.8 {
                tiny_chars += 1;
                if tiny_chars >= 4 {
                    return true;
                }
            }
        }
    }
    false
}

fn collect_body_glyphs(
    page_text: &PdfPageText<'_>,
    left: f32,
    right: f32,
    bottom: f32,
    top: f32,
) -> Vec<Glyph> {
    let mut glyphs = Vec::new();
    let page_chars = page_text.chars();
    let mut chars_iter = page_chars.iter().peekable();

    while let Some(ch) = chars_iter.next() {
        let raw = ch.unicode_value();
        let u = if (0xD800..=0xDBFF).contains(&raw) {
            // Reassemble UTF-16 surrogate pairs (e.g. `newpxmath` / `unicode-math` Plane-1 math symbols)
            if let Some(next_ch) = chars_iter.peek() {
                let lo = next_ch.unicode_value();
                if (0xDC00..=0xDFFF).contains(&lo) {
                    let _ = chars_iter.next();
                    let cp = 0x10000 + ((raw - 0xD800) << 10) + (lo - 0xDC00);
                    match char::from_u32(cp) {
                        Some(c) => c,
                        None => continue,
                    }
                } else {
                    continue;
                }
            } else {
                continue;
            }
        } else {
            match char::from_u32(raw) {
                Some(c) => c,
                None => continue,
            }
        };
        // Skip whitespace/control chars; reconstruct exact word spacing from glyph x-gaps
        if u.is_whitespace() || u.is_control() {
            continue;
        }

        let Ok(bounds) = ch.tight_bounds().or_else(|_| ch.loose_bounds()) else {
            continue;
        };
        let cx = (bounds.left().value + bounds.right().value) * 0.5;
        let cy = (bounds.bottom().value + bounds.top().value) * 0.5;

        if cx < left || cx > right || cy < bottom || cy > top {
            continue;
        }

        let box_height = bounds.height().value;
        // Skip micro-scaled glyphs (e.g. clipped vector figure text leaking out of Beamer's
        // 0.25x miniature slide preview, where PDFium reports unscaled font_size ~10pt even
        // though the actual rendered page-space box height is < 2pt).
        if u.is_alphanumeric() && box_height < 2.2 {
            continue;
        }

        let origin_y = ch
            .origin()
            .map(|(_, y)| y.value)
            .unwrap_or_else(|_| bounds.bottom().value);
        let font_size = ch.scaled_font_size().value.max(box_height).max(1.0);
        let font_name = ch.font_name();
        let (mapped_ch, style) = classify_font_style(u, &font_name, ch.font_is_italic());

        glyphs.push(Glyph {
            ch: mapped_ch,
            x_left: bounds.left().value,
            x_right: bounds.right().value,
            box_height,
            origin_y,
            font_size,
            style,
        });
    }

    glyphs
}

fn normalize_math_alphanum(ch: char) -> Option<(char, TextStyle)> {
    let cp = ch as u32;
    // Mathematical Italic Latin (U+1D434..U+1D467)
    if (0x1D434..=0x1D44D).contains(&cp) {
        let c = char::from_u32('A' as u32 + (cp - 0x1D434))?;
        return Some((c, TextStyle::Italic));
    }
    if (0x1D44E..=0x1D467).contains(&cp) {
        let c = char::from_u32('a' as u32 + (cp - 0x1D44E))?;
        return Some((c, TextStyle::Italic));
    }
    // Mathematical Bold Latin (U+1D400..U+1D433)
    if (0x1D400..=0x1D419).contains(&cp) {
        let c = char::from_u32('A' as u32 + (cp - 0x1D400))?;
        return Some((c, TextStyle::Bold));
    }
    if (0x1D41A..=0x1D433).contains(&cp) {
        let c = char::from_u32('a' as u32 + (cp - 0x1D41A))?;
        return Some((c, TextStyle::Bold));
    }
    // Mathematical Italic Greek lowercase (U+1D6FC..U+1D71B) -> standard Greek lowercase
    if (0x1D6FC..=0x1D714).contains(&cp) {
        let c = char::from_u32(0x03B1 + (cp - 0x1D6FC))?;
        return Some((c, TextStyle::Italic));
    }
    let greek_extra = match cp {
        0x1D715 => Some('∂'),
        0x1D716 => Some('ε'),
        0x1D717 => Some('ϑ'),
        0x1D718 => Some('ϰ'),
        0x1D719 => Some('ϕ'),
        0x1D71A => Some('ϱ'),
        0x1D71B => Some('ϖ'),
        // Mathematical Italic Greek uppercase (U+1D6E2..U+1D6FA)
        0x1D6E2..=0x1D6FA => char::from_u32(0x0391 + (cp - 0x1D6E2)),
        _ => None,
    };
    if let Some(c) = greek_extra {
        return Some((c, TextStyle::Italic));
    }
    None
}

fn classify_font_style(ch: char, font_name: &str, pdf_italic: bool) -> (char, TextStyle) {
    if let Some(mapped) = normalize_math_alphanum(ch) {
        return mapped;
    }

    let lower = font_name.to_ascii_lowercase();

    // TeX AMS / newpxmath blackboard bold (`MSBM10`, `BBM*`, `txsym`, `txsyb`, `pxsyb`)
    if lower.contains("msbm")
        || lower.contains("bbm")
        || lower.contains("txsym")
        || lower.contains("txsyb")
        || lower.contains("pxsyb")
    {
        let bb = match ch {
            'R' => 'ℝ',
            'N' => 'ℕ',
            'Z' => 'ℤ',
            'Q' => 'ℚ',
            'C' => 'ℂ',
            'E' => '𝔼',
            'P' => 'ℙ',
            'H' => 'ℍ',
            'S' => '𝕊',
            other => other,
        };
        return (bb, TextStyle::Regular);
    }

    // Bold detection (`CMSSBX`, `CMBX`, `SFSX`, `CMUNSX`, `*Bold*`)
    let is_bold = lower.contains("bx")
        || lower.contains("sfsx")
        || lower.contains("cmunsx")
        || lower.contains("bold");
    if is_bold {
        return (ch, TextStyle::Bold);
    }

    // Italic / slanted math variables (`CMMI`, `CMSSI`, `LMMI`, `SFSI`, `CMTI`, `newpxmi`, `*Italic*`)
    let is_italic = pdf_italic
        || lower.contains("cmmi")
        || lower.contains("lmmi")
        || lower.contains("pxmi")
        || lower.contains("txmi")
        || lower.contains("cmssi")
        || lower.contains("sfsi")
        || lower.contains("cmti")
        || lower.contains("sfti")
        || lower.contains("cmunsi")
        || lower.contains("ital")
        || lower.contains("oblique")
        || lower.contains("sl");

    // Keep digits, operators, and punctuation upright even if emitted from math font
    if is_italic && ch.is_alphabetic() {
        (ch, TextStyle::Italic)
    } else {
        (ch, TextStyle::Regular)
    }
}

/// Two-pass line clustering:
/// 1. Body-sized glyphs establish true visual line baselines (never fooled by superscripts/subscripts).
/// 2. Smaller script glyphs snap to their nearest visual line baseline.
fn cluster_into_lines(glyphs: Vec<Glyph>) -> Vec<VisualLine> {
    if glyphs.is_empty() {
        return Vec::new();
    }

    let mut sizes: Vec<f32> = glyphs.iter().map(|g| g.font_size).collect();
    sizes.sort_by(|a, b| a.total_cmp(b));
    let median_size = sizes[sizes.len() / 2].max(4.0);

    let mut body_glyphs: Vec<Glyph> = Vec::new();
    let mut small_glyphs: Vec<Glyph> = Vec::new();
    for g in glyphs {
        if g.font_size >= median_size * 0.84 {
            body_glyphs.push(g);
        } else {
            small_glyphs.push(g);
        }
    }

    if body_glyphs.is_empty() {
        body_glyphs = small_glyphs;
        small_glyphs = Vec::new();
    }

    // Sort top-to-bottom (descending PDF y)
    body_glyphs.sort_by(|a, b| b.origin_y.total_cmp(&a.origin_y));

    let mut lines: Vec<VisualLine> = Vec::new();
    let y_tol = median_size * 0.42;

    for g in body_glyphs {
        if let Some(last) = lines.last_mut() {
            if (g.origin_y - last.baseline_y).abs() <= y_tol {
                last.glyphs.push(g);
                continue;
            }
        }
        let baseline_y = g.origin_y;
        lines.push(VisualLine {
            baseline_y,
            body_size: median_size,
            glyphs: vec![g],
        });
    }

    // Recompute exact median baseline_y & body_size per line from its body glyphs
    for line in &mut lines {
        let mut ys: Vec<f32> = line.glyphs.iter().map(|g| g.origin_y).collect();
        ys.sort_by(|a, b| a.total_cmp(b));
        line.baseline_y = ys[ys.len() / 2];

        let mut fs: Vec<f32> = line.glyphs.iter().map(|g| g.font_size).collect();
        fs.sort_by(|a, b| a.total_cmp(b));
        line.body_size = fs[fs.len() / 2].max(4.0);
    }

    // Discard any residual micro-scaled lines (e.g. stray punctuation from clipped preview figures)
    lines.retain(|line| {
        let max_h = line
            .glyphs
            .iter()
            .map(|g| g.box_height)
            .fold(0.0_f32, f32::max);
        max_h >= 2.8
    });

    // Snap smaller script glyphs to their closest line baseline
    for g in small_glyphs {
        let best = lines
            .iter_mut()
            .min_by(|a, b| {
                (g.origin_y - a.baseline_y)
                    .abs()
                    .total_cmp(&(g.origin_y - b.baseline_y).abs())
            });
        if let Some(line) = best {
            if (g.origin_y - line.baseline_y).abs() <= line.body_size * 0.95 {
                line.glyphs.push(g);
            }
        }
    }

    // Ensure final lines are ordered strictly top-to-bottom
    lines.sort_by(|a, b| b.baseline_y.total_cmp(&a.baseline_y));
    lines
}

fn classify_glyph(g: &Glyph, line: &VisualLine) -> ScriptKind {
    let dy = g.origin_y - line.baseline_y;
    let is_smaller = g.font_size < line.body_size * 0.88;

    // LaTeX superscripts sit distinctly above baseline; subscripts distinctly below.
    if dy > line.body_size * 0.16 && (is_smaller || dy > line.body_size * 0.28) {
        ScriptKind::Superscript
    } else if dy < -line.body_size * 0.10 && (is_smaller || dy < -line.body_size * 0.22) {
        ScriptKind::Subscript
    } else {
        ScriptKind::Normal
    }
}

/// Convert a visual line of positioned glyphs into ordered styled spans,
/// reconstructing exact word spacing and keeping stacked sub+superscripts (like `T_{cam}^{base}`)
/// cleanly grouped without interleaving characters.
fn line_to_spans(line: &VisualLine) -> Vec<NoteSpan> {
    if line.glyphs.is_empty() {
        return Vec::new();
    }

    let mut tagged: Vec<(ScriptKind, &Glyph)> = line
        .glyphs
        .iter()
        .map(|g| (classify_glyph(g, line), g))
        .collect();
    tagged.sort_by(|a, b| a.1.x_left.total_cmp(&b.1.x_left));

    let space_gap = line.body_size * 0.225;
    let script_space_gap = line.body_size * 0.24;

    let mut spans: Vec<NoteSpan> = Vec::new();
    let mut prev_right: Option<f32> = None;
    let mut prev_char: Option<char> = None;

    let mut i = 0;
    while i < tagged.len() {
        let (kind, g) = tagged[i];

        if kind == ScriptKind::Normal {
            if let Some(pr) = prev_right {
                let gap = g.x_left - pr;
                if should_insert_space(gap, space_gap, prev_char, g.ch) {
                    push_span_char(&mut spans, ScriptKind::Normal, TextStyle::Regular, ' ');
                }
            }
            push_expanded_glyph(&mut spans, ScriptKind::Normal, g.style, g.ch);
            prev_right = Some(g.x_right);
            prev_char = Some(g.ch);
            i += 1;
        } else {
            // Collect a contiguous cluster of script glyphs (Subscript and/or Superscript)
            // so stacked scripts like `T_{cam}^{base}` or `x_i^{(k+1)}` emit cleanly as sub then sup.
            let mut subs: Vec<&Glyph> = Vec::new();
            let mut sups: Vec<&Glyph> = Vec::new();
            let cluster_start_left = g.x_left;
            let mut cluster_max_right = g.x_right;

            while i < tagged.len() && tagged[i].0 != ScriptKind::Normal {
                let (k, sg) = tagged[i];
                if sg.x_left - cluster_max_right > line.body_size * 0.65 {
                    break;
                }
                match k {
                    ScriptKind::Subscript => subs.push(sg),
                    ScriptKind::Superscript => sups.push(sg),
                    ScriptKind::Normal => unreachable!(),
                }
                cluster_max_right = cluster_max_right.max(sg.x_right);
                i += 1;
            }

            // Detect inline hat/bar diacritic placed directly over the preceding/following base glyph
            // (e.g., `\hat{d}` where `ˆ` overlaps `d`'s x-bounds).
            if sups.len() == 1 && subs.is_empty() && is_floating_accent(sups[0].ch) {
                let acc = sups[0];
                let overlaps_next = i < tagged.len()
                    && acc.x_left <= tagged[i].1.x_right
                    && acc.x_right >= tagged[i].1.x_left;
                let overlaps_prev = prev_right
                    .map(|pr| acc.x_left < pr + line.body_size * 0.05)
                    .unwrap_or(false);
                if overlaps_next {
                    let (_, next_g) = tagged[i];
                    if let Some(pr) = prev_right {
                        let gap = next_g.x_left - pr;
                        if should_insert_space(gap, space_gap, prev_char, next_g.ch) {
                            push_span_char(
                                &mut spans,
                                ScriptKind::Normal,
                                TextStyle::Regular,
                                ' ',
                            );
                        }
                    }
                    push_expanded_glyph(&mut spans, ScriptKind::Normal, next_g.style, next_g.ch);
                    if let Some(comb) = accent_to_combining(acc.ch) {
                        push_span_char(&mut spans, ScriptKind::Normal, next_g.style, comb);
                    }
                    prev_right = Some(next_g.x_right.max(acc.x_right));
                    prev_char = Some(next_g.ch);
                    i += 1;
                    continue;
                } else if overlaps_prev {
                    let prev_style = spans.last().map(|s| s.style).unwrap_or(TextStyle::Regular);
                    if let Some(comb) = accent_to_combining(acc.ch) {
                        push_span_char(&mut spans, ScriptKind::Normal, prev_style, comb);
                    }
                    prev_right = Some(prev_right.unwrap_or(0.0).max(acc.x_right));
                    continue;
                }
            }

            // Space before script cluster only if clearly detached from preceding word
            if let Some(pr) = prev_right {
                if cluster_start_left - pr > line.body_size * 0.35 {
                    push_span_char(&mut spans, ScriptKind::Normal, TextStyle::Regular, ' ');
                }
            }

            if !subs.is_empty() {
                subs.sort_by(|a, b| a.x_left.total_cmp(&b.x_left));
                emit_script_run(&mut spans, ScriptKind::Subscript, &subs, script_space_gap);
            }
            if !sups.is_empty() {
                sups.sort_by(|a, b| a.x_left.total_cmp(&b.x_left));
                emit_script_run(&mut spans, ScriptKind::Superscript, &sups, script_space_gap);
            }

            prev_right = Some(cluster_max_right);
            prev_char = sups
                .last()
                .or_else(|| subs.last())
                .map(|g| g.ch);
        }
    }

    trim_spans_edges(&mut spans);
    spans
}

fn emit_script_run(
    spans: &mut Vec<NoteSpan>,
    kind: ScriptKind,
    glyphs: &[&Glyph],
    space_gap: f32,
) {
    let mut pr: Option<f32> = None;
    let mut pc: Option<char> = None;
    for g in glyphs {
        if let Some(prev_r) = pr {
            let gap = g.x_left - prev_r;
            if should_insert_space(gap, space_gap, pc, g.ch) {
                push_span_char(spans, kind, TextStyle::Regular, ' ');
            }
        }
        push_expanded_glyph(spans, kind, g.style, g.ch);
        pr = Some(g.x_right);
        pc = Some(g.ch);
    }
}

fn should_insert_space(gap: f32, threshold: f32, prev: Option<char>, next: char) -> bool {
    if gap <= threshold {
        return false;
    }
    if matches!(next, ',' | '.' | ';' | ':' | '?' | '!' | ')' | ']' | '}') {
        return false;
    }
    if let Some(p) = prev {
        if matches!(p, '(' | '[' | '{') {
            return false;
        }
        if is_cjk(p) && is_cjk(next) && gap < threshold * 2.2 {
            return false;
        }
    }
    true
}

fn is_floating_accent(c: char) -> bool {
    matches!(c, '^' | 'ˆ' | 'ˉ' | '¯' | '˜' | '~')
}

fn accent_to_combining(c: char) -> Option<char> {
    match c {
        '^' | 'ˆ' => Some('\u{0302}'),
        'ˉ' | '¯' => Some('\u{0304}'),
        '˜' | '~' => Some('\u{0303}'),
        _ => None,
    }
}

fn push_expanded_glyph(spans: &mut Vec<NoteSpan>, script: ScriptKind, style: TextStyle, ch: char) {
    match ch {
        '\u{FB00}' => push_span_str(spans, script, style, "ff"),
        '\u{FB01}' => push_span_str(spans, script, style, "fi"),
        '\u{FB02}' => push_span_str(spans, script, style, "fl"),
        '\u{FB03}' => push_span_str(spans, script, style, "ffi"),
        '\u{FB04}' => push_span_str(spans, script, style, "ffl"),
        // Clean Computer Modern math symbol normalization
        '\u{2206}' => push_span_char(spans, script, TextStyle::Regular, 'Δ'),
        '\u{2225}' => push_span_char(spans, script, TextStyle::Regular, '‖'),
        _ => push_span_char(spans, script, style, ch),
    }
}

fn push_span_char(spans: &mut Vec<NoteSpan>, script: ScriptKind, style: TextStyle, ch: char) {
    if let Some(last) = spans.last_mut() {
        if last.script == script && last.style == style {
            last.text.push(ch);
            return;
        }
    }
    spans.push(NoteSpan {
        text: ch.to_string(),
        script,
        style,
    });
}

fn push_span_str(spans: &mut Vec<NoteSpan>, script: ScriptKind, style: TextStyle, s: &str) {
    if s.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut() {
        if last.script == script && last.style == style {
            last.text.push_str(s);
            return;
        }
    }
    spans.push(NoteSpan {
        text: s.to_string(),
        script,
        style,
    });
}

fn trim_spans_edges(spans: &mut Vec<NoteSpan>) {
    while let Some(first) = spans.first_mut() {
        let trimmed = first.text.trim_start().to_string();
        if trimmed.is_empty() {
            spans.remove(0);
        } else {
            first.text = trimmed;
            break;
        }
    }
    while let Some(last) = spans.last_mut() {
        let trimmed = last.text.trim_end().to_string();
        if trimmed.is_empty() {
            spans.pop();
        } else {
            last.text = trimmed;
            break;
        }
    }
}

fn build_note_blocks(lines: &[VisualLine]) -> Vec<NoteBlock> {
    let mut blocks: Vec<NoteBlock> = Vec::new();
    let mut prev_baseline_y: Option<f32> = None;

    for line in lines {
        let mut spans = line_to_spans(line);
        if spans.is_empty() {
            continue;
        }

        let is_para_break = prev_baseline_y
            .map(|py| (py - line.baseline_y) > line.body_size * 1.65)
            .unwrap_or(true);
        prev_baseline_y = Some(line.baseline_y);

        if strip_leading_top_bullet(&mut spans) {
            if !spans.is_empty() {
                blocks.push(NoteBlock::Bullet { level: 0, spans });
            }
        } else if strip_leading_sub_bullet(&mut spans) {
            if !spans.is_empty() {
                blocks.push(NoteBlock::Bullet { level: 1, spans });
            }
        } else if let Some(marker) = strip_leading_numbered(&mut spans) {
            if !spans.is_empty() {
                blocks.push(NoteBlock::Numbered { marker, spans });
            }
        } else if !is_para_break {
            if let Some(last) = blocks.last_mut() {
                append_spans_continuation(last.spans_mut(), spans);
            } else {
                blocks.push(NoteBlock::Paragraph(spans));
            }
        } else {
            blocks.push(NoteBlock::Paragraph(spans));
        }
    }

    blocks
}

fn strip_leading_top_bullet(spans: &mut Vec<NoteSpan>) -> bool {
    const TOP_BULLETS: &[char] = &['•', '▪', '▸', '▶', '‣', '●', '■', '◆'];
    let Some(first) = spans.first_mut() else {
        return false;
    };
    if first.script != ScriptKind::Normal {
        return false;
    }

    let mut chars = first.text.chars();
    let Some(c) = chars.next() else {
        return false;
    };
    if TOP_BULLETS.contains(&c) {
        first.text = chars.as_str().trim_start().to_string();
        if first.text.is_empty() {
            spans.remove(0);
        }
        return true;
    }
    if let Some(rest) = first.text.strip_prefix("* ") {
        first.text = rest.trim_start().to_string();
        if first.text.is_empty() {
            spans.remove(0);
        }
        return true;
    }
    false
}

fn strip_leading_sub_bullet(spans: &mut Vec<NoteSpan>) -> bool {
    const SUB_BULLETS: &[char] = &['–', '—', '◦', '○', '▫'];
    let Some(first) = spans.first_mut() else {
        return false;
    };
    if first.script != ScriptKind::Normal {
        return false;
    }

    let mut chars = first.text.chars();
    let Some(c) = chars.next() else {
        return false;
    };
    if SUB_BULLETS.contains(&c) {
        first.text = chars.as_str().trim_start().to_string();
        if first.text.is_empty() {
            spans.remove(0);
        }
        return true;
    }
    if let Some(rest) = first.text.strip_prefix("- ") {
        first.text = rest.trim_start().to_string();
        if first.text.is_empty() {
            spans.remove(0);
        }
        return true;
    }
    false
}

fn strip_leading_numbered(spans: &mut Vec<NoteSpan>) -> Option<String> {
    let first = spans.first_mut()?;
    if first.script != ScriptKind::Normal {
        return None;
    }
    let bytes = first.text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 || i + 1 >= bytes.len() {
        return None;
    }
    if (bytes[i] == b'.' || bytes[i] == b')') && bytes[i + 1] == b' ' {
        let marker = first.text[..=i].to_string();
        first.text = first.text[i + 2..].trim_start().to_string();
        if first.text.is_empty() {
            spans.remove(0);
        }
        return Some(marker);
    }
    None
}

fn append_spans_continuation(target: &mut Vec<NoteSpan>, mut next: Vec<NoteSpan>) {
    if next.is_empty() {
        return;
    }
    if target.is_empty() {
        *target = next;
        return;
    }

    let ends_word_hyphen = target.last().map(|s| {
        s.script == ScriptKind::Normal
            && s.text.ends_with('-')
            && s.text
                .chars()
                .rev()
                .nth(1)
                .map(|c| c.is_alphabetic())
                .unwrap_or(false)
    }).unwrap_or(false);

    if ends_word_hyphen {
        if let Some(last) = target.last_mut() {
            last.text.pop();
        }
    } else {
        let last_ch = target.last().and_then(|s| s.text.chars().last());
        let next_ch = next.first().and_then(|s| s.text.chars().next());
        let both_cjk = last_ch.map(is_cjk).unwrap_or(false) && next_ch.map(is_cjk).unwrap_or(false);
        if !both_cjk {
            push_span_char(target, ScriptKind::Normal, TextStyle::Regular, ' ');
        }
    }

    for span in next.drain(..) {
        push_span_str(target, span.script, span.style, &span.text);
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF
    )
}
