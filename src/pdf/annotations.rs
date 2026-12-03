use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::state::{LinkAnnotation, LinkTarget, PageAnnotations, VideoAnnotation};

const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "webm", "mov", "mkv", "avi", "m4v", "ogv", "mpg", "mpeg", "gif",
];

enum ParsedAnnotation {
    Video(VideoAnnotation),
    Link(LinkAnnotation),
}

/// Extract all video annotations (`/Movie`, `/Screen`, video `/Link`) and clickable
/// internal/external hyperlinks (`/Link` with `/Dest`, `/GoTo`, `/URI`) from a PDF,
/// supporting PDF 1.5+ compressed object streams (`/ObjStm`).
pub fn extract_annotations(pdf_path: &Path) -> Result<PageAnnotations> {
    let doc = Document::load(pdf_path)?;
    let base_dir = pdf_path.parent().unwrap_or_else(|| Path::new("."));
    let pages = doc.get_pages();

    let mut page_id_to_index: HashMap<ObjectId, usize> = HashMap::with_capacity(pages.len());
    for (&page_num, &page_id) in &pages {
        page_id_to_index.insert(page_id, (page_num as usize).saturating_sub(1));
    }

    let named_dests = collect_named_dests(&doc, &page_id_to_index);
    let total_pages = pages.len();

    let mut result = PageAnnotations::default();

    for (page_num, page_id) in pages {
        let page_index = (page_num as usize).saturating_sub(1);
        let Ok(page_dict) = doc.get_dictionary(page_id) else {
            continue;
        };

        let Some(page_box) = resolve_page_box(&doc, page_id) else {
            continue;
        };
        let pw = page_box[2] - page_box[0];
        let ph = page_box[3] - page_box[1];
        if pw <= 0.0 || ph <= 0.0 {
            continue;
        }

        let Ok(annots_obj) = page_dict.get(b"Annots") else {
            continue;
        };
        let Some(annots) = resolve_array(&doc, annots_obj) else {
            continue;
        };

        for annot_ref in annots {
            let Some(annot_dict) = resolve_dict(&doc, annot_ref) else {
                continue;
            };
            match parse_annotation(
                &doc,
                annot_dict,
                page_index,
                total_pages,
                page_box,
                base_dir,
                &page_id_to_index,
                &named_dests,
            ) {
                Some(ParsedAnnotation::Video(v)) => {
                    result.videos.entry(page_index).or_default().push(v);
                }
                Some(ParsedAnnotation::Link(l)) => {
                    result.links.entry(page_index).or_default().push(l);
                }
                None => {}
            }
        }
    }

    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn parse_annotation(
    doc: &Document,
    annot: &Dictionary,
    page: usize,
    total_pages: usize,
    page_box: [f32; 4],
    base_dir: &Path,
    page_id_to_index: &HashMap<ObjectId, usize>,
    named_dests: &HashMap<String, usize>,
) -> Option<ParsedAnnotation> {
    let subtype = annot.get(b"Subtype").ok()?.as_name().ok()?;
    let rect_pdf = parse_rect(doc, annot.get(b"Rect").ok()?)?;
    let page_rect = pdf_rect_to_normalized_top_left(rect_pdf, page_box);

    match subtype {
        b"Movie" => parse_movie_annotation(doc, annot, page, page_rect, base_dir)
            .map(ParsedAnnotation::Video),
        b"Screen" => parse_screen_annotation(doc, annot, page, page_rect, base_dir)
            .map(ParsedAnnotation::Video),
        b"Link" => {
            // Check video-link conventions first (`run:video.mp4` / `/S /Launch`)
            if let Some(video) = parse_link_video_annotation(doc, annot, page, page_rect, base_dir)
            {
                return Some(ParsedAnnotation::Video(video));
            }
            parse_hyperlink_annotation(
                doc,
                annot,
                page,
                total_pages,
                page_rect,
                page_id_to_index,
                named_dests,
            )
            .map(ParsedAnnotation::Link)
        }
        _ => None,
    }
}

fn parse_hyperlink_annotation(
    doc: &Document,
    annot: &Dictionary,
    current_page: usize,
    total_pages: usize,
    page_rect: [f32; 4],
    page_id_to_index: &HashMap<ObjectId, usize>,
    named_dests: &HashMap<String, usize>,
) -> Option<LinkAnnotation> {
    // 1. Direct `/Dest` entry (e.g. TexpadTeX / CoreGraphics / older hyperref)
    if let Ok(dest_obj) = annot.get(b"Dest") {
        if let Some(target_page) = resolve_dest_to_page(doc, dest_obj, page_id_to_index, named_dests)
        {
            return Some(LinkAnnotation {
                page_rect,
                target: LinkTarget::Page(target_page),
            });
        }
    }

    // 2. Action dictionary `/A`
    let action = resolve_dict(doc, annot.get(b"A").ok()?)?;
    let s = action.get(b"S").ok()?.as_name().ok()?;

    match s {
        b"GoTo" => {
            let dest_obj = action.get(b"D").ok()?;
            let target_page = resolve_dest_to_page(doc, dest_obj, page_id_to_index, named_dests)?;
            Some(LinkAnnotation {
                page_rect,
                target: LinkTarget::Page(target_page),
            })
        }
        b"URI" => {
            let uri = pdf_string_to_rust(doc, action.get(b"URI").ok()?)?;
            if uri.starts_with("http://")
                || uri.starts_with("https://")
                || uri.starts_with("mailto:")
            {
                Some(LinkAnnotation {
                    page_rect,
                    target: LinkTarget::Uri(uri),
                })
            } else {
                None
            }
        }
        b"Named" => {
            let n = action.get(b"N").ok()?.as_name().ok()?;
            let target = match n {
                b"NextPage" => (current_page + 1).min(total_pages.saturating_sub(1)),
                b"PrevPage" => current_page.saturating_sub(1),
                b"FirstPage" => 0,
                b"LastPage" => total_pages.saturating_sub(1),
                _ => return None,
            };
            Some(LinkAnnotation {
                page_rect,
                target: LinkTarget::Page(target),
            })
        }
        _ => None,
    }
}

fn collect_named_dests(
    doc: &Document,
    page_id_to_index: &HashMap<ObjectId, usize>,
) -> HashMap<String, usize> {
    let mut map = HashMap::new();
    let Ok(catalog) = doc.catalog() else {
        return map;
    };

    // Legacy PDF 1.1 Catalog `/Dests` dictionary
    if let Ok(dests_obj) = catalog.get(b"Dests") {
        if let Some(dests_dict) = resolve_dict(doc, dests_obj) {
            for (k, v) in dests_dict.iter() {
                if let Some(p) = resolve_dest_target(doc, v, page_id_to_index) {
                    map.insert(String::from_utf8_lossy(k).into_owned(), p);
                }
            }
        }
    }

    // Modern PDF 1.2+ Catalog `/Names` -> `/Dests` name tree (Beamer / hyperref)
    if let Ok(names_obj) = catalog.get(b"Names") {
        if let Some(names_dict) = resolve_dict(doc, names_obj) {
            if let Ok(dests_tree) = names_dict.get(b"Dests") {
                walk_dest_name_tree(doc, dests_tree, page_id_to_index, &mut map, 0);
            }
        }
    }

    map
}

fn walk_dest_name_tree(
    doc: &Document,
    node_obj: &Object,
    page_id_to_index: &HashMap<ObjectId, usize>,
    out: &mut HashMap<String, usize>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    let Some(node) = resolve_dict(doc, node_obj) else {
        return;
    };

    if let Ok(names_arr) = node.get(b"Names") {
        if let Some(arr) = resolve_array(doc, names_arr) {
            for pair in arr.chunks_exact(2) {
                if let Some(name) = pdf_string_or_name(doc, &pair[0]) {
                    if let Some(page_idx) = resolve_dest_target(doc, &pair[1], page_id_to_index) {
                        out.insert(name, page_idx);
                    }
                }
            }
        }
    }

    if let Ok(kids_arr) = node.get(b"Kids") {
        if let Some(kids) = resolve_array(doc, kids_arr) {
            for kid in kids {
                walk_dest_name_tree(doc, kid, page_id_to_index, out, depth + 1);
            }
        }
    }
}

fn resolve_dest_to_page(
    doc: &Document,
    obj: &Object,
    page_id_to_index: &HashMap<ObjectId, usize>,
    named_dests: &HashMap<String, usize>,
) -> Option<usize> {
    if let Some(name) = pdf_string_or_name(doc, obj) {
        return named_dests.get(&name).copied();
    }
    resolve_dest_target(doc, obj, page_id_to_index)
}

fn resolve_dest_target(
    doc: &Document,
    obj: &Object,
    page_id_to_index: &HashMap<ObjectId, usize>,
) -> Option<usize> {
    let resolved = deref(doc, obj)?;
    match resolved {
        Object::Array(arr) => page_from_dest_array(arr, page_id_to_index),
        Object::Dictionary(dict) => {
            let d = dict.get(b"D").ok()?;
            let arr = resolve_array(doc, d)?;
            page_from_dest_array(arr, page_id_to_index)
        }
        _ => None,
    }
}

fn page_from_dest_array(
    arr: &[Object],
    page_id_to_index: &HashMap<ObjectId, usize>,
) -> Option<usize> {
    let first = arr.first()?;
    match first {
        Object::Reference(id) => page_id_to_index.get(id).copied(),
        Object::Integer(n) if *n >= 0 => Some(*n as usize),
        _ => None,
    }
}

fn pdf_string_or_name(doc: &Document, obj: &Object) -> Option<String> {
    match deref(doc, obj)? {
        Object::String(bytes, _) => Some(decode_pdf_bytes(bytes)),
        Object::Name(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

/// Beamer `\usepackage{multimedia}` -> `\movie[showcontrols,autostart,loop]{poster}{file}`
fn parse_movie_annotation(
    doc: &Document,
    annot: &Dictionary,
    page: usize,
    page_rect: [f32; 4],
    base_dir: &Path,
) -> Option<VideoAnnotation> {
    let movie_dict = resolve_dict(doc, annot.get(b"Movie").ok()?)?;
    let raw_path = extract_file_spec_path(doc, movie_dict.get(b"F").ok()?)?;

    let mut show_controls = false;
    let mut autostart = false;
    let mut loop_video = false;

    if let Ok(a_obj) = annot.get(b"A") {
        if let Ok(b) = a_obj.as_bool() {
            autostart = b;
        } else if let Some(a_dict) = resolve_dict(doc, a_obj) {
            if let Ok(sc) = a_dict.get(b"ShowControls").and_then(|o| o.as_bool()) {
                show_controls = sc;
            }
            if let Ok(mode) = a_dict.get(b"Mode").and_then(|o| o.as_name()) {
                if mode == b"Repeat" || mode == b"Palindrome" {
                    loop_video = true;
                }
            }
            if let Ok(auto) = a_dict.get(b"AutoStart").and_then(|o| o.as_bool()) {
                autostart = auto;
            }
        }
    }

    let path = resolve_media_path(base_dir, &raw_path);
    Some(VideoAnnotation {
        page,
        page_rect,
        path,
        raw_path,
        show_controls,
        autostart,
        loop_video,
    })
}

/// PDF `/Subtype /Screen` (used by `media9` / `movie15` / `pdfmovie`)
fn parse_screen_annotation(
    doc: &Document,
    annot: &Dictionary,
    page: usize,
    page_rect: [f32; 4],
    base_dir: &Path,
) -> Option<VideoAnnotation> {
    let action = resolve_dict(doc, annot.get(b"A").ok()?)?;
    let rendition = resolve_dict(doc, action.get(b"R").ok()?)?;
    let clip = resolve_dict(doc, rendition.get(b"C").ok()?)?;
    let raw_path = extract_file_spec_path(doc, clip.get(b"D").ok()?)?;

    let mut show_controls = true;
    let mut loop_video = false;
    if let Ok(p_obj) = rendition.get(b"P") {
        if let Some(p_dict) = resolve_dict(doc, p_obj) {
            if let Ok(be) = p_dict.get(b"BE") {
                if let Some(be_dict) = resolve_dict(doc, be) {
                    if let Ok(c) = be_dict.get(b"C").and_then(|o| o.as_bool()) {
                        show_controls = c;
                    }
                    if let Ok(rc) = be_dict.get(b"RC") {
                        if let Some(v) = as_f32(rc) {
                            if v == 0.0 || v > 1.0 {
                                loop_video = true;
                            }
                        }
                    }
                }
            }
        }
    }

    let path = resolve_media_path(base_dir, &raw_path);
    Some(VideoAnnotation {
        page,
        page_rect,
        path,
        raw_path,
        show_controls,
        autostart: false,
        loop_video,
    })
}

/// Beamer `\href{run:video.mp4?autostart&loop}{...}` (pdfpc / pympress convention)
fn parse_link_video_annotation(
    doc: &Document,
    annot: &Dictionary,
    page: usize,
    page_rect: [f32; 4],
    base_dir: &Path,
) -> Option<VideoAnnotation> {
    let action = resolve_dict(doc, annot.get(b"A").ok()?)?;
    let s = action.get(b"S").ok()?.as_name().ok()?;

    let raw_target = match s {
        b"Launch" => extract_file_spec_path(doc, action.get(b"F").ok()?)?,
        b"URI" => {
            let uri = pdf_string_to_rust(doc, action.get(b"URI").ok()?)?;
            if let Some(stripped) = uri.strip_prefix("run:") {
                stripped.to_string()
            } else if let Some(stripped) = uri.strip_prefix("file://") {
                stripped.to_string()
            } else {
                return None;
            }
        }
        _ => return None,
    };

    let (clean_path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q)),
        None => (raw_target.clone(), None),
    };

    if !has_video_extension(&clean_path) {
        return None;
    }

    let mut autostart = false;
    let mut loop_video = false;
    let mut show_controls = true;

    if let Some(q) = query {
        for part in q.split('&') {
            let key = part.split('=').next().unwrap_or("").trim().to_lowercase();
            match key.as_str() {
                "autostart" | "autoplay" => autostart = true,
                "loop" | "repeat" => loop_video = true,
                "nocontrols" => show_controls = false,
                _ => {}
            }
        }
    }

    let path = resolve_media_path(base_dir, &clean_path);
    Some(VideoAnnotation {
        page,
        page_rect,
        path,
        raw_path: clean_path,
        show_controls,
        autostart,
        loop_video,
    })
}

fn has_video_extension(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| VIDEO_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn resolve_media_path(base_dir: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        base_dir.join(p)
    }
}

fn extract_file_spec_path(doc: &Document, obj: &Object) -> Option<String> {
    let resolved = deref(doc, obj)?;
    match resolved {
        Object::String(bytes, _) => Some(decode_pdf_bytes(bytes)),
        Object::Dictionary(dict) => {
            if let Ok(uf) = dict.get(b"UF") {
                if let Some(s) = pdf_string_to_rust(doc, uf) {
                    return Some(s);
                }
            }
            if let Ok(f) = dict.get(b"F") {
                return pdf_string_to_rust(doc, f);
            }
            None
        }
        _ => None,
    }
}

fn pdf_string_to_rust(doc: &Document, obj: &Object) -> Option<String> {
    match deref(doc, obj)? {
        Object::String(bytes, _) => Some(decode_pdf_bytes(bytes)),
        _ => None,
    }
}

fn decode_pdf_bytes(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn deref<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Object> {
    match obj {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    }
}

fn resolve_dict<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Dictionary> {
    deref(doc, obj)?.as_dict().ok()
}

fn resolve_array<'a>(doc: &'a Document, obj: &'a Object) -> Option<&'a Vec<Object>> {
    deref(doc, obj)?.as_array().ok()
}

fn as_f32(obj: &Object) -> Option<f32> {
    match obj {
        Object::Real(v) => Some(*v),
        Object::Integer(v) => Some(*v as f32),
        _ => None,
    }
}

fn parse_rect(doc: &Document, obj: &Object) -> Option<[f32; 4]> {
    let arr = resolve_array(doc, obj)?;
    if arr.len() < 4 {
        return None;
    }
    let x0 = as_f32(deref(doc, &arr[0])?)?;
    let y0 = as_f32(deref(doc, &arr[1])?)?;
    let x1 = as_f32(deref(doc, &arr[2])?)?;
    let y1 = as_f32(deref(doc, &arr[3])?)?;
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

fn resolve_page_box(doc: &Document, page_id: ObjectId) -> Option<[f32; 4]> {
    let mut current = Some(page_id);
    for _ in 0..16 {
        let id = current?;
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(cb) = dict.get(b"CropBox") {
            if let Some(r) = parse_rect(doc, cb) {
                return Some(r);
            }
        }
        if let Ok(mb) = dict.get(b"MediaBox") {
            if let Some(r) = parse_rect(doc, mb) {
                return Some(r);
            }
        }
        current = dict
            .get(b"Parent")
            .ok()
            .and_then(|o| o.as_reference().ok());
    }
    None
}

fn pdf_rect_to_normalized_top_left(rect: [f32; 4], page_box: [f32; 4]) -> [f32; 4] {
    let pw = page_box[2] - page_box[0];
    let ph = page_box[3] - page_box[1];
    let x0 = ((rect[0] - page_box[0]) / pw).clamp(0.0, 1.0);
    let x1 = ((rect[2] - page_box[0]) / pw).clamp(0.0, 1.0);
    let y0 = (1.0 - (rect[3] - page_box[1]) / ph).clamp(0.0, 1.0);
    let y1 = (1.0 - (rect[1] - page_box[1]) / ph).clamp(0.0, 1.0);
    [x0, y0, x1, y1]
}
